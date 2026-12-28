use super::desktop_events::{self, Events, RECONCILE, Reason, Wake};
use super::*;
use std::{os::windows::ffi::OsStrExt, ptr::null_mut, thread, time::Instant};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HWND, LPARAM},
        System::LibraryLoader::{
            GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{GUID, HRESULT, PCWSTR},
    s, w,
};

// Use a separate controller name from older extensions still resident in Explorer.
const NAME: PCWSTR = w!("LTAC.Taskbar.Controller.5");
const PAINTER: PCWSTR = w!("LTAC.Taskbar.Painter.5");
const MODE: PCWSTR = w!("LTAC.Taskbar.Mode");
const READY: PCWSTR = w!("LTAC.Taskbar.Ready");
const SITE: GUID = GUID::from_u128(0xf2f3a811_4d26_4adc_967f_7002ea613b38);
// Confirm that the same tray and rendering host survive a short startup burst.
const CONFIRM_TRAY: Duration = Duration::from_millis(32);
const RECOVERY_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Issue {
    Unavailable,
    ExplorerRestarted,
}

impl Issue {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "작업 표시줄 스타일을 적용하지 못했어요.",
            Self::ExplorerRestarted => {
                "탐색기가 다시 시작돼 작업 표시줄 효과를 중단했어요. 설정은 유지됩니다."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tray {
    pid: u32,
    window: usize,
    host: usize,
    xaml: bool,
}

fn current_tray() -> Option<Tray> {
    let primary = unsafe { FindWindowW(w!("Shell_TrayWnd"), std::ptr::null()) };
    let shell = unsafe { GetShellWindow() };
    if primary.is_null() || shell.is_null() {
        return None;
    }
    let mut pid = 0;
    let mut shell_pid = 0;
    unsafe {
        GetWindowThreadProcessId(primary, &mut pid);
        GetWindowThreadProcessId(shell, &mut shell_pid);
    }
    let mut rect = windows_sys::Win32::Foundation::RECT::default();
    if pid == 0
        || pid != shell_pid
        || unsafe { IsWindowVisible(primary) == 0 || GetWindowRect(primary, &mut rect) == 0 }
        || rect.right <= rect.left
        || rect.bottom <= rect.top
    {
        return None;
    }
    let (host, xaml) = taskbar_host(primary)?;
    Some(Tray {
        pid,
        window: primary as usize,
        host: host as usize,
        xaml,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Wait,
    Apply(Tray),
    Stop { previous: u32, current: u32 },
}

#[derive(Default)]
struct ShellGuard {
    candidate: Option<(Tray, Instant)>,
    // Never forget a process we touched just because its windows disappeared.
    // A new monitor (explicit off/on) is needed to target a different process.
    owner: Option<u32>,
}

impl ShellGuard {
    fn observe(&mut self, tray: Option<Tray>, now: Instant) -> Decision {
        let Some(tray) = tray else {
            self.candidate = None;
            return Decision::Wait;
        };
        if let Some(previous) = self.owner
            && previous != tray.pid
        {
            return Decision::Stop {
                previous,
                current: tray.pid,
            };
        }
        match self.candidate {
            Some((last, deadline)) if last == tray => {
                if now >= deadline {
                    self.owner = Some(tray.pid);
                    return Decision::Apply(tray);
                }
            }
            _ => self.candidate = Some((tray, now + CONFIRM_TRAY)),
        }
        Decision::Wait
    }
}

fn painters() -> impl Iterator<Item = HWND> {
    let mut painter = null_mut();
    std::iter::from_fn(move || {
        painter = unsafe { FindWindowExW(HWND_MESSAGE, painter, PAINTER, std::ptr::null()) };
        (!painter.is_null()).then_some(painter)
    })
}

fn repaint_xaml() {
    for painter in painters() {
        unsafe { PostMessageW(painter, WM_APP + 1, 0, 0) };
    }
}

fn resident_painter(pid: u32) -> bool {
    painters().any(|window| LegacyTaskbars::owned_by(window, pid))
}

pub(super) struct Monitor {
    stop: Wake,
    thread: thread::JoinHandle<()>,
}

impl Monitor {
    pub(super) fn start(app: Backend) -> Result<Self> {
        let stop = Wake::new()?;
        let commands = stop.clone();
        let thread = thread::Builder::new()
            .name("LTAC taskbar".into())
            .spawn(move || watch(&app, &commands))?;
        Ok(Self { stop, thread })
    }

    pub(super) fn stop(self) {
        self.stop.notify();
        let _ = self.thread.join();
    }
}

pub(super) async fn set_enabled(
    state: Arc<Desktop>,
    app: Backend,
    enabled: bool,
) -> panel_ipc::Reply {
    let _operation = state.operation.lock().await;
    let previous = read(&state)?;
    if previous.taskbar_enabled == enabled {
        return Ok(());
    }
    let mut preferences = Preferences::from(&previous);
    preferences.taskbar_enabled = enabled;
    write_preferences(&state.path, &preferences)
        .map_err(|_| "설정을 저장하지 못했어요.".to_string())?;
    update(&state.view, &app, |snapshot| {
        snapshot.taskbar_enabled = enabled;
        snapshot.taskbar_issue = None;
    });
    let mut monitor = state.taskbar.lock().unwrap_or_else(|e| e.into_inner());
    if enabled {
        match Monitor::start(app.clone()) {
            Ok(started) => *monitor = Some(started),
            Err(error) => {
                preferences.taskbar_enabled = false;
                let _ = write_preferences(&state.path, &preferences);
                update(&state.view, &app, |snapshot| {
                    snapshot.taskbar_enabled = false
                });
                return Err(error.to_string());
            }
        }
    } else if let Some(running) = monitor.take() {
        running.stop();
    }
    Ok(())
}

struct Controller(HWND);

impl Controller {
    fn create() -> Result<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("Static"),
                NAME,
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        anyhow::ensure!(!hwnd.is_null(), "Create the taskbar controller");
        Ok(Self(hwnd))
    }

    fn set_mode(&self, opaque: Option<bool>) {
        let mode = match opaque {
            Some(false) => 1,
            Some(true) => 2,
            None => 0,
        };
        unsafe {
            if GetPropW(self.0, MODE) as usize == mode {
                return;
            }
            if mode == 0 {
                RemovePropW(self.0, MODE);
            } else if SetPropW(self.0, MODE, mode as _) == 0 {
                return;
            }
        }
        repaint_xaml();
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.set_mode(None);
        unsafe { DestroyWindow(self.0) };
    }
}

fn watch(app: &Backend, commands: &Wake) {
    let Ok(controller) = Controller::create() else {
        report_issue(app, Some(Issue::Unavailable));
        return;
    };
    let started = Instant::now();
    let start_tick = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    let events = Events::taskbar();
    let mut guard = ShellGuard::default();
    let mut first_apply = true;
    let mut attachment = Attachment::default();
    let mut legacy = LegacyTaskbars::default();
    let mut failed = false;
    let mut missing_since = None;
    loop {
        let mut deadline = Instant::now() + RECONCILE;
        match guard.observe(current_tray(), Instant::now()) {
            Decision::Wait => {
                if let Some((_, stable_at)) = guard.candidate {
                    missing_since = None;
                    deadline = stable_at;
                } else if missing_since.get_or_insert_with(Instant::now).elapsed() < RECONCILE {
                    deadline = Instant::now() + RECOVERY_INTERVAL;
                }
            }
            Decision::Stop { previous, current } => {
                if let Some(state) = app.try_state() {
                    let _ = state.journal.clone().record(
                        "taskbar_explorer_changed",
                        json!({"previous_pid": previous, "current_pid": current}),
                    );
                }
                report_issue(app, Some(Issue::ExplorerRestarted));
                // Stale tray handles may have been reused by the new shell.
                return;
            }
            Decision::Apply(tray) => {
                missing_since = None;
                let opaque = has_maximized_window();
                if std::mem::take(&mut first_apply)
                    && let Some(state) = app.try_state()
                {
                    let _ = state.journal.clone().record(
                        "taskbar_apply_started",
                        json!({"pid":tray.pid,"wait_ms":started.elapsed().as_millis(),"xaml":tray.xaml,"opaque":opaque,"window_hooks":events.count()}),
                    );
                }
                let problem = if tray.xaml {
                    legacy.restore();
                    controller.set_mode(Some(opaque));
                    let problem = attachment.update(controller.0, tray.pid, app, start_tick);
                    if let Some(next) = attachment.next.filter(|next| *next > Instant::now()) {
                        deadline = deadline.min(next);
                    }
                    problem
                } else {
                    controller.set_mode(None);
                    !legacy.apply(tray, opaque)
                };
                if failed != problem {
                    failed = problem;
                    report_issue(app, failed.then_some(Issue::Unavailable));
                }
            }
        }
        match desktop_events::wait(commands, None, Some(deadline), |_| false) {
            Ok(Reason::Signal) => break,
            Ok(_) => {}
            Err(_) => {
                report_issue(app, Some(Issue::Unavailable));
                break;
            }
        }
    }
    legacy.restore();
}

fn report_issue(app: &Backend, issue: Option<Issue>) {
    if let Some(state) = app.try_state() {
        update(&state.view, app, |snapshot| {
            if snapshot.taskbar_enabled {
                snapshot.taskbar_issue = issue;
            }
        });
    }
}

fn has_maximized_window() -> bool {
    unsafe extern "system" fn visit(window: HWND, context: LPARAM) -> i32 {
        let visible = unsafe {
            IsWindowVisible(window) != 0 && IsZoomed(window) != 0 && IsIconic(window) == 0
        };
        if !visible || window == unsafe { GetShellWindow() } {
            return 1;
        }
        let ex_style = unsafe { GetWindowLongW(window, GWL_EXSTYLE) } as u32;
        let owned = !unsafe { GetWindow(window, GW_OWNER) }.is_null();
        if ex_style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
            || (owned && ex_style & WS_EX_APPWINDOW == 0)
        {
            return 1;
        }
        let mut cloaked = 0u32;
        let _ = unsafe {
            DwmGetWindowAttribute(
                windows::Win32::Foundation::HWND(window),
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                size_of::<u32>() as u32,
            )
        };
        if cloaked != 0 {
            return 1;
        }
        unsafe { *(context as *mut bool) = true };
        0
    }
    let mut found = false;
    unsafe { EnumWindows(Some(visit), (&mut found as *mut bool) as LPARAM) };
    found
}

fn taskbar_host(primary: HWND) -> Option<(HWND, bool)> {
    let class = w!("Windows.UI.Composition.DesktopWindowContentBridge");
    let child = |after, class| unsafe { FindWindowExW(primary, after, class, std::ptr::null()) };
    let bridge = child(null_mut(), class);
    if bridge.is_null() {
        // The modern tray also has zero bridges while Explorer constructs it.
        // Only take the classic path if its toolbar host actually exists.
        let toolbar = child(null_mut(), w!("ReBarWindow32"));
        return (!toolbar.is_null()).then_some((toolbar, false));
    }
    Some((bridge, child(bridge, class).is_null()))
}

#[derive(Default)]
struct Attachment {
    tries: usize,
    library: Option<tempfile::TempPath>,
    next: Option<std::time::Instant>,
    attached: bool,
    reported: bool,
}

impl Attachment {
    fn update(&mut self, controller: HWND, pid: u32, app: &Backend, start_tick: u64) -> bool {
        let ready = unsafe { GetPropW(controller, READY) } as u64;
        if ready != 0 {
            // Older resident extensions use 1 as a boolean acknowledgement.
            if !std::mem::replace(&mut self.reported, true)
                && let Some(state) = app.try_state()
            {
                let _ = state.journal.clone().record(
                    "taskbar_first_fill",
                    json!({"pid": pid, "elapsed_ms":ready.checked_sub(start_tick)}),
                );
            }
            self.next = None;
            return false;
        }
        let now = std::time::Instant::now();
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        if resident_painter(pid) {
            // Never load a second extension just because a busy UI thread
            // hasn't acknowledged ApplyMode yet.
            if self.next.is_some() {
                return true;
            }
            self.next = Some(now + Duration::from_secs(5));
            return false;
        }
        if self.attached || self.tries >= 20 {
            return true;
        }
        let connection = format!("VisualDiagConnection{}\0", self.tries + 1)
            .encode_utf16()
            .collect::<Vec<_>>();
        self.tries += 1;
        if self.tries == 1
            && let Some(state) = app.try_state()
        {
            let _ = state.journal.clone().record(
                "taskbar_attachment_started",
                json!({"pid": pid, "version": env!("CARGO_PKG_VERSION")}),
            );
        }
        self.attached = self.attach(pid, &connection).unwrap_or(false);
        self.next = Some(
            Instant::now()
                + if self.attached {
                    Duration::from_secs(5)
                } else {
                    RECOVERY_INTERVAL
                },
        );
        false
    }

    fn attach(&mut self, pid: u32, connection: &[u16]) -> Result<bool> {
        if self.library.is_none() {
            let mut dll = tempfile::Builder::new()
                .prefix("LTAC-taskbar-")
                .suffix(".dll")
                .tempfile()?;
            dll.write_all(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/LtacTaskbarExtension.dll"
            )))?;
            dll.as_file().sync_all()?;
            self.library = Some(dll.into_temp_path());
        }
        let path: &Path = self.library.as_ref().unwrap().as_ref();
        let path = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let xaml = unsafe {
            LoadLibraryExW(
                w!("Windows.UI.Xaml.dll"),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        anyhow::ensure!(!xaml.is_null(), "Load Windows XAML diagnostics");
        type Initialize =
            unsafe extern "system" fn(PCWSTR, u32, PCWSTR, PCWSTR, GUID, PCWSTR) -> HRESULT;
        let init = unsafe { GetProcAddress(xaml, s!("InitializeXamlDiagnosticsEx")) };
        let result = init.and_then(|init| {
            // XAML diagnostics permits one initialization per calling thread.
            thread::scope(|scope| {
                scope
                    .spawn(move || {
                        let init: Initialize = unsafe { std::mem::transmute(init) };
                        unsafe {
                            init(
                                connection.as_ptr(),
                                pid,
                                std::ptr::null(),
                                path.as_ptr(),
                                SITE,
                                std::ptr::null(),
                            )
                        }
                    })
                    .join()
                    .ok()
            })
        });
        unsafe { FreeLibrary(xaml) };
        Ok(result.is_some_and(|hr| hr >= 0))
    }
}

#[repr(C)]
struct Accent {
    state: u32,
    flags: u32,
    color: u32,
    animation: u32,
}

fn accent(window: HWND, opaque: bool) -> bool {
    #[repr(C)]
    struct Attribute {
        id: u32,
        data: *const Accent,
        size: usize,
    }
    type SetAttribute = unsafe extern "system" fn(HWND, *const Attribute) -> i32;
    let Some(set_attribute) = (unsafe {
        GetProcAddress(
            GetModuleHandleW(w!("user32.dll")),
            s!("SetWindowCompositionAttribute"),
        )
    }) else {
        return false;
    };
    let set_attribute: SetAttribute = unsafe { std::mem::transmute(set_attribute) };
    let policy = Accent {
        state: if opaque { 1 } else { 2 },
        flags: 2,
        color: if opaque { 0xff00_0000 } else { 0 },
        animation: 0,
    };
    let attribute = Attribute {
        id: 19,
        data: &policy,
        size: size_of::<Accent>(),
    };
    unsafe { set_attribute(window, &attribute) != 0 }
}

#[derive(Default)]
struct LegacyTaskbars {
    windows: Vec<HWND>,
    owner: u32,
    last_apply: Option<(HWND, bool, std::time::Instant, bool)>,
}

impl LegacyTaskbars {
    fn owned_by(window: HWND, owner: u32) -> bool {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        owner != 0 && owner == pid
    }

    fn apply(&mut self, tray: Tray, opaque: bool) -> bool {
        let primary = tray.window as HWND;
        let now = std::time::Instant::now();
        if let Some((window, previous_mode, applied, ok)) = self.last_apply
            && window == primary
            && previous_mode == opaque
            && now.duration_since(applied) < RECONCILE
        {
            return ok;
        }
        self.windows.clear();
        self.owner = tray.pid;
        self.windows.push(primary);
        let mut after = null_mut();
        loop {
            after = unsafe {
                FindWindowExW(
                    null_mut(),
                    after,
                    w!("Shell_SecondaryTrayWnd"),
                    std::ptr::null(),
                )
            };
            if after.is_null() || self.windows.contains(&after) {
                break;
            }
            self.windows.push(after);
        }
        let mut ok = true;
        for &window in &self.windows {
            ok &= Self::owned_by(window, self.owner) && accent(window, opaque);
        }
        self.last_apply = Some((primary, opaque, now, ok));
        ok
    }

    fn restore(&mut self) {
        self.last_apply = None;
        for window in self.windows.drain(..) {
            if Self::owned_by(window, self.owner) {
                unsafe { SendNotifyMessageW(window, WM_DWMCOMPOSITIONCHANGED, 0, 0) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    #[test]
    fn native_paint_survives_synchronous_visual_removal() {
        let status =
            std::process::Command::new(Path::new(env!("OUT_DIR")).join("taskbar_test.exe"))
                .status()
                .expect("run isolated taskbar test");
        assert!(status.success(), "native taskbar test: {status}");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn optimized_first_paint_uses_windows_xaml_objects() {
        let status =
            std::process::Command::new(Path::new(env!("OUT_DIR")).join("taskbar_xaml_test.exe"))
                .status()
                .expect("run isolated optimized XAML test");
        assert!(status.success(), "optimized XAML first paint: {status}");
    }

    fn tray(pid: u32) -> Tray {
        Tray {
            pid,
            window: 100,
            host: 200,
            xaml: true,
        }
    }

    #[test]
    fn new_and_existing_shells_start_as_soon_as_the_tray_is_ready() {
        for xaml in [true, false] {
            let now = Instant::now();
            let current = Tray { xaml, ..tray(1) };
            let mut guard = ShellGuard::default();
            assert_eq!(guard.observe(None, now), Decision::Wait);
            assert_eq!(guard.observe(Some(current), now), Decision::Wait);
            assert_eq!(
                guard.observe(Some(current), now + Duration::from_millis(16)),
                Decision::Wait
            );
            assert_eq!(
                guard.observe(Some(current), now + Duration::from_millis(32)),
                Decision::Apply(current)
            );
        }
    }

    #[test]
    fn unstable_shells_before_first_attempt_can_be_replaced() {
        let mut guard = ShellGuard::default();
        let mut now = Instant::now();
        for pid in 1..=17 {
            assert_eq!(guard.observe(Some(tray(pid)), now), Decision::Wait);
            now += CONFIRM_TRAY;
        }
        assert_eq!(
            guard.observe(Some(tray(17)), now),
            Decision::Apply(tray(17))
        );
    }

    #[test]
    fn restart_after_first_attempt_never_targets_another_explorer() {
        // A delay alone cannot stop an attach-triggered crash: simulate a
        // crash after the delay, including an absent tray between processes.
        for xaml in [false, true] {
            let mut guard = ShellGuard::default();
            let now = Instant::now();
            let first = Tray { xaml, ..tray(1) };
            guard.observe(Some(first), now);
            let start = now + CONFIRM_TRAY;
            assert_eq!(guard.observe(Some(first), start), Decision::Apply(first));
            assert_eq!(
                guard.observe(Some(first), start + CONFIRM_TRAY),
                Decision::Apply(first)
            );
            assert_eq!(
                guard.observe(None, start + RECOVERY_INTERVAL),
                Decision::Wait
            );
            for pid in 2..=17 {
                let next = start + Duration::from_secs(1) * pid;
                assert_eq!(
                    guard.observe(Some(tray(pid)), next),
                    Decision::Stop {
                        previous: 1,
                        current: pid
                    }
                );
            }
        }
    }

    #[test]
    fn missing_or_rebuilt_tray_and_changing_backend_restart_the_wait() {
        let mut guard = ShellGuard::default();
        let mut now = Instant::now();
        let original = tray(1);
        let rebuilt = Tray {
            window: 101,
            ..original
        };
        let legacy = Tray {
            xaml: false,
            ..rebuilt
        };
        for sample in [
            Some(original),
            None,
            Some(original),
            Some(rebuilt),
            Some(Tray {
                host: 201,
                ..rebuilt
            }),
            Some(legacy),
        ] {
            assert_eq!(guard.observe(sample, now), Decision::Wait);
            now += CONFIRM_TRAY / 2;
            assert_eq!(guard.observe(sample, now), Decision::Wait);
        }
        assert_eq!(
            guard.observe(Some(legacy), now + CONFIRM_TRAY / 2),
            Decision::Apply(legacy)
        );
    }
}
