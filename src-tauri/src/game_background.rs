//! Runs in the tray's interactive Windows session, independently of the TV service.
use super::desktop_events::{self, Events, RECONCILE, Wake};
use super::*;
use std::time::Instant;
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{FromRawHandle, OwnedHandle},
    },
    sync::{Mutex as StdMutex, mpsc},
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::COLORREF,
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        UI::Shell::{DSS_ENABLED, DSS_SLIDESHOW, DesktopWallpaper, IDesktopWallpaper},
    },
    core::{PCWSTR, PWSTR},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, HWND, INVALID_HANDLE_VALUE, LPARAM},
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GWL_EXSTYLE, GetShellWindow, GetWindow, GetWindowLongW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW,
    },
};

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    pub enabled: bool,
    pub games: Vec<PathBuf>,
    pub titles: BTreeMap<PathBuf, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Edit {
    Enable(bool),
    Add(RunningGame),
    Remove(PathBuf),
}

pub(super) async fn save_settings(
    state: Arc<Desktop>,
    app: Backend,
    edit: Edit,
) -> panel_ipc::Reply {
    let _operation = state.operation.lock().await;
    let previous = read(&state)?;
    let mut prefs = Preferences::from(&previous);
    let settings = &mut prefs.game_background;
    match edit {
        Edit::Enable(on) => settings.enabled = on,
        Edit::Add(game) => {
            if !game.path.is_absolute() {
                return Err(locale::language().label("게임을 등록할 수 없어요.").into());
            }
            if !settings
                .games
                .iter()
                .any(|path| same_path(path, &game.path))
            {
                settings.titles.insert(game.path.clone(), game.title);
                settings.games.push(game.path);
            }
        }
        Edit::Remove(path) => {
            settings.games.retain(|game| game != &path);
            settings.titles.remove(&path);
        }
    }
    write_preferences(&state.path, &prefs).map_err(|e| e.to_string())?;
    if let Err(error) = state.game_background.send(prefs.game_background.clone()) {
        write_preferences(&state.path, &Preferences::from(&previous))
            .map_err(|rollback| format!("{error} / {rollback:#}"))?;
        return Err(error);
    }
    update(&state.view, &app, |s| {
        s.game_background = prefs.game_background
    });
    Ok(())
}

pub(super) struct Monitor {
    changes: mpsc::Sender<Option<Settings>>,
    wake: Wake,
    worker: StdMutex<Option<JoinHandle<()>>>,
}

impl Monitor {
    pub(super) fn start(path: PathBuf, settings: Settings, journal: Journal) -> Result<Self> {
        let (changes, receiver) = mpsc::channel();
        let wake = Wake::new()?;
        let notify = wake.clone();
        let worker = thread::Builder::new()
            .name("ltac-game-background".into())
            .spawn(move || {
                monitor(path, settings, receiver, notify, journal);
            })?;
        Ok(Self {
            changes,
            wake,
            worker: StdMutex::new(Some(worker)),
        })
    }

    fn send(&self, settings: Settings) -> panel_ipc::Reply {
        self.changes
            .send(Some(settings))
            .map_err(|e| e.to_string())?;
        self.wake.notify();
        Ok(())
    }

    pub(super) fn stop(&self) {
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = self.changes.send(None);
            self.wake.notify();
            let _ = worker.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct BackgroundState {
    applied: bool,
    failed_apply: bool,
    missing: u8,
}

impl BackgroundState {
    fn observe(
        &mut self,
        watching: bool,
        running: bool,
        apply: impl FnOnce() -> Result<()>,
        restore_original: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if !running {
            // A process can temporarily be inaccessible between two snapshots.
            self.missing = self.missing.saturating_add(1);
            if watching && self.missing < 3 {
                return Ok(());
            }
            self.failed_apply = false;
            if std::mem::take(&mut self.applied) {
                restore_original()?;
            }
        } else {
            self.missing = 0;
            if !self.applied && !self.failed_apply {
                if let Err(error) = apply() {
                    self.failed_apply = true;
                    restore_original().context(format!("Apply black desktop: {error:#}"))?;
                    return Err(error);
                }
                self.applied = true;
            }
        }
        Ok(())
    }
}

// A temporary, local WMI subscription also covers games without visible windows.
// The provider filters by session and basename. Only the full-path check in
// find_game can authorize a wallpaper change. No permanent WMI registration.
struct ProcessStarts(Arc<std::sync::atomic::AtomicBool>);

impl Drop for ProcessStarts {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn start_query(games: &[PathBuf], session: u32) -> Option<String> {
    let names = games
        .iter()
        .filter_map(|path| path.file_name()?.to_str())
        .map(|name| {
            format!(
                "ProcessName = '{}'",
                name.replace('\\', "\\\\").replace('\'', "\\'")
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    if names.is_empty() {
        return None;
    }
    let names = names.into_iter().collect::<Vec<_>>().join(" OR ");
    Some(format!(
        "SELECT * FROM Win32_ProcessStartTrace WHERE SessionID = {session} AND ({names})"
    ))
}

impl ProcessStarts {
    fn listen(games: &[PathBuf], wake: Wake, mut log: Journal) -> Option<Self> {
        let query = start_query(games, session_of(std::process::id())?)?;
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = stopped.clone();
        // A slow or unavailable WMI service must not delay background restoration.
        // The subscription is released on this thread after the bounded Next wait.
        thread::Builder::new()
            .name("ltac-game-starts".into())
            .spawn(move || {
                use windows::Win32::System::Com::{
                    COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
                };
                let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let result = if init.is_ok() {
                    let result = Self::receive(&query, &cancel, &wake, &mut log);
                    unsafe { CoUninitialize() };
                    result
                } else {
                    init.ok()
                };
                if let Err(error) = result
                    && !cancel.load(std::sync::atomic::Ordering::Acquire)
                {
                    let _ = log.record(
                        "game_process_events",
                        json!({"available":false,"code":error.code().0}),
                    );
                }
            })
            .ok()?;
        Some(Self(stopped))
    }

    fn receive(
        query: &str,
        cancel: &std::sync::atomic::AtomicBool,
        wake: &Wake,
        log: &mut Journal,
    ) -> windows::core::Result<()> {
        use std::sync::atomic::Ordering;
        use windows::{
            Win32::System::{
                Com::{
                    CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
                    RPC_C_IMP_LEVEL_IMPERSONATE,
                },
                Wmi::{
                    IWbemLocator, WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY,
                    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_TIMEDOUT, WbemLocator,
                },
            },
            core::BSTR,
        };
        let empty = BSTR::new();
        let locator: IWbemLocator = unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_ALL)? };
        let service = unsafe {
            locator.ConnectServer(
                &BSTR::from(r"ROOT\CIMV2"),
                &empty,
                &empty,
                &empty,
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &empty,
                None,
            )?
        };
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let stream = unsafe {
            // RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, current user's identity.
            CoSetProxyBlanket(
                &service,
                10,
                0,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            service.ExecNotificationQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )?
        };
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let _ = log.record("game_process_events", json!({"available":true}));
        wake.notify(); // Close the gap between initial enumeration and subscription.
        while !cancel.load(Ordering::Acquire) {
            let mut returned = 0;
            let status = unsafe { stream.Next(1000, &mut [None], &mut returned) };
            status.ok()?;
            if returned != 0 && !cancel.load(Ordering::Acquire) {
                wake.notify();
            } else if status.0 != WBEM_S_TIMEDOUT.0 {
                break;
            }
        }
        Ok(())
    }
}

fn review_delay(background: &BackgroundState) -> Duration {
    if background.missing > 0 && (background.applied || background.failed_apply) {
        Duration::from_millis(250)
    } else {
        RECONCILE
    }
}

fn monitor(
    path: PathBuf,
    mut settings: Settings,
    changes: mpsc::Receiver<Option<Settings>>,
    wake: Wake,
    mut journal: Journal,
) {
    let mut subscriptions = None;
    let mut events_log = journal.clone();
    let mut background = BackgroundState::default();
    let mut retry_seconds = 1;
    let mut previous_error = None;
    let mut report = |result: Result<()>| {
        let error = result.err().map(|e| format!("{e:#}"));
        if error != previous_error {
            let _ = journal.record("game_background_status", json!({"error": error}));
            previous_error = error.clone();
        }
    };
    loop {
        let watching = settings.enabled && !settings.games.is_empty();
        if watching && subscriptions.is_none() {
            let events = Events::games();
            let _ = events_log.record("game_window_events", json!({"hooks": events.count()}));
            let starts = ProcessStarts::listen(&settings.games, wake.clone(), events_log.clone());
            subscriptions = Some((events, starts));
        } else if !watching {
            subscriptions = None;
        }
        let mut process = None;
        let result = (|| {
            // Recover an interrupted restore/apply before taking a new snapshot.
            if !background.applied {
                restore(&path)?;
            }
            let running = watching && find_game(&settings.games, &mut process)?;
            background.observe(watching, running, || apply_black(&path), || restore(&path))
        })();
        let retry_restore = result.is_err();
        if retry_restore || !background.failed_apply {
            report(result);
        }
        if retry_restore || watching {
            let delay = if retry_restore {
                Duration::from_secs(retry_seconds)
            } else {
                review_delay(&background)
            };
            retry_seconds = if retry_restore {
                (retry_seconds * 2).min(60)
            } else {
                1
            };
            let deadline = Instant::now() + delay;
            let reason = desktop_events::wait(&wake, process.as_ref(), Some(deadline), |pid| {
                process.is_none() && !retry_restore && matches_game(pid, &settings.games)
            });
            if let Err(error) = reason {
                let _ = events_log.record("game_wait_error", json!({"error": error.to_string()}));
                report(restore(&path));
                return;
            }
        } else {
            // Nothing is registered while disabled. Wait for a settings command.
            if desktop_events::wait(&wake, None, None, |_| false).is_err() {
                return;
            }
        }
        // A settings command and a process notification may share a wakeup.
        loop {
            match changes.try_recv() {
                Ok(Some(next)) => {
                    retry_seconds = 1;
                    if next != settings {
                        background.failed_apply = false;
                        background.missing = 0;
                        subscriptions = None;
                    }
                    settings = next;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    report(restore(&path));
                    return;
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Original {
    color: u32,
    show_images: bool,
}

impl Original {
    fn read(desktop: &IDesktopWallpaper) -> Result<Self> {
        Ok(Self {
            color: unsafe { desktop.GetBackgroundColor()? }.0,
            show_images: shows_images(desktop)?,
        })
    }
}

fn with_wallpaper<T>(action: impl FnOnce(&IDesktopWallpaper) -> Result<T>) -> Result<T> {
    struct ComApartment;
    impl Drop for ComApartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _apartment = ComApartment;
    let desktop = unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)? };
    action(&desktop)
}

// The Shell owns the wallpaper selection and per-monitor placement. A solid
// background needs only a color change, so there is no image to re-enable.
fn shows_images(desktop: &IDesktopWallpaper) -> Result<bool> {
    let status = unsafe { desktop.GetStatus()? };
    if status.contains(DSS_SLIDESHOW) {
        return Ok(status.contains(DSS_ENABLED));
    }
    fn has_path(path: PWSTR) -> bool {
        unsafe {
            let nonempty = !path.is_null() && *path.0 != 0;
            CoTaskMemFree(Some(path.0.cast()));
            nonempty
        }
    }
    if has_path(unsafe { desktop.GetWallpaper(PCWSTR::null())? }) {
        return Ok(true);
    }
    for index in 0..unsafe { desktop.GetMonitorDevicePathCount()? } {
        let id = unsafe { desktop.GetMonitorDevicePathAt(index)? };
        let wallpaper = unsafe { desktop.GetWallpaper(PCWSTR(id.0)) };
        unsafe { CoTaskMemFree(Some(id.0.cast())) };
        if has_path(wallpaper?) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn apply_black(path: &Path) -> Result<()> {
    with_wallpaper(|desktop| {
        let original = Original::read(desktop)?;
        write_json(path, &original)?;
        unsafe {
            desktop.SetBackgroundColor(COLORREF(0))?;
            if original.show_images {
                desktop.Enable(false)?;
            }
        }
        Ok(())
    })
}

fn restore(path: &Path) -> Result<()> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let original: Original = serde_json::from_slice(&data)?;
    with_wallpaper(|desktop| {
        unsafe {
            desktop.SetBackgroundColor(COLORREF(original.color))?;
            if original.show_images {
                desktop.Enable(true)?;
            }
        }
        Ok(())
    })?;
    fs::remove_file(path)?;
    Ok(())
}

pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    let left: Vec<_> = left.as_os_str().encode_wide().collect();
    let right: Vec<_> = right.as_os_str().encode_wide().collect();
    same_wide(&left, &right)
}

fn same_wide(left: &[u16], right: &[u16]) -> bool {
    left.len() == right.len()
        && unsafe {
            CompareStringOrdinal(
                left.as_ptr(),
                left.len() as i32,
                right.as_ptr(),
                right.len() as i32,
                1,
            ) == CSTR_EQUAL
        }
}

fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

#[cfg(test)]
fn game_running(games: &[PathBuf]) -> Result<bool> {
    find_game(games, &mut None)
}

fn matches_game(pid: u32, games: &[PathBuf]) -> bool {
    let mut image = [0u16; 32_768];
    process_image(pid, &mut image).is_some_and(|image| {
        games
            .iter()
            .any(|path| same_wide(&path.as_os_str().encode_wide().collect::<Vec<_>>(), image))
    })
}

fn find_game(games: &[PathBuf], watch: &mut Option<OwnedHandle>) -> Result<bool> {
    let session = session_of(std::process::id()).context("Identify the Windows session")?;
    let candidates: Vec<_> = games
        .iter()
        .filter_map(|path| {
            Some((
                path.file_name()?.encode_wide().collect::<Vec<_>>(),
                path.as_os_str().encode_wide().collect::<Vec<_>>(),
            ))
        })
        .collect();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error()).context("List game processes");
    }
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut available = unsafe { Process32FirstW(snapshot, &mut entry) };
    while available != 0 {
        let name = entry
            .szExeFile
            .split(|&ch| ch == 0)
            .next()
            .unwrap_or_default();
        if candidates.iter().any(|(exe, _)| same_wide(exe, name))
            && session_of(entry.th32ProcessID) == Some(session)
        {
            let pid = entry.th32ProcessID;
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION
                        | windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            };
            let waitable =
                (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) });
            let mut image = [0u16; 32_768];
            let path = if let Some(process) = &waitable {
                image_from_handle(process, &mut image)
            } else {
                process_image(pid, &mut image)
            };
            if let Some(path) = path
                && candidates
                    .iter()
                    .any(|(_, registered)| same_wide(registered, path))
            {
                *watch = waitable;
                return Ok(true);
            }
        }
        available = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error).context("Read the Windows process list");
    }
    Ok(false)
}

fn process_image(pid: u32, buffer: &mut [u16]) -> Option<&[u16]> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    image_from_handle(&process, buffer)
}

fn image_from_handle<'a>(process: &OwnedHandle, buffer: &'a mut [u16]) -> Option<&'a [u16]> {
    use std::os::windows::io::AsRawHandle;
    let mut length = buffer.len() as u32;
    let success = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut length)
    };
    (success != 0).then(|| &buffer[..length as usize])
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RunningGame {
    pub title: String,
    pub path: PathBuf,
}

pub(super) fn running_games() -> Result<Vec<RunningGame>> {
    use windows::Win32::{
        Foundation::HWND as DwmWindow,
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    };

    struct Scan {
        shell: HWND,
        games: Vec<RunningGame>,
        image: Vec<u16>,
    }

    unsafe extern "system" fn visit(window: HWND, context: LPARAM) -> i32 {
        // EnumWindows calls synchronously with the scan supplied below.
        let scan = unsafe { &mut *(context as *mut Scan) };
        if window == scan.shell || unsafe { IsWindowVisible(window) } == 0 {
            return 1;
        }
        let style = unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32;
        let owned = !unsafe { GetWindow(window, GW_OWNER) }.is_null();
        if style & WS_EX_TOOLWINDOW != 0 || (owned && style & WS_EX_APPWINDOW == 0) {
            return 1;
        }
        let mut cloaked = 0u32;
        let _ = unsafe {
            DwmGetWindowAttribute(
                DwmWindow(window),
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                size_of::<u32>() as u32,
            )
        };
        if cloaked != 0 {
            return 1;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        if pid == 0 || pid == std::process::id() {
            return 1;
        }
        let mut title = [0u16; 512];
        let length = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
        let title = String::from_utf16_lossy(&title[..length.max(0) as usize]);
        if let Some(image) = process_image(pid, &mut scan.image)
            && !title.trim().is_empty()
        {
            let path = PathBuf::from(std::ffi::OsString::from_wide(image));
            if !scan.games.iter().any(|game| same_path(&game.path, &path)) {
                scan.games.push(RunningGame {
                    title: title.trim().to_owned(),
                    path,
                });
            }
        }
        1
    }

    let mut scan = Scan {
        shell: unsafe { GetShellWindow() },
        games: Vec::new(),
        image: vec![0; 32_768],
    };
    if unsafe { EnumWindows(Some(visit), (&mut scan as *mut Scan) as LPARAM) } == 0 {
        return Err(std::io::Error::last_os_error()).context("List open game windows");
    }
    scan.games
        .sort_by_cached_key(|game| game.title.to_lowercase());
    Ok(scan.games)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_start_subscription_is_filtered_and_escapes_names() {
        assert!(start_query(&[], 7).is_none());
        let query = start_query(
            &[
                PathBuf::from(r"C:\one\It's.exe"),
                PathBuf::from(r"D:\two\It's.exe"),
            ],
            7,
        )
        .unwrap();
        assert_eq!(
            query,
            r"SELECT * FROM Win32_ProcessStartTrace WHERE SessionID = 7 AND (ProcessName = 'It\'s.exe')"
        );
    }

    #[test]
    fn only_game_exit_confirmation_needs_brief_follow_ups() {
        let mut state = BackgroundState::default();
        assert_eq!(review_delay(&state), Duration::from_secs(10));
        state.observe(true, true, || Ok(()), || panic!()).unwrap();
        assert_eq!(review_delay(&state), RECONCILE);
        for _ in 0..2 {
            state
                .observe(true, false, || panic!(), || panic!())
                .unwrap();
            assert_eq!(review_delay(&state), Duration::from_millis(250));
        }
        state.observe(true, false, || panic!(), || Ok(())).unwrap();
        assert_eq!(review_delay(&state), RECONCILE);
        assert!(!state.applied);
    }

    #[test]
    fn partial_apply_is_rolled_back_once_until_game_exit() {
        let mut state = BackgroundState::default();
        let mut restored = 0;
        assert!(
            state
                .observe(
                    true,
                    true,
                    || anyhow::bail!("failed"),
                    || {
                        restored += 1;
                        Ok(())
                    }
                )
                .is_err()
        );
        assert_eq!(restored, 1);
        for _ in 0..20 {
            state.observe(true, true, || panic!(), || panic!()).unwrap();
        }
        for _ in 0..3 {
            state
                .observe(true, false, || panic!(), || panic!())
                .unwrap();
        }
        state.observe(true, true, || Ok(()), || panic!()).unwrap();
        assert!(state.applied);
        state
            .observe(true, false, || panic!(), || panic!())
            .unwrap();
        state.observe(true, true, || panic!(), || panic!()).unwrap();
        state
            .observe(
                false,
                false,
                || panic!(),
                || {
                    restored += 1;
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(restored, 2);
    }

    #[test]
    fn matches_running_executable_by_full_path() {
        let current = std::env::current_exe().unwrap();
        let different = current
            .with_file_name("unused")
            .join(current.file_name().unwrap());
        assert!(game_running(&[current.clone(), different.clone()]).unwrap());
        let mut process = None;
        assert!(find_game(std::slice::from_ref(&current), &mut process).unwrap());
        assert!(process.is_some());
        assert!(matches_game(std::process::id(), &[current]));
        assert!(!matches_game(
            std::process::id(),
            std::slice::from_ref(&different)
        ));
        assert!(!game_running(&[different]).unwrap());
        assert!(same_path(Path::new("Game.exe"), Path::new("GAME.EXE")));
    }

    #[test]
    #[ignore = "temporarily changes the interactive desktop background"]
    fn restores_windows_background_when_switched_off() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("restore.json");
        let original = with_wallpaper(Original::read)?;
        let monitor = Monitor::start(
            path.clone(),
            Settings {
                enabled: true,
                games: vec![std::env::current_exe()?],
                ..Default::default()
            },
            Journal::open(&directory.path().join("events.jsonl"))?,
        )?;
        let result = (|| {
            wait_for(|| Ok(path.exists() && with_wallpaper(Original::read)?.color == 0))?;
            monitor
                .send(Settings::default())
                .map_err(anyhow::Error::msg)?;
            wait_for(|| Ok(!path.exists()))?;
            anyhow::ensure!(
                with_wallpaper(Original::read)? == original,
                "Background not restored"
            );
            Ok(())
        })();
        monitor.stop();
        restore(&path)?;
        result
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and a picker fixture window"]
    fn finds_picker_window_and_restores_after_it_exits() -> Result<()> {
        let title = std::env::var("LTAC_PICKER_FIXTURE_TITLE")?;
        let close = std::env::var_os("LTAC_PICKER_FIXTURE_CLOSE")
            .context("Missing fixture exit signal path")?;
        let mut selected = None;
        wait_for(|| {
            selected = running_games()?
                .into_iter()
                .find(|game| game.title == title);
            Ok(selected.is_some())
        })?;
        let selected = selected.context("Missing picker window")?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("restore.json");
        let original = with_wallpaper(Original::read)?;
        let monitor = Monitor::start(
            path.clone(),
            Settings {
                enabled: true,
                games: vec![selected.path.clone()],
                ..Default::default()
            },
            Journal::open(&directory.path().join("events.jsonl"))?,
        )?;
        let result = (|| {
            wait_for(|| Ok(path.exists() && with_wallpaper(Original::read)?.color == 0))?;
            fs::write(close, [])?;
            wait_for(|| Ok(!path.exists()))?;
            anyhow::ensure!(
                !game_running(&[selected.path])?,
                "Fixture process is still running"
            );
            anyhow::ensure!(
                with_wallpaper(Original::read)? == original,
                "Background not restored"
            );
            Ok(())
        })();
        monitor.stop();
        restore(&path)?;
        result
    }

    fn wait_for(mut condition: impl FnMut() -> Result<bool>) -> Result<()> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !condition()? {
            anyhow::ensure!(
                std::time::Instant::now() < deadline,
                "Background change timed out"
            );
            thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    }
}
