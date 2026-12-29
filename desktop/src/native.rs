use super::panel_ipc::{Client, Control, SettingsProcess};
use super::*;
use gpui::{
    AppContext, AsyncApp, Bounds, GraphicalEnvironment, QuitMode, WindowBounds, WindowHandle,
    WindowOptions, WindowingRequest, px, size,
};
use gpui_component::Root;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventW, GetCurrentThreadId, INFINITE, SetEvent, WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_NULL,
    },
};

// GPUI's Windows input does not emit keystrokes for these non-character keys.
// Observe them only inside this window while the shortcut recorder is focused.
pub(super) fn shortcut_keys(
    window: &gpui::Window,
    enabled: std::rc::Rc<std::cell::Cell<bool>>,
) -> Result<UnboundedReceiver<gpui::Keystroke>> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{
                GetKeyState, VK_CAPITAL, VK_CONTROL, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_PAUSE,
                VK_RWIN, VK_SCROLL, VK_SHIFT,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{WM_KEYDOWN, WM_NCDESTROY, WM_SYSKEYDOWN},
        },
    };
    struct Listener {
        enabled: std::rc::Rc<std::cell::Cell<bool>>,
        tx: UnboundedSender<gpui::Keystroke>,
    }
    unsafe extern "system" fn callback(
        hwnd: HWND,
        message: u32,
        key: WPARAM,
        flags: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        // Registration, delivery and destruction all run on the window thread.
        if message == WM_NCDESTROY {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(callback), id);
                drop(Box::from_raw(data as *mut Listener));
            }
        } else if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) && flags & (1 << 30) == 0 {
            let listener = unsafe { &*(data as *const Listener) };
            let name = match key as u16 {
                VK_SCROLL => Some("scrolllock"),
                VK_CAPITAL => Some("capslock"),
                VK_NUMLOCK => Some("numlock"),
                VK_PAUSE => Some("pause"),
                _ => None,
            };
            if listener.enabled.get()
                && let Some(name) = name
            {
                let pressed = |vk| unsafe { GetKeyState(i32::from(vk)) < 0 };
                let _ = listener.tx.send(gpui::Keystroke {
                    key: name.into(),
                    key_char: None,
                    modifiers: gpui::Modifiers {
                        control: pressed(VK_CONTROL),
                        alt: pressed(VK_MENU),
                        shift: pressed(VK_SHIFT),
                        platform: pressed(VK_LWIN) || pressed(VK_RWIN),
                        ..Default::default()
                    },
                });
            }
        }
        unsafe { DefSubclassProc(hwnd, message, key, flags) }
    }
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("Missing native window handle: {error:?}"))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        anyhow::bail!("Missing Win32 window");
    };
    let hwnd = handle.hwnd.get() as HWND;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let data = Box::into_raw(Box::new(Listener { enabled, tx }));
    if unsafe { SetWindowSubclass(hwnd, Some(callback), data as usize, data as usize) } == 0 {
        unsafe { drop(Box::from_raw(data)) };
        anyhow::bail!("Could not observe native shortcut keys");
    }
    Ok(rx)
}

pub(super) fn remove_legacy_autostart() {
    use winreg::{RegKey, enums::*};
    // The installer cleans up loaded profiles. Handle profiles first loaded after the update.
    if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_SET_VALUE,
    ) {
        let _ = key.delete_value("LTAC");
    }
}

pub(super) enum Message {
    Open,
    Toggle,
    Quit,
    LanguageChanged,
    SettingsClosed(u32),
}

#[derive(Clone)]
pub(super) struct Sender {
    tx: UnboundedSender<Message>,
    main_thread: u32,
}

impl Sender {
    pub(super) fn send(&self, message: Message) -> Result<()> {
        self.tx.send(message)?;
        // Before GPUI starts, the tray runs on the Win32 message queue.
        // A second process can signal us from a different thread.
        unsafe {
            PostThreadMessageW(self.main_thread, WM_NULL, 0, 0);
        }
        Ok(())
    }
}

fn primary(sender: Sender, background: bool) -> Result<bool> {
    let name: Vec<_> = "Local\\com.ltac.desktop.show\0".encode_utf16().collect();
    // Auto-reset event, scoped to this interactive Windows session.
    unsafe {
        let event = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if event.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if !background {
                SetEvent(event);
            }
            CloseHandle(event);
            return Ok(false);
        }
        let raw = event as usize;
        std::thread::spawn(move || {
            let event = raw as *mut std::ffi::c_void;
            while WaitForSingleObject(event, INFINITE) == WAIT_OBJECT_0 {
                if sender.send(Message::Open).is_err() {
                    break;
                }
            }
            CloseHandle(event);
        });
    }
    Ok(true)
}

struct TrayLabels {
    open: MenuItem,
    toggle: MenuItem,
    quit: MenuItem,
}

fn update_language(language: locale::Language, items: &TrayLabels) {
    let tr = language.translator();
    items
        .open
        .set_text(tr("LTAC 열기", "Open LTAC", "LTACを開く"));
    items.toggle.set_text(tr(
        "자동 동기화 켜기 / 끄기",
        "Toggle automatic sync",
        "自動同期の切り替え",
    ));
    items.quit.set_text(tr("종료", "Quit", "終了"));
}

fn tray(sender: Sender, language: locale::Language) -> Result<(tray_icon::TrayIcon, TrayLabels)> {
    let tr = language.translator();
    let menu = Menu::new();
    let open = MenuItem::with_id(
        "open",
        tr("LTAC 열기", "Open LTAC", "LTACを開く"),
        true,
        None,
    );
    let toggle = MenuItem::with_id(
        "toggle",
        tr(
            "자동 동기화 켜기 / 끄기",
            "Toggle automatic sync",
            "自動同期の切り替え",
        ),
        true,
        None,
    );
    let quit = MenuItem::with_id("quit", tr("종료", "Quit", "終了"), true, None);
    menu.append_items(&[&open, &toggle, &quit])?;
    let clicks = sender.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let _ = clicks.send(Message::Open);
        }
    }));
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = sender.send(match event.id.as_ref() {
            "open" => Message::Open,
            "toggle" => Message::Toggle,
            "quit" => Message::Quit,
            _ => return,
        });
    }));
    Ok((
        TrayIconBuilder::new()
            .with_icon(Icon::from_resource(1, None)?)
            .with_tooltip("LTAC")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?,
        TrayLabels { open, toggle, quit },
    ))
}

async fn show(
    client: Client,
    snapshots: tokio::sync::watch::Receiver<Snapshot>,
    cx: &mut AsyncApp,
) -> Result<WindowHandle<Root>> {
    if cx.update(|cx| cx.graphical_environment().is_none()) {
        cx.update(|cx| {
            cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect()))
        })
        .await?;
    }
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(375.), px(500.)), cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        is_resizable: false,
        inactive_frame_interval: None,
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title("LTAC");
        let panel = cx.new(|cx| view::Panel::new(client, snapshots, window, cx));
        cx.new(|cx| Root::new(panel, window, cx))
    })
    .await
}

fn toggle(app: &Backend) {
    let handle = app.clone();
    app.runtime.spawn(async move {
        let state = handle.state();
        if let Ok(s) = read(&state) {
            let _ = do_automatic(&state, &handle, !s.automatic).await;
        }
    });
}

// A login launch should need neither DirectWrite nor a graphics device until
// the first explicit Open. The Win32 queue blocks without a polling timer.
fn next_message(rx: &mut UnboundedReceiver<Message>) -> Result<Message> {
    let mut msg = MSG::default();
    loop {
        if let Ok(action) = rx.try_recv() {
            return Ok(action);
        }
        unsafe {
            match GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) {
                -1 => return Err(std::io::Error::last_os_error().into()),
                0 => return Ok(Message::Quit),
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

pub(super) const UI_FONT: &str = "LTAC UI";

pub(super) fn init(cx: &mut gpui::App) {
    cx.text_system()
        .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/LtacUi.ttf"
        )))])
        .expect("load bundled UI font");
    gpui_component::init(cx);
}
#[cfg(test)]
pub(super) fn release_graphics_on_close(cx: &mut gpui::App) {
    cx.on_window_closed(|cx, _| {
        // Run after GPUI has dropped the window and its swap chain.
        cx.defer(|cx| {
            if cx.windows().is_empty() && cx.graphical_environment().is_some() {
                let task = cx.request_windowing(WindowingRequest::Headless);
                cx.spawn(async move |_| {
                    if let Err(error) = task.await {
                        crate::report(&format!("{error:#}"));
                    }
                })
                .detach();
            }
        });
    })
    .detach();
}

pub(crate) fn run_settings() -> Result<()> {
    let (client, snapshots, mut controls) = Client::connect()?;
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            init(cx);
            cx.spawn(async move |cx| {
                match show(client, snapshots, cx).await {
                    Ok(window) => {
                        while let Some(Control::Activate) = controls.recv().await {
                            let _ = window.update(cx, |_, window, _| window.activate_window());
                        }
                    }
                    Err(error) => crate::report(&format!("{error:#}")),
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    Ok(())
}

pub fn run() -> Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let tx = Sender {
        tx,
        main_thread: unsafe { GetCurrentThreadId() },
    };
    let background = std::env::args().any(|arg| arg == "--background");
    if !primary(tx.clone(), background)? {
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let backend = Backend {
        desktop: Default::default(),
        runtime: runtime.handle().clone(),
        changed: Default::default(),
    };
    let desktop = setup(&backend)?;
    let (_tray, labels) = tray(tx.clone(), locale::language())?;
    let updater = runtime.spawn({
        let tx = tx.clone();
        async move {
            if crate::updater::wait_for_installation().await.is_ok() {
                let _ = tx.send(Message::Quit);
            }
        }
    });
    let mut settings: Option<SettingsProcess> = None;
    if !background {
        tx.send(Message::Open)?;
    }
    let result = (|| -> Result<()> {
        loop {
            match next_message(&mut rx)? {
                Message::Open => {
                    if settings.as_mut().is_some_and(SettingsProcess::activate) {
                        continue;
                    }
                    if let Some(child) = settings.take() {
                        child.close();
                    }
                    match SettingsProcess::open(backend.clone(), tx.clone()) {
                        Ok(child) => settings = Some(child),
                        Err(error) => crate::report(&format!("{error:#}")),
                    }
                }
                Message::SettingsClosed(id) => {
                    if settings.as_ref().is_some_and(|child| child.id() == id)
                        && let Some(child) = settings.take()
                    {
                        child.close();
                    }
                }
                Message::LanguageChanged => update_language(locale::language(), &labels),
                Message::Toggle => toggle(&backend),
                Message::Quit => return Ok(()),
            }
        }
    })();
    updater.abort();
    if let Some(child) = settings {
        child.close();
    }
    desktop.game_background.stop();
    if let Some(monitor) = desktop
        .taskbar
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        monitor.stop();
    }
    runtime.block_on(stop_watcher(&desktop));
    result?;
    desktop
        .journal
        .clone()
        .record("desktop_stopped", json!({}))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_queue_accepts_open_and_quit_without_a_gpui_application() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PM_NOREMOVE, PeekMessageW};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sender = Sender {
            tx,
            main_thread: unsafe { GetCurrentThreadId() },
        };
        unsafe {
            PeekMessageW(&mut MSG::default(), std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        }
        let thread = std::thread::spawn(move || {
            sender.send(Message::Open).unwrap();
            sender.send(Message::Quit).unwrap();
        });
        assert!(matches!(next_message(&mut rx).unwrap(), Message::Open));
        assert!(matches!(next_message(&mut rx).unwrap(), Message::Quit));
        thread.join().unwrap();
    }
}
