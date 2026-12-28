//! Each monitor owns its WinEvent hooks and message pump. Callbacks run only
//! on the registering thread and never change the desktop or run app code.
use std::{
    cell::RefCell,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
};
use windows_sys::Win32::{
    Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateEventW, INFINITE, SetEvent},
    UI::WindowsAndMessaging::*,
};

pub(super) const RECONCILE: Duration = Duration::from_secs(10);
const WINDOW_BURST: Duration = Duration::from_millis(16);
const GAME_BURST: Duration = Duration::from_millis(60);

#[derive(Clone)]
pub(super) struct Wake(Arc<OwnedHandle>);
impl Wake {
    pub fn new() -> io::Result<Self> {
        let handle = unsafe { CreateEventW(null(), 0, 0, null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Arc::new(unsafe {
            OwnedHandle::from_raw_handle(handle)
        })))
    }

    pub fn notify(&self) {
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }
}

#[derive(Default)]
struct Pending {
    windows: bool,
    pids: Vec<u32>,
}
thread_local! {
    static PENDING: RefCell<Pending> = const { RefCell::new(Pending { windows: false, pids: Vec::new() }) };
}

fn top_level(event: u32, window: HWND, object: i32, child: i32) -> bool {
    if event < EVENT_OBJECT_CREATE {
        return true;
    }
    if object != OBJID_WINDOW || child != 0 || window.is_invalid() {
        return false;
    }
    // A destroyed HWND may already be gone. Do not inspect it.
    event == EVENT_OBJECT_DESTROY
        || unsafe { GetWindowLongW(window.0, GWL_STYLE) as u32 & WS_CHILD == 0 }
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if top_level(event, window, object, child) {
        PENDING.with(|events| events.borrow_mut().windows = true);
    }
}

unsafe extern "system" fn shown(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if window.is_invalid() || !top_level(event, window, object, child) {
        return;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window.0, &mut pid) };
    PENDING.with(|events| {
        let mut events = events.borrow_mut();
        if pid != 0 && events.pids.len() < 64 && !events.pids.contains(&pid) {
            events.pids.push(pid);
        }
    });
}

pub(super) struct Events(Vec<HWINEVENTHOOK>);

impl Events {
    pub fn taskbar() -> Self {
        Self::listen(
            &[
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
                (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
                (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH),
                (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
                (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
                (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            ],
            false,
        )
    }

    pub fn games() -> Self {
        Self::listen(
            &[
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
            ],
            true,
        )
    }

    fn listen(ranges: &[(u32, u32)], games: bool) -> Self {
        let mut hooks = Vec::new();
        for &(first, last) in ranges {
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    None,
                    Some(if games { shown } else { changed }),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.is_invalid() {
                hooks.push(hook);
            }
        }
        Self(hooks)
    }

    pub fn count(&self) -> usize {
        self.0.len()
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        for hook in self.0.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        PENDING.with(|events| events.replace(Pending::default()));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Signal,
    Exited,
    Window,
    Deadline,
}

/// Block until a command, process exit, relevant window event or the deadline.
/// Batch changes for a bounded interval, never extend it for another event.
pub(super) fn wait(
    wake: &Wake,
    process: Option<&OwnedHandle>,
    deadline: Option<Instant>,
    mut relevant: impl FnMut(u32) -> bool,
) -> io::Result<Reason> {
    let mut handles = [wake.0.as_raw_handle(), std::ptr::null_mut()];
    let count = if let Some(process) = process {
        handles[1] = process.as_raw_handle();
        2
    } else {
        1
    };
    let mut burst = None;
    loop {
        // Some window APIs also pump callbacks before we enter the wait.
        let pending = PENDING.with(|events| events.take());
        if burst.is_none() {
            if pending.windows {
                burst = Some(Instant::now() + WINDOW_BURST);
            } else if pending.pids.into_iter().any(&mut relevant) {
                burst = Some(Instant::now() + GAME_BURST);
            }
        }
        let until = match (deadline, burst) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => deadline.or(burst),
        };
        let ms = until.map_or(INFINITE, |end| {
            end.saturating_duration_since(Instant::now())
                .as_nanos()
                .div_ceil(1_000_000)
                .min(u128::from(INFINITE - 1)) as u32
        });
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(
                count,
                handles.as_ptr(),
                ms,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if result == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        if result == WAIT_OBJECT_0 {
            return Ok(Reason::Signal);
        }
        if count == 2 && result == WAIT_OBJECT_0 + 1 {
            return Ok(Reason::Exited);
        }
        if result != WAIT_TIMEOUT {
            let mut message = MSG::default();
            for _ in 0..64 {
                if unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0
                {
                    break;
                }
                unsafe { DispatchMessageW(&message) };
            }
        }
        let now = Instant::now();
        if deadline.is_some_and(|end| now >= end) {
            return Ok(Reason::Deadline);
        }
        if burst.is_some_and(|end| now >= end) {
            return Ok(Reason::Window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_register_and_release_on_their_own_thread() {
        for _ in 0..2 {
            let taskbar = Events::taskbar();
            assert_eq!(taskbar.count(), 7);
            drop(taskbar);
            let games = Events::games();
            assert_eq!(games.count(), 2);
            drop(games);
        }
    }

    #[test]
    fn command_wakes_idle_monitor_and_has_priority_over_a_pending_change() {
        let wake = Wake::new().unwrap();
        PENDING.with(|events| events.borrow_mut().windows = true);
        wake.notify();
        assert_eq!(wait(&wake, None, None, |_| false).unwrap(), Reason::Signal);
        assert_eq!(
            wait(&wake, None, Some(Instant::now()), |_| false).unwrap(),
            Reason::Deadline
        );
    }

    #[test]
    fn coalesces_window_changes_and_filters_unrelated_game_events() {
        let wake = Wake::new().unwrap();
        for _ in 0..100 {
            unsafe {
                changed(
                    HWINEVENTHOOK::default(),
                    EVENT_SYSTEM_FOREGROUND,
                    HWND::default(),
                    0,
                    0,
                    0,
                    0,
                )
            };
        }
        assert_eq!(
            wait(
                &wake,
                None,
                Some(Instant::now() + Duration::from_secs(2)),
                |_| false
            )
            .unwrap(),
            Reason::Window
        );
        PENDING.with(|events| events.borrow_mut().pids.extend([3, 4]));
        assert_eq!(
            wait(
                &wake,
                None,
                Some(Instant::now() + Duration::from_millis(100)),
                |pid| pid == 5
            )
            .unwrap(),
            Reason::Deadline
        );
        PENDING.with(|events| events.borrow_mut().pids.extend([3, 5]));
        assert_eq!(
            wait(
                &wake,
                None,
                Some(Instant::now() + Duration::from_secs(2)),
                |pid| pid == 5
            )
            .unwrap(),
            Reason::Window
        );
    }

    #[test]
    fn waits_for_process_exit_and_accepts_new_commands_afterward() {
        use std::os::windows::process::CommandExt;
        let wake = Wake::new().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--list", "--exact", "nonexistent"])
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        use std::os::windows::io::AsHandle;
        let handle = child.as_handle().try_clone_to_owned().unwrap();
        let reason = wait(
            &wake,
            Some(&handle),
            Some(Instant::now() + RECONCILE),
            |_| false,
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(reason, Reason::Exited);
        wake.notify();
        assert_eq!(
            wait(&wake, Some(&handle), None, |_| false).unwrap(),
            Reason::Signal
        );
    }
}
