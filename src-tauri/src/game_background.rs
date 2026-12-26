//! Runs in the tray's interactive Windows session, independently of the TV service.
use super::*;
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
    let mut prefs = Preferences::from(&read(&state)?);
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
    state.game_background.send(prefs.game_background.clone())?;
    update(&state.view, &app, |s| {
        s.game_background = prefs.game_background
    });
    Ok(())
}

pub(super) struct Monitor {
    changes: mpsc::Sender<Option<Settings>>,
    worker: StdMutex<Option<JoinHandle<()>>>,
}

impl Monitor {
    pub(super) fn start(path: PathBuf, settings: Settings, journal: Journal) -> Result<Self> {
        let (changes, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("ltac-game-background".into())
            .spawn(move || {
                monitor(path, settings, receiver, journal);
            })?;
        Ok(Self {
            changes,
            worker: StdMutex::new(Some(worker)),
        })
    }

    fn send(&self, settings: Settings) -> panel_ipc::Reply {
        self.changes.send(Some(settings)).map_err(|e| e.to_string())
    }

    pub(super) fn stop(&self) {
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = self.changes.send(None);
            let _ = worker.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn monitor(
    path: PathBuf,
    mut settings: Settings,
    changes: mpsc::Receiver<Option<Settings>>,
    mut journal: Journal,
) {
    let mut applied = false;
    let mut previous_error = None;
    let mut report = |result: Result<()>| {
        let error = result.err().map(|e| format!("{e:#}"));
        if error != previous_error {
            let _ = journal.record("game_background_status", json!({"error": error}));
            previous_error = error.clone();
        }
        error.is_some()
    };
    loop {
        let watching = settings.enabled && !settings.games.is_empty();
        let result = (|| {
            // Recover an interrupted restore/apply before taking a new snapshot.
            if !applied {
                restore(&path)?;
            }
            let running = watching && game_running(&settings.games)?;
            match (running, applied) {
                (true, false) => {
                    if let Err(error) = apply_black(&path) {
                        restore(&path).context(format!("Apply black desktop: {error:#}"))?;
                        return Err(error);
                    }
                    applied = true;
                }
                (false, true) => {
                    applied = false;
                    restore(&path)?;
                }
                _ => {}
            }
            Ok(())
        })();
        let failed = report(result);
        let change = if failed || watching {
            let delay = Duration::from_millis(if failed { 1000 } else { 250 });
            match changes.recv_timeout(delay) {
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                value => value.ok().flatten(),
            }
        } else {
            changes.recv().ok().flatten()
        };
        match change {
            Some(next) => settings = next,
            None => {
                report(restore(&path));
                return;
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

fn game_running(games: &[PathBuf]) -> Result<bool> {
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
            let mut image = [0u16; 32_768];
            if let Some(path) = process_image(entry.th32ProcessID, &mut image)
                && candidates
                    .iter()
                    .any(|(_, registered)| same_wide(registered, path))
            {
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
    let _process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut length = buffer.len() as u32;
    let success =
        unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) };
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
    fn matches_running_executable_by_full_path() {
        let current = std::env::current_exe().unwrap();
        let different = current
            .with_file_name("unused")
            .join(current.file_name().unwrap());
        assert!(game_running(&[current.clone(), different.clone()]).unwrap());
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
