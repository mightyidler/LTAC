use super::*;
use std::{
    os::windows::ffi::OsStrExt,
    ptr::null_mut,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
};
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
const CHECK_WINDOWS: Duration = Duration::from_millis(50);
const RECOVERY_INTERVAL: Duration = Duration::from_millis(250);

fn repaint_xaml() {
    let mut painter = null_mut();
    loop {
        painter = unsafe { FindWindowExW(HWND_MESSAGE, painter, PAINTER, std::ptr::null()) };
        if painter.is_null() {
            break;
        }
        unsafe { PostMessageW(painter, WM_APP + 1, 0, 0) };
    }
}

pub(super) struct Monitor {
    stop: mpsc::Sender<()>,
    thread: thread::JoinHandle<()>,
}

impl Monitor {
    pub(super) fn start(app: Backend) -> Result<Self> {
        let (stop, commands) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("LTAC taskbar".into())
            .spawn(move || watch(&app, &commands))?;
        Ok(Self { stop, thread })
    }

    pub(super) fn stop(self) {
        let _ = self.stop.send(());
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
        snapshot.taskbar_error = false;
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

fn watch(app: &Backend, commands: &mpsc::Receiver<()>) {
    let Ok(controller) = Controller::create() else {
        report_error(app, true);
        return;
    };
    let mut explorer = 0;
    let mut attachment = Attachment::default();
    let mut legacy = LegacyTaskbars::default();
    let mut failed = false;
    loop {
        let primary = unsafe { FindWindowW(w!("Shell_TrayWnd"), std::ptr::null()) };
        if !primary.is_null() {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(primary, &mut pid) };
            if explorer != pid {
                explorer = pid;
                attachment = Attachment::default();
                unsafe { RemovePropW(controller.0, READY) };
            }
            let opaque = has_maximized_window();
            let problem = if xaml_taskbar(primary) {
                legacy.restore();
                controller.set_mode(Some(opaque));
                attachment.update(controller.0, pid)
            } else {
                controller.set_mode(None);
                !legacy.apply(primary, opaque)
            };
            if failed != problem {
                failed = problem;
                report_error(app, failed);
            }
        }
        if !matches!(
            commands.recv_timeout(CHECK_WINDOWS),
            Err(RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    legacy.restore();
}

fn report_error(app: &Backend, failed: bool) {
    if let Some(state) = app.try_state() {
        update(&state.view, app, |snapshot| {
            if snapshot.taskbar_enabled {
                snapshot.taskbar_error = failed;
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

fn xaml_taskbar(primary: HWND) -> bool {
    let class = w!("Windows.UI.Composition.DesktopWindowContentBridge");
    let bridge = unsafe { FindWindowExW(primary, null_mut(), class, std::ptr::null()) };
    !bridge.is_null()
        && unsafe { FindWindowExW(primary, bridge, class, std::ptr::null()) }.is_null()
}

#[derive(Default)]
struct Attachment {
    tries: usize,
    library: Option<tempfile::TempPath>,
    next: Option<std::time::Instant>,
    attached: bool,
}

impl Attachment {
    fn update(&mut self, controller: HWND, pid: u32) -> bool {
        if !unsafe { GetPropW(controller, READY) }.is_null() {
            return false;
        }
        let now = std::time::Instant::now();
        let Some(next) = self.next else {
            // A watcher from an earlier LTAC run can reconnect on its next tick.
            self.next = Some(now + RECOVERY_INTERVAL);
            return false;
        };
        if now < next {
            return false;
        }
        if self.attached || self.tries >= 20 {
            return true;
        }
        let connection = format!("VisualDiagConnection{}\0", self.tries + 1)
            .encode_utf16()
            .collect::<Vec<_>>();
        self.tries += 1;
        self.attached = self.attach(pid, &connection).unwrap_or(false);
        self.next = Some(
            now + if self.attached {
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
    last_apply: Option<(HWND, bool, std::time::Instant, bool)>,
}

impl LegacyTaskbars {
    fn apply(&mut self, primary: HWND, opaque: bool) -> bool {
        let now = std::time::Instant::now();
        if let Some((window, previous_mode, applied, ok)) = self.last_apply
            && window == primary
            && previous_mode == opaque
            && now.duration_since(applied) < RECOVERY_INTERVAL
        {
            return ok;
        }
        self.windows.clear();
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
            if after.is_null() {
                break;
            }
            self.windows.push(after);
        }
        let mut ok = true;
        for &window in &self.windows {
            ok &= accent(window, opaque);
        }
        self.last_apply = Some((primary, opaque, now, ok));
        ok
    }

    fn restore(&mut self) {
        self.last_apply = None;
        for window in self.windows.drain(..) {
            unsafe { SendNotifyMessageW(window, WM_DWMCOMPOSITIONCHANGED, 0, 0) };
        }
    }
}
