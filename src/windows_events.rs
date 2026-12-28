//! Event-only Windows power notifications. A hidden top-level window receives
//! WM_POWERBROADCAST; no timer, polling, service or visible window is created.
use crate::sync::NoticeSender;
use crate::sync::{Event, Notice};
use anyhow::{Context, Result, bail};
use std::{
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange,
    },
    Networking::WinSock::AF_INET,
    System::{
        LibraryLoader::GetModuleHandleW,
        Power::{
            POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
            RegisterSuspendResumeNotification, UnregisterPowerSettingNotification,
            UnregisterSuspendResumeNotification,
        },
        RemoteDesktop::{
            NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
            WTSUnRegisterSessionNotification,
        },
        SystemServices::GUID_SESSION_DISPLAY_STATUS,
    },
    UI::WindowsAndMessaging::*,
};

pub struct Source {
    hwnd: usize,
    thread: Option<std::thread::JoinHandle<()>>,
    shutdown_relay: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
}
struct ContextData {
    sender: NoticeSender,
    wait_for_suspend: bool,
    display_connections: std::cell::RefCell<Option<Vec<(i32, u32, u32)>>>,
    shutdown_relay: Arc<AtomicBool>,
    shutdown_query: std::cell::Cell<bool>,
}

/// Read connector IDs only on native notifications; never poll or read EDID here.
fn display_connections() -> Option<Vec<(i32, u32, u32)>> {
    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    unsafe {
        let (mut path_count, mut mode_count) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count) != 0
        {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            null_mut(),
        ) != 0
        {
            return None;
        }
        let mut connections = paths[..path_count as usize]
            .iter()
            .map(|path| {
                let target = &path.targetInfo;
                (
                    target.adapterId.HighPart,
                    target.adapterId.LowPart,
                    target.id,
                )
            })
            .collect::<Vec<_>>();
        connections.sort_unstable();
        Some(connections)
    }
}

struct NetworkRegistration(windows_sys::Win32::Foundation::HANDLE);
impl Drop for NetworkRegistration {
    fn drop(&mut self) {
        unsafe {
            CancelMibChangeNotify2(self.0);
        }
    }
}
unsafe extern "system" fn network_changed(
    context: *const std::ffi::c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // Runs on an OS callback thread. Nonblocking send only; cancellation is
    // performed by the window-owning thread before ContextData is dropped.
    if !context.is_null() {
        let sender = unsafe { &*context.cast::<NoticeSender>() };
        let _ = sender.send(Notice {
            preceding: None,
            event: Event::NetworkChanged,
            suspend_ack: None,
        });
    }
}

impl Source {
    pub async fn start(sender: NoticeSender, wait_for_suspend: bool) -> Result<Self> {
        let (ready_tx, ready_rx) = oneshot::channel();
        let shutdown_relay = Arc::new(AtomicBool::new(false));
        let relay = shutdown_relay.clone();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let thread = std::thread::spawn(move || {
            let mut ready_tx = Some(ready_tx);
            let result = unsafe {
                message_loop(
                    ContextData {
                        sender,
                        wait_for_suspend,
                        display_connections: std::cell::RefCell::new(display_connections()),
                        shutdown_relay: relay,
                        shutdown_query: std::cell::Cell::new(false),
                    },
                    &mut ready_tx,
                    &stop,
                )
            };
            if let Err(error) = result
                && let Some(tx) = ready_tx
            {
                let _ = tx.send(Err(format!("{error:#}")));
            }
        });
        let hwnd = ready_rx
            .await
            .context("Windows event thread exited during startup")?
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            hwnd,
            thread: Some(thread),
            shutdown_relay,
            stopping,
        })
    }

    /// Enabled only for the existing protected policy in service mode.
    pub fn set_shutdown_relay(&self, enabled: bool) {
        self.shutdown_relay.store(enabled, Ordering::Release);
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) } == 0 {
            // A full queue cannot accept WM_CLOSE. The loop cleans up on
            // its next message, without blocking the caller in join().
            return;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe fn message_loop(
    context: ContextData,
    ready: &mut Option<oneshot::Sender<std::result::Result<usize, String>>>,
    stopping: &AtomicBool,
) -> Result<()> {
    // All pointer-based calls are restricted to this window-owning thread.
    // Context outlives CreateWindow + the entire message pump + DestroyWindow.
    unsafe {
        let class: Vec<u16> = format!("LTAC.PowerEvents.{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let instance = GetModuleHandleW(null());
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&window_class) == 0 {
            return Err(std::io::Error::last_os_error())
                .context("Register power event window class");
        }
        // A message-only window would miss broadcasts. Keep the top-level
        // receiver out of the taskbar even when Explorer rebuilds its buttons.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            (&context as *const ContextData).cast(),
        );
        if hwnd.is_null() {
            UnregisterClassW(class.as_ptr(), instance);
            return Err(std::io::Error::last_os_error())
                .context("Create hidden power event window");
        }
        let display = RegisterPowerSettingNotification(
            hwnd,
            &GUID_SESSION_DISPLAY_STATUS,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        );
        let resume = RegisterSuspendResumeNotification(hwnd, DEVICE_NOTIFY_WINDOW_HANDLE);
        if display == 0 || resume == 0 {
            let error = std::io::Error::last_os_error();
            if display != 0 {
                UnregisterPowerSettingNotification(display);
            }
            if resume != 0 {
                UnregisterSuspendResumeNotification(resume);
            }
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
            return Err(error).context("Register Windows power notifications");
        }
        if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
            let error = std::io::Error::last_os_error();
            UnregisterPowerSettingNotification(display);
            UnregisterSuspendResumeNotification(resume);
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
            return Err(error).context("Register Windows session change notifications");
        }
        let mut network = null_mut();
        let code = NotifyIpInterfaceChange(
            AF_INET,
            Some(network_changed),
            // Only share the sender. ContextData also owns thread-local Cells.
            (&context.sender as *const NoticeSender).cast(),
            false,
            &mut network,
        );
        if code != 0 {
            WTSUnRegisterSessionNotification(hwnd);
            UnregisterPowerSettingNotification(display);
            UnregisterSuspendResumeNotification(resume);
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
            return Err(std::io::Error::from_raw_os_error(code as i32))
                .context("Register network change notifications");
        }
        let _network_registration = NetworkRegistration(network);
        let attached = ready
            .take()
            .is_some_and(|tx| tx.send(Ok(hwnd as usize)).is_ok());
        if !attached {
            WTSUnRegisterSessionNotification(hwnd);
            UnregisterPowerSettingNotification(display);
            UnregisterSuspendResumeNotification(resume);
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
            return Ok(());
        }
        let mut message: MSG = std::mem::zeroed();
        let failed = loop {
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result <= 0 {
                break result == -1;
            }
            if stopping.load(Ordering::Acquire) {
                break false;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        };
        WTSUnRegisterSessionNotification(hwnd);
        UnregisterPowerSettingNotification(display);
        UnregisterSuspendResumeNotification(resume);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        UnregisterClassW(class.as_ptr(), instance);
        if failed {
            bail!("Windows GetMessageW failed");
        }
        Ok(())
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_NCCREATE => {
                let create = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
                return 1;
            }
            WM_QUERYENDSESSION => {
                // A query can be cancelled by another application. Never send
                // OFF here and never veto Windows shutdown.
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData;
                if !context.is_null()
                    && (*context).shutdown_relay.load(Ordering::Acquire)
                    && (lparam as u32 & (ENDSESSION_CLOSEAPP | ENDSESSION_LOGOFF)) == 0
                {
                    (*context).shutdown_query.set(true);
                    shutdown_notice(hwnd, Event::ShutdownQuery);
                }
                return 1;
            }
            WM_ENDSESSION => {
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData;
                if !context.is_null()
                    && ((*context).shutdown_query.replace(false)
                        || (*context).shutdown_relay.load(Ordering::Acquire))
                    && (lparam as u32 & (ENDSESSION_CLOSEAPP | ENDSESSION_LOGOFF)) == 0
                {
                    shutdown_notice(
                        hwnd,
                        if wparam == 0 {
                            Event::ShutdownCancelled
                        } else {
                            Event::ShutdownConfirmed
                        },
                    );
                }
                if wparam != 0 && (lparam as u32 & ENDSESSION_CLOSEAPP) == 0 {
                    crate::lifecycle::begin_ending();
                    let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData;
                    if !context.is_null() {
                        let (ack, wait) = if (*context).wait_for_suspend {
                            let (tx, rx) = std::sync::mpsc::sync_channel(1);
                            (Some(tx), Some(rx))
                        } else {
                            (None, None)
                        };
                        if (*context)
                            .sender
                            .send(Notice {
                                preceding: None,
                                event: Event::SessionEnding,
                                suspend_ack: ack,
                            })
                            .is_ok()
                            && let Some(wait) = wait
                        {
                            // Completion must happen before returning: Windows
                            // may terminate the process immediately afterwards.
                            let _ = wait.recv_timeout(Duration::from_millis(1700));
                        }
                    }
                }
                return 0;
            }
            WM_WTSSESSION_CHANGE => {
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData;
                let event = match wparam as u32 {
                    WTS_SESSION_LOCK => Some(Event::SessionLocked),
                    WTS_SESSION_UNLOCK => Some(Event::SessionUnlocked),
                    _ => None,
                };
                if !context.is_null()
                    && let Some(event) = event
                {
                    let _ = (*context).sender.send(Notice {
                        preceding: None,
                        event,
                        suspend_ack: None,
                    });
                }
                return 0;
            }
            WM_DISPLAYCHANGE | WM_DEVICECHANGE => {
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData;
                if !context.is_null()
                    && let Some(current) = display_connections()
                {
                    let mut previous = (*context).display_connections.borrow_mut();
                    // Ignore USB, network and resolution-only changes. This is
                    // OS topology state, not an HDMI observation or OFF cache.
                    let changed = previous.as_ref().is_some_and(|old| *old != current);
                    *previous = Some(current);
                    if changed {
                        let _ = (*context).sender.send(Notice {
                            preceding: None,
                            event: Event::DisplayTopologyChanged,
                            suspend_ack: None,
                        });
                    }
                }
                return 0;
            }
            WM_POWERBROADCAST => {
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData;
                if !context.is_null() {
                    let event = match wparam as u32 {
                        PBT_APMSUSPEND => Some(Event::Suspend),
                        PBT_APMRESUMEAUTOMATIC => Some(Event::ResumeAutomatic),
                        PBT_APMRESUMESUSPEND => Some(Event::ResumeInteractive),
                        PBT_POWERSETTINGCHANGE if lparam != 0 => {
                            let setting = &*(lparam as *const POWERBROADCAST_SETTING);
                            let guid = setting.PowerSetting;
                            if guid.data1 == GUID_SESSION_DISPLAY_STATUS.data1
                                && guid.data2 == GUID_SESSION_DISPLAY_STATUS.data2
                                && guid.data3 == GUID_SESSION_DISPLAY_STATUS.data3
                                && guid.data4 == GUID_SESSION_DISPLAY_STATUS.data4
                                && setting.DataLength == 4
                            {
                                match setting.Data.as_ptr().cast::<u32>().read_unaligned() {
                                    0 => Some(Event::DisplayOff),
                                    1 => Some(Event::DisplayOn),
                                    2 => Some(Event::DisplayDimmed),
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    if let Some(event) = event {
                        let (ack, wait) = if event == Event::Suspend && (*context).wait_for_suspend
                        {
                            let (tx, rx) = std::sync::mpsc::sync_channel(1);
                            (Some(tx), Some(rx))
                        } else {
                            (None, None)
                        };
                        if (*context)
                            .sender
                            .send(Notice {
                                preceding: None,
                                event,
                                suspend_ack: ack,
                            })
                            .is_ok()
                            && let Some(wait) = wait
                        {
                            // Windows allows about two seconds for suspend work.
                            let _ = wait.recv_timeout(Duration::from_millis(1700));
                        }
                    }
                }
                return 1;
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                return 0;
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

/// Allow the existing desktop event router to relay intent to the service before
/// returning to Windows. This ACK covers local IPC only, never TV/network work.
unsafe fn shutdown_notice(hwnd: HWND, event: Event) {
    let context = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ContextData };
    if context.is_null() {
        return;
    }
    let (ack, wait) = std::sync::mpsc::sync_channel(1);
    if unsafe { &*context }
        .sender
        .send(Notice {
            preceding: None,
            event,
            suspend_ack: Some(ack),
        })
        .is_ok()
    {
        let _ = wait.recv_timeout(Duration::from_millis(300));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static NATIVE_WINDOW: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn power_receiver_is_hidden_and_excluded_from_taskbar() {
        let _window = NATIVE_WINDOW.lock().await;
        let (sender, _receiver) = crate::sync::notice_channel();
        let source = Source::start(sender, false).await.unwrap();
        let hwnd = source.hwnd as HWND;
        let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        assert_ne!(style & WS_EX_TOOLWINDOW, 0);
        assert_ne!(style & WS_EX_NOACTIVATE, 0);
        assert_eq!(style & WS_EX_APPWINDOW, 0);
        assert!(unsafe { GetParent(hwnd) }.is_null());
    }

    #[tokio::test]
    async fn shutdown_query_and_cancel_are_reversible_and_ignore_logoff_or_app_update() {
        let _window = NATIVE_WINDOW.lock().await;
        let (sender, mut receiver) = crate::sync::notice_channel();
        let source = Source::start(sender, false).await.unwrap();
        source.set_shutdown_relay(true);
        let hwnd = source.hwnd;
        let send = |message, flags| {
            tokio::task::spawn_blocking(move || unsafe {
                SendMessageW(hwnd as HWND, message, 0, flags)
            })
        };
        let query = send(WM_QUERYENDSESSION, 0);
        // Native registration can supply initial display/network notices.
        loop {
            let notice = timeout_notice(&mut receiver).await;
            if notice.event == Event::ShutdownQuery {
                notice.suspend_ack.unwrap().try_send(()).unwrap();
                break;
            }
        }
        assert_eq!(query.await.unwrap(), 1);
        // Disabling the preference during a query must still relay its cancel.
        source.set_shutdown_relay(false);
        let cancelled = send(WM_ENDSESSION, 0);
        loop {
            let notice = timeout_notice(&mut receiver).await;
            if notice.event == Event::ShutdownCancelled {
                notice.suspend_ack.unwrap().try_send(()).unwrap();
                break;
            }
        }
        assert_eq!(cancelled.await.unwrap(), 0);
        source.set_shutdown_relay(true);
        for flags in [ENDSESSION_CLOSEAPP, ENDSESSION_LOGOFF] {
            assert_eq!(send(WM_QUERYENDSESSION, flags as isize).await.unwrap(), 1);
            send(WM_ENDSESSION, flags as isize).await.unwrap();
        }
        source.set_shutdown_relay(false);
        assert_eq!(send(WM_QUERYENDSESSION, 0).await.unwrap(), 1);
        send(WM_ENDSESSION, 0).await.unwrap();
        while let Ok(Some(notice)) =
            tokio::time::timeout(Duration::from_millis(20), receiver.recv()).await
        {
            assert!(!matches!(
                notice.event,
                Event::ShutdownQuery
                    | Event::ShutdownCancelled
                    | Event::ShutdownConfirmed
                    | Event::SessionEnding
            ));
        }
        assert!(!crate::lifecycle::is_ending());
    }

    async fn timeout_notice(receiver: &mut crate::sync::NoticeReceiver) -> Notice {
        tokio::time::timeout(Duration::from_secs(1), receiver.recv())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn native_registration_and_shutdown_release_window_and_class() {
        let _window = NATIVE_WINDOW.lock().await;
        // Actual Win32 APIs, no TV traffic. Reopening proves both registration
        // handles, the hidden HWND and its class have been released.
        for _ in 0..2 {
            let (sender, _receiver) = crate::sync::notice_channel();
            let source = Source::start(sender, false).await.unwrap();
            let hwnd = source.hwnd;
            assert_ne!(unsafe { IsWindow(hwnd as HWND) }, 0);
            drop(source);
            assert_eq!(unsafe { IsWindow(hwnd as HWND) }, 0);
        }
    }
}
