use super::panel_ipc::{Client, Command, UpdateStatus};
use super::*;
use gpui::{App, Context, Div, Entity, Task, Window, prelude::*};
use gpui_component::{
    ActiveTheme, Theme, ThemeMode,
    input::{Input, InputState},
};
use std::time::Instant;
#[path = "layout.rs"]
mod layout;
#[path = "motion.rs"]
mod motion;
use layout::{Effects, Menu};

use super::locale::{Language, language, preferences_file};
#[derive(Clone, Copy, PartialEq)]
enum Appearance {
    System,
    Light,
    Dark,
}
impl Appearance {
    fn code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
    fn apply(self, window: &mut Window, cx: &mut App) {
        match self {
            Self::System => Theme::sync_system_appearance(Some(window), cx),
            Self::Light => Theme::change(ThemeMode::Light, Some(window), cx),
            Self::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
        }
    }
}

#[derive(Clone, PartialEq)]
enum Page {
    Home,
    Language,
    Theme,
    ScreenTime,
    Games,
    Choose,
    Connection,
    Edit(Option<String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShortcutPhase {
    Waiting,
    Saving,
    Invalid,
}

#[derive(Clone)]
enum Action {
    Go(Page),
    Select(String),
    Menu(Menu),
    Time(u32),
    Retry,
    Back,
    Search,
    Assign(Shortcut, String),
    Pair(String, bool),
    Save,
    Delete(String),
    Hdmi(String, u8),
    Automatic,
    Keep,
    Sleep(bool),
    Screen(bool, bool),
    GameBackground(game_background::Edit),
    Taskbar(bool),
    Record(Shortcut),
    Language(Language),
    Theme(Appearance),
    Update,
}

#[derive(Clone, Copy, PartialEq)]
enum Shortcut {
    Screen,
    Sleep,
}

fn shortcut_text(stroke: &gpui::Keystroke) -> Option<String> {
    let modifiers = stroke.modifiers;
    let mut text = String::new();
    for (held, prefix) in [
        (modifiers.control, "Ctrl+"),
        (modifiers.alt, "Alt+"),
        (modifiers.shift, "Shift+"),
        (modifiers.platform, "Win+"),
    ] {
        if held {
            text.push_str(prefix);
        }
    }
    let name = match stroke.key.as_str() {
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "scrolllock" => "ScrollLock",
        "capslock" => "CapsLock",
        "numlock" => "NumLock",
        "space" => "Space",
        "enter" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pause" => "Pause",
        key => &key.to_ascii_uppercase(),
    };
    text.push_str(name);
    ui::parse_shortcut(&text).ok().map(|_| text)
}

pub(super) struct Panel {
    client: Option<Client>,
    data: Snapshot,
    page: Page,
    language: Language,
    theme: Appearance,
    fields: Vec<Entity<InputState>>,
    effects: Effects,
    selected: Option<String>,
    pair_label: String,
    adding: bool,
    retry: Option<Action>,
    update_status: UpdateStatus,
    scroll: gpui::ScrollHandle,
    home_wheel: motion::WheelScroll,
    choices_scroll: gpui::ScrollHandle,
    choices_wheel: motion::WheelScroll,
    time_scroll: gpui::ScrollHandle,
    time_wheel: motion::WheelScroll,
    games_scroll: gpui::ScrollHandle,
    games_wheel: motion::WheelScroll,
    running_games: Option<std::result::Result<Vec<game_background::RunningGame>, ()>>,
    games_scan: Option<Task<()>>,
    game_icons: game_icons::Cache,
    game_edits: std::collections::BTreeMap<PathBuf, bool>,
    recording: Option<Shortcut>,
    shortcut_phase: ShortcutPhase,
    recorder: gpui::FocusHandle,
    menu_focus: gpui::FocusHandle,
    native_recording: std::rc::Rc<std::cell::Cell<bool>>,

    notice: Option<String>,
    _subscription: Task<()>,
}

fn segments(
    device: Option<&ui::SavedDevice>,
    window: &mut Window,
    cx: &mut Context<Panel>,
) -> Vec<Entity<InputState>> {
    let ip = device.map(|d| d.ip.as_str()).unwrap_or_default();
    let mac = device.and_then(|d| d.mac.as_deref()).unwrap_or_default();
    (0..10)
        .map(|i| {
            let address = i < 4;
            let value = if address {
                ip.split('.').nth(i)
            } else {
                mac.split(':').nth(i - 4)
            }
            .unwrap_or_default()
            .to_owned();
            let field = cx.new(|cx| {
                let mut input = InputState::new(window, cx)
                    .default_value(value)
                    .placeholder(if address { "0" } else { "00" })
                    .validate(move |v, _| {
                        if address {
                            v.len() <= 3 && v.bytes().all(|b| b.is_ascii_digit())
                        } else {
                            v.len() <= 2 && v.bytes().all(|b| b.is_ascii_hexdigit())
                        }
                    });
                input.set_text_align(gpui::TextAlign::Center, cx);
                input
            });
            cx.subscribe_in(
                &field,
                window,
                move |this, field, event: &gpui_component::input::InputEvent, window, cx| {
                    if matches!(event, gpui_component::input::InputEvent::Change) {
                        let len = field.read(cx).value().len();
                        if len == if address { 3 } else { 2 }
                            && let Some(next) = this.fields.get(i + 1)
                        {
                            next.update(cx, |f, cx| {
                                f.focus(window, cx);
                                f.select_all(window, cx);
                            });
                        }
                        cx.notify();
                    }
                },
            )
            .detach();
            field
        })
        .collect()
}

impl Panel {
    pub(super) fn new(
        client: Client,
        mut snapshots: tokio::sync::watch::Receiver<Snapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let data = snapshots.borrow_and_update().clone();
        Self::from_snapshot(Some((client, snapshots)), data, window, cx)
    }

    fn from_snapshot(
        session: Option<(Client, tokio::sync::watch::Receiver<Snapshot>)>,
        data: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (client, subscription) = if let Some((client, mut snapshots)) = session {
            let task = cx.spawn(async move |this, cx| {
                while snapshots.changed().await.is_ok() {
                    let next = snapshots.borrow_and_update().clone();
                    if this
                        .update(cx, |this, cx| {
                            this.effects.accept(&this.data, &next);
                            if this.data.stage != "ready"
                                && next.stage == "ready"
                                && this.page != Page::Connection
                            {
                                this.page = Page::Home
                            }
                            if this.page == Page::Games && !next.game_background.enabled {
                                this.games_scan = None;
                                this.page = Page::Home;
                            }
                            this.update_status = next.update_status;
                            this.game_edits.retain(|path, adding| {
                                next.game_background.games.contains(path) != *adding
                            });
                            this.data = next;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            (Some(client), task)
        } else {
            (None, Task::ready(()))
        };
        let theme = match fs::read_to_string(preferences_file("native-theme.txt")).as_deref() {
            Ok("light") => Appearance::Light,
            Ok("dark") => Appearance::Dark,
            _ => Appearance::System,
        };
        theme.apply(window, cx);
        let recorder = cx.focus_handle();
        let native_recording = std::rc::Rc::new(std::cell::Cell::new(false));
        if let Ok(mut keys) = native::shortcut_keys(window, native_recording.clone()) {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(stroke) = keys.recv().await {
                    if this
                        .update_in(cx, |panel, window, cx| {
                            if panel.recorder.is_focused(window) {
                                panel.capture_key(&stroke, window, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.on_blur(&recorder, window, |this, _, cx| this.cancel_recording(cx))
            .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme == Appearance::System {
                this.theme.apply(window, cx);
            }
        })
        .detach();
        Self {
            client,
            page: Page::Home,
            language: language(),
            theme,
            recording: None,
            shortcut_phase: ShortcutPhase::Waiting,
            recorder,
            menu_focus: cx.focus_handle(),
            native_recording,
            notice: None,
            fields: Vec::new(),
            effects: Effects::new(&data),
            selected: None,
            pair_label: String::new(),
            adding: false,
            retry: None,
            update_status: data.update_status,
            scroll: Default::default(),
            home_wheel: Default::default(),
            choices_scroll: Default::default(),
            choices_wheel: Default::default(),
            time_scroll: Default::default(),
            time_wheel: Default::default(),
            games_scroll: Default::default(),
            games_wheel: Default::default(),
            running_games: None,
            games_scan: None,
            game_icons: Default::default(),
            game_edits: Default::default(),
            data,
            _subscription: subscription,
        }
    }

    fn capture_key(
        &mut self,
        stroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.recording else {
            return;
        };
        if self.shortcut_phase == ShortcutPhase::Saving {
            return;
        }
        if stroke.key == "escape" && !stroke.modifiers.modified() {
            self.cancel_recording(cx);
        } else if let Some(value) = shortcut_text(stroke) {
            self.shortcut_phase = ShortcutPhase::Saving;
            self.act(Action::Assign(target, value), window, cx);
        } else if !matches!(
            stroke.key.as_str(),
            "control" | "ctrl" | "shift" | "alt" | "win" | "meta"
        ) {
            self.shortcut_phase = ShortcutPhase::Invalid;
        }
        cx.notify();
    }

    fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            self.native_recording.set(false);
            cx.notify();
        }
    }

    fn addresses(&self, cx: &App) -> (String, Option<String>) {
        let values: Vec<_> = self
            .fields
            .iter()
            .map(|v| v.read(cx).value().to_string())
            .collect();
        if values.len() != 10 {
            return (String::new(), None);
        }
        (
            values[..4].join("."),
            values[4..]
                .iter()
                .any(|v| !v.is_empty())
                .then(|| values[4..].join(":").to_ascii_uppercase()),
        )
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        match action {
            Action::Go(page) => {
                if let Page::Edit(id) = &page {
                    let device = self
                        .data
                        .devices
                        .iter()
                        .find(|d| Some(&d.id) == id.as_ref());
                    self.fields = segments(device, window, cx);
                }
                if page == Page::ScreenTime {
                    if !self.data.screen_enabled {
                        return;
                    }
                    self.reveal_saved_time();
                }
                if page == Page::Games {
                    if !self.data.game_background.enabled {
                        return;
                    }
                    self.watch_running_games(cx);
                }
                self.page = page;
                cx.notify();
                return;
            }
            Action::Record(target) => {
                let enabled = match target {
                    Shortcut::Sleep => self.data.shortcut_enabled,
                    Shortcut::Screen => {
                        self.data.screen_enabled && self.data.screen_shortcut_enabled
                    }
                };
                if !enabled {
                    return;
                }
                if self.recording == Some(target) {
                    cx.notify();
                    return;
                }
                self.recording = Some(target);
                self.shortcut_phase = ShortcutPhase::Waiting;
                self.native_recording.set(true);
                window.focus(&self.recorder, cx);
                cx.notify();
                return;
            }
            Action::Back if self.page != Page::Home && self.page != Page::Connection => {
                self.cancel_recording(cx);
                self.games_scan = None;
                self.page = Page::Home;
                cx.notify();
                return;
            }
            Action::Menu(menu) => {
                let cursor = menu.initial_cursor(self);
                self.effects.open_menu(menu, cursor);
                window.focus(&self.menu_focus, cx);
                cx.notify();
                return;
            }
            _ => {}
        }
        self.effects.close_menu();
        if let Err(error) = self.dispatch(action, window, cx) {
            self.notice = Some(error);
        }
        cx.notify();
    }

    fn watch_running_games(&mut self, cx: &mut Context<Self>) {
        self.running_games = None;
        self.games_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        let background = cx.background_executor().clone();
        let mut icons = self.game_icons.clone();
        self.games_scan = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(mut paths) =
                    this.update(cx, |panel, _| panel.data.game_background.games.clone())
                else {
                    break;
                };
                let (next, loaded) = background
                    .spawn(async move {
                        let games = game_background::running_games().map_err(|_| ());
                        if let Ok(games) = &games {
                            paths.extend(games.iter().map(|game| game.path.clone()));
                        }
                        game_icons::update(&mut icons, &paths);
                        (games, icons)
                    })
                    .await;
                icons = loaded;
                if !this
                    .update(cx, |panel, cx| {
                        if panel.page != Page::Games {
                            return false;
                        }
                        if panel.running_games.as_ref() != Some(&next)
                            || panel.game_icons.keys().ne(icons.keys())
                        {
                            panel.running_games = Some(next);
                            panel.game_icons = icons.clone();
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                background.timer(Duration::from_secs(2)).await;
            }
        }));
    }

    fn save_preference(&self, file: &str, value: &str) -> std::result::Result<(), String> {
        self.client.as_ref().ok_or("Preview")?;
        let path = preferences_file(file);
        fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::write(path, value))
            .map_err(|error| error.to_string())
    }

    fn dispatch(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::result::Result<(), String> {
        let tr = self.language.translator();
        let s = &self.data;
        let assignment = match &action {
            Action::Assign(target, _) => Some(*target),
            _ => None,
        };
        let command = match action {
            Action::Select(id) => {
                self.selected = Some(id);
                self.effects.selection = Instant::now();
                return Ok(());
            }
            Action::Menu(_) | Action::Go(_) | Action::Record(_) => {
                unreachable!("handled before dispatch")
            }
            Action::Time(seconds) => Command::Screen(
                s.screen_enabled,
                seconds,
                s.screen_shortcut_enabled,
                s.screen_shortcut.clone(),
            ),
            Action::Retry => {
                let action = self.retry.clone().unwrap_or(Action::Search);
                return self.dispatch(action, window, cx);
            }
            Action::Back => {
                self.effects.result = None;
                if self.page != Page::Home && self.page != Page::Connection {
                    self.page = Page::Home;
                    return Ok(());
                }
                self.page = Page::Home;
                self.effects.cancelled = true;
                Command::Cancel(s.stage != "pairing" && s.stage != "pair_error")
            }
            Action::Theme(mode) => {
                self.save_preference("native-theme.txt", mode.code())?;
                self.theme = mode;
                mode.apply(window, cx);
                return Ok(());
            }
            Action::Language(lang) => {
                self.save_preference("ui-language.txt", lang.code())?;
                self.language = lang;
                Command::LanguageChanged
            }
            Action::Update => {
                if self.update_status.busy() {
                    return Ok(());
                }
                Command::Update
            }
            Action::Search => {
                if s.stage == "ready" {
                    self.adding = true;
                }
                self.page = Page::Home;
                self.selected = None;
                self.effects.search = Instant::now();
                Command::Search
            }
            Action::Pair(id, reset) => {
                self.pair_label = s
                    .choices
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| s.name.clone());
                self.retry = Some(Action::Pair(id.clone(), true));
                self.effects.begin();
                Command::Pair(id, reset)
            }
            Action::Save => {
                let (ip, mac) = self.addresses(cx);
                if mac
                    .as_ref()
                    .is_some_and(|value| value.parse::<ltac::wol::MacAddress>().is_err())
                {
                    return Err(tr(
                        "MAC 주소를 확인하세요.",
                        "Check the MAC address.",
                        "MACアドレスを確認してください。",
                    )
                    .into());
                }
                if ip.parse::<std::net::Ipv4Addr>().is_err() {
                    return Err(tr(
                        "IPv4 주소를 확인하세요.",
                        "Enter a valid IPv4 address.",
                        "IPv4アドレスを確認してください。",
                    )
                    .into());
                }
                if let Page::Edit(Some(id)) = &self.page {
                    if s.devices.iter().any(|d| d.id != *id && d.ip == ip) {
                        return Err(tr(
                            "이미 등록된 IP 주소입니다.",
                            "This IP address is already registered.",
                            "登録済みのIPアドレスです。",
                        )
                        .into());
                    }
                    Command::Edit(id.clone(), ip, mac)
                } else {
                    self.pair_label = ip.clone();
                    self.retry = Some(Action::Save);
                    self.effects.begin();
                    self.page = Page::Home;
                    Command::Add(ip, mac)
                }
            }
            Action::Delete(id) => Command::Delete(id),
            Action::Hdmi(id, port) => Command::Hdmi(id, port),
            Action::Automatic => Command::Automatic(!s.automatic),
            Action::Keep => Command::Keep(!s.keep_tv_on),
            Action::Sleep(enabled) => Command::Sleep(enabled, s.shortcut.clone()),
            Action::Screen(enabled, shortcut) => Command::Screen(
                enabled,
                s.screen_timeout_seconds,
                shortcut,
                s.screen_shortcut.clone(),
            ),
            Action::GameBackground(edit) => Command::GameBackground(edit),
            Action::Taskbar(on) => Command::Taskbar(on),
            Action::Assign(target, key) => match target {
                Shortcut::Sleep => Command::Sleep(true, Some(key)),
                Shortcut::Screen => {
                    Command::Screen(s.screen_enabled, s.screen_timeout_seconds, true, Some(key))
                }
            },
        };
        let updating = matches!(command, Command::Update);
        let edited = matches!(command, Command::Edit(..));
        let game_edit = match &command {
            Command::GameBackground(game_background::Edit::Add(game)) => {
                Some((game.path.clone(), true))
            }
            Command::GameBackground(game_background::Edit::Remove(path)) => {
                Some((path.clone(), false))
            }
            _ => None,
        };
        if game_edit
            .as_ref()
            .is_some_and(|(path, _)| self.game_edits.contains_key(path))
        {
            return Ok(());
        }
        let reply = self.client.as_mut().ok_or("Preview")?.send(command)?;
        if let Some((path, adding)) = &game_edit {
            self.game_edits.insert(path.clone(), *adding);
        }
        if updating {
            self.update_status = UpdateStatus::Checking;
        }
        let page = self.page.clone();
        cx.spawn(async move |this, cx| {
            let result = reply
                .await
                .map_err(|e| e.to_string())
                .and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                if assignment.is_some()
                    && this.recording == assignment
                    && this.shortcut_phase == ShortcutPhase::Saving
                {
                    if result.is_ok() {
                        this.recording = None;
                        this.native_recording.set(false);
                    } else {
                        this.shortcut_phase = ShortcutPhase::Invalid;
                    }
                }
                if updating && result.is_err() {
                    this.update_status = UpdateStatus::Retry;
                }
                if let Some((path, _)) = &game_edit
                    && result.is_err()
                {
                    this.game_edits.remove(path);
                }
                match result {
                    Err(error) => this.notice = Some(error),
                    Ok(_) if edited && this.page == page => this.page = Page::Home,
                    Ok(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }
}

#[test]
fn keyboard_input_matches_windows_shortcut_format() {
    let stroke = gpui::Keystroke::parse("ctrl-alt-s").unwrap();
    assert_eq!(shortcut_text(&stroke).as_deref(), Some("Ctrl+Alt+S"));
    let stroke = gpui::Keystroke::parse("shift-left").unwrap();
    assert_eq!(shortcut_text(&stroke).as_deref(), Some("Shift+ArrowLeft"));
}

/// Exercise the actual GPUI trees on a Windows desktop without starting the TV controller.
#[cfg(test)]
#[test]
#[ignore = "requires an interactive Windows desktop"]
fn render_native_pages() {
    use gpui::{Bounds, WindowBounds, WindowOptions, px, size};
    fn memory(phase: &str) {
        use windows_sys::Win32::System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::GetCurrentProcess,
        };
        let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        info.cb = size;
        if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut info).cast(), size) }
            != 0
        {
            println!(
                "{phase}: working set {:.1} MiB, private commit {:.1} MiB",
                info.WorkingSetSize as f64 / 1048576.,
                info.PrivateUsage as f64 / 1048576.,
            );
        }
    }
    fn wheel(
        window: &mut Window,
        cx: &mut App,
        position: gpui::Point<gpui::Pixels>,
        delta: gpui::ScrollDelta,
    ) {
        window.dispatch_event(
            gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                position,
                delta,
                ..Default::default()
            }),
            cx,
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let (mut snapshot, _) = initial_view(&dir.path().join("config.json"), false, false).unwrap();
    snapshot.devices.push(ui::SavedDevice {
        id: "test".into(),
        name: "LG webOS TV".into(),
        ip: "192.0.2.1".into(),
        mac: None,
        pc_hdmi: Some(3),
    });
    snapshot.configured = true;
    snapshot.devices[0].name = "OLED42C4ENA".into();
    snapshot.name = "OLED42C4ENA".into();
    snapshot.choices.push(Choice {
        id: "test".into(),
        name: snapshot.name.clone(),
        model: String::new(),
    });
    if std::env::var_os("LTAC_TEST_FRAMES").is_none() {
        snapshot.choices.extend((1..=18).map(|i| Choice {
            id: format!("fixture-{i}"),
            name: format!("LG display {i}"),
            model: String::new(),
        }));
    }
    snapshot.power = "on".into();
    let start = std::time::Instant::now();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            native::init(cx);
            native::release_graphics_on_close(cx);
            assert!(
                cx.text_system()
                    .all_font_names()
                    .iter()
                    .any(|name| name == native::UI_FONT),
                "bundled UI font must be available to DirectWrite"
            );
            let bounds = Bounds::centered(None, size(px(375.), px(500.)), cx);
            cx.spawn(async move |cx| {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let window = cx
                    .open_window(
                        WindowOptions {
                            titlebar: None,
                            is_resizable: false,
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |window, cx| {
                            window.set_window_title("LTAC GPUI fixture");
                            {
                                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                                use windows_sys::Win32::UI::{
                                    Input::KeyboardAndMouse::VK_SCROLL,
                                    WindowsAndMessaging::{SendMessageW, WM_KEYDOWN},
                                };
                                let enabled = std::rc::Rc::new(std::cell::Cell::new(false));
                                let mut keys =
                                    native::shortcut_keys(window, enabled.clone()).unwrap();
                                let handle = HasWindowHandle::window_handle(window).unwrap();
                                let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                                    panic!("expected test HWND");
                                };
                                let post = |repeat| unsafe {
                                    SendMessageW(
                                        handle.hwnd.get() as _,
                                        WM_KEYDOWN,
                                        VK_SCROLL as _,
                                        repeat,
                                    )
                                };
                                post(0);
                                assert!(keys.try_recv().is_err());
                                enabled.set(true);
                                post(1 << 30);
                                assert!(keys.try_recv().is_err());
                                post(0);
                                assert_eq!(keys.try_recv().unwrap().key, "scrolllock");
                                enabled.set(false);
                            }
                            let panel =
                                cx.new(|cx| Panel::from_snapshot(None, snapshot, window, cx));
                            tx.send(panel.clone()).unwrap();
                            cx.new(|cx| gpui_component::Root::new(panel, window, cx))
                        },
                    )
                    .await
                    .unwrap();
                let panel = rx.await.unwrap();
                let input_window = gpui::AnyWindowHandle::from(window);
                println!("GPUI window opened in {:?}", start.elapsed());
                let capture_frames = std::env::var_os("LTAC_TEST_FRAMES").is_some();
                let delay = if capture_frames { 1150 } else { 450 };
                for (i, page) in [
                    Page::Home,
                    Page::Home,
                    Page::Connection,
                    Page::Home,
                    Page::Language,
                    Page::Edit(None),
                    Page::Theme,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                    Page::Home,
                ]
                .into_iter()
                .chain(std::iter::repeat_n(Page::Home, 5).take(if capture_frames { 5 } else { 0 }))
                .enumerate()
                {
                    window
                        .update(cx, |_, window, cx| {
                            println!("Viewport {:?}", window.viewport_size());
                            panel.update(cx, |panel, cx| {
                                if i == 0 {
                                    Appearance::Dark.apply(window, cx);
                                }
                                if i == 12 {
                                    Appearance::Light.apply(window, cx);
                                }
                                panel.language = Language::Korean;
                                if matches!(page, Page::Edit(_)) {
                                    panel.fields = segments(None, window, cx);
                                }
                                panel.data.stage = match i {
                                    0 => "searching",
                                    1 => "choose",
                                    2 => "pairing",
                                    _ => "ready",
                                }
                                .into();
                                if i == 10 {
                                    panel.effects.close_menu();
                                    let previous = panel.data.clone();
                                    panel.data.shortcut_enabled = true;
                                    panel.effects.accept(&previous, &panel.data);
                                }
                                if i == 11 {
                                    panel.recording = Some(Shortcut::Sleep);
                                    panel.native_recording.set(true);
                                    panel.shortcut_phase = ShortcutPhase::Waiting;
                                    window.focus(&panel.recorder, cx);
                                    panel.scroll.set_offset(gpui::point(px(0.), px(-210.)));
                                }
                                if i == 12 {
                                    panel.recording = None;
                                    let previous = panel.data.clone();
                                    panel.data.shortcut_enabled = false;
                                    panel.effects.accept(&previous, &panel.data);
                                    panel.scroll.set_offset(gpui::point(px(0.), px(0.)));
                                }
                                if i == 13 {
                                    let previous = panel.data.clone();
                                    panel.data.screen_enabled = true;
                                    panel.data.screen_timeout_seconds = 1800;
                                    panel.effects.accept(&previous, &panel.data);
                                    panel.scroll.set_offset(gpui::point(px(0.), px(-220.)));
                                }
                                if i == 15 {
                                    panel.scroll.scroll_to_bottom();
                                }
                                if i >= 16 {
                                    panel.update_status = [
                                        UpdateStatus::Checking,
                                        UpdateStatus::Installing,
                                        UpdateStatus::Latest,
                                        UpdateStatus::Retry,
                                        UpdateStatus::Installed,
                                    ][i - 16];
                                }
                                panel.selected = (i == 1).then(|| "test".into());
                                panel.page = page;
                                cx.notify();
                            });
                        })
                        .unwrap();
                    if i == 9 {
                        input_window
                            .update(cx, |_, window, cx| {
                                window.dispatch_keystroke(
                                    gpui::Keystroke::parse("escape").unwrap(),
                                    cx,
                                );
                            })
                            .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(200))
                            .await;
                        assert!(panel.read_with(cx, |panel, _| panel.effects.menu.is_none()));
                    }
                    if matches!(i, 8 | 9 | 14) {
                        input_window
                            .update(cx, |_, window, cx| {
                                let position = match i {
                                    8 => gpui::point(px(348.), px(111.)),
                                    9 => gpui::point(px(96.), px(124.)),
                                    _ => gpui::point(px(337.), px(301.)),
                                };
                                let button = gpui::MouseButton::Left;
                                let modifiers = gpui::Modifiers::default();
                                window.dispatch_event(
                                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                                        position,
                                        modifiers,
                                        pressed_button: None,
                                    }),
                                    cx,
                                );
                                window.dispatch_event(
                                    gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                                        position,
                                        button,
                                        modifiers,
                                        click_count: 1,
                                        first_mouse: false,
                                    }),
                                    cx,
                                );
                                window.dispatch_event(
                                    gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                                        position,
                                        button,
                                        modifiers,
                                        click_count: 1,
                                    }),
                                    cx,
                                );
                            })
                            .unwrap();
                        assert!(panel.read_with(cx, |panel, _| {
                            if i == 14 {
                                panel.page == Page::ScreenTime && panel.effects.menu.is_none()
                            } else {
                                panel.effects.menu.is_some()
                            }
                        }));
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    if i == 1 && std::env::var_os("LTAC_TEST_FRAMES").is_none() {
                        input_window
                            .update(cx, |_, window, cx| {
                                wheel(
                                    window,
                                    cx,
                                    gpui::point(px(150.), px(190.)),
                                    gpui::ScrollDelta::Lines(gpui::point(0., -3.)),
                                );
                            })
                            .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(240))
                            .await;
                        assert!(
                            panel
                                .read_with(cx, |panel, _| panel.choices_scroll.offset().y < px(0.))
                        );
                    }
                    if i == 7 && std::env::var_os("LTAC_TEST_FRAMES").is_none() {
                        let initial = panel.read_with(cx, |panel, _| panel.scroll.offset().y);
                        input_window
                            .update(cx, |_, window, cx| {
                                wheel(
                                    window,
                                    cx,
                                    gpui::point(px(150.), px(190.)),
                                    gpui::ScrollDelta::Lines(gpui::point(0., -3.)),
                                );
                            })
                            .unwrap();
                        if motion::enabled() {
                            assert_eq!(
                                panel.read_with(cx, |panel, _| panel.scroll.offset().y),
                                initial
                            );
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(240))
                            .await;
                        let scrolled = panel.read_with(cx, |panel, _| panel.scroll.offset().y);
                        assert!(scrolled < initial, "mouse wheel must scroll home");
                        input_window
                            .update(cx, |_, window, cx| {
                                wheel(
                                    window,
                                    cx,
                                    gpui::point(px(150.), px(190.)),
                                    gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-6.))),
                                );
                            })
                            .unwrap();
                        assert_eq!(
                            panel.read_with(cx, |panel, _| panel.scroll.offset().y),
                            scrolled - px(6.)
                        );
                        panel.update(cx, |panel, cx| {
                            panel.scroll.set_offset(gpui::point(px(0.), initial));
                            cx.notify();
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(80))
                            .await;
                    }
                    if i == 8 {
                        assert!(panel.read_with(cx, |panel, _| matches!(
                            panel.effects.menu.as_ref().and_then(|menu| menu.focused_action(panel)),
                            Some(Action::Go(Page::Edit(Some(ref id)))) if id == "test"
                        )));
                        input_window
                            .update(cx, |_, window, cx| {
                                window
                                    .dispatch_keystroke(gpui::Keystroke::parse("end").unwrap(), cx);
                            })
                            .unwrap();
                        assert!(panel.read_with(cx, |panel, _| matches!(
                            panel.effects.menu.as_ref().and_then(|menu| menu.focused_action(panel)),
                            Some(Action::Delete(ref id)) if id == "test"
                        )));
                    }
                    if i == 9 {
                        assert!(panel.read_with(cx, |panel, _| matches!(
                            panel.effects.menu.as_ref().and_then(|menu| menu.focused_action(panel)),
                            Some(Action::Hdmi(ref id, 3)) if id == "test"
                        )));
                        input_window
                            .update(cx, |_, window, cx| {
                                for key in ["down", "down"] {
                                    window.dispatch_keystroke(
                                        gpui::Keystroke::parse(key).unwrap(),
                                        cx,
                                    );
                                }
                            })
                            .unwrap();
                        assert!(panel.read_with(cx, |panel, _| matches!(
                            panel.effects.menu.as_ref().and_then(|menu| menu.focused_action(panel)),
                            Some(Action::Hdmi(ref id, 1)) if id == "test"
                        )));
                        input_window
                            .update(cx, |_, window, cx| {
                                window.dispatch_keystroke(
                                    gpui::Keystroke::parse("enter").unwrap(),
                                    cx,
                                );
                            })
                            .unwrap();
                        assert!(
                            panel.read_with(cx, |panel, _| panel.notice.as_deref()
                                == Some("Preview"))
                        );
                    }
                    if i == 11 {
                        input_window
                            .update(cx, |_, window, cx| {
                                let position = gpui::point(px(125.), px(190.));
                                window.dispatch_event(
                                    gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                                        position,
                                        button: gpui::MouseButton::Left,
                                        modifiers: Default::default(),
                                        click_count: 1,
                                        first_mouse: false,
                                    }),
                                    cx,
                                );
                            })
                            .unwrap();
                        assert!(panel.read_with(cx, |panel, _| {
                            panel.recording.is_none() && !panel.native_recording.get()
                        }));
                    }
                    if i == 14 {
                        let offset = panel.read_with(cx, |panel, _| panel.time_scroll.offset().y);
                        assert!(offset < px(0.), "saved duration must be revealed");
                        input_window
                            .update(cx, |_, window, cx| {
                                wheel(
                                    window,
                                    cx,
                                    gpui::point(px(150.), px(280.)),
                                    gpui::ScrollDelta::Lines(gpui::point(0., 3.)),
                                );
                            })
                            .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(240))
                            .await;
                        assert!(
                            panel.read_with(cx, |panel, _| panel.time_scroll.offset().y > offset)
                        );
                    }
                }
                let explorer =
                    PathBuf::from(std::env::var_os("WINDIR").unwrap()).join("explorer.exe");
                if capture_frames {
                    if std::env::var_os("LTAC_TEST_GAME_DARK").is_some() {
                        window
                            .update(cx, |_, window, cx| Appearance::Dark.apply(window, cx))
                            .unwrap();
                    }
                    input_window
                        .update(cx, |_, window, cx| {
                            window.dispatch_event(
                                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                                    position: gpui::point(px(180.), px(250.)),
                                    pressed_button: None,
                                    modifiers: Default::default(),
                                }),
                                cx,
                            );
                        })
                        .unwrap();
                    println!("Game settings home ready");
                    cx.background_executor()
                        .timer(Duration::from_millis(900))
                        .await;
                }
                panel.update(cx, |panel, cx| {
                    let mut next = panel.data.clone();
                    next.game_background.games.push(explorer.clone());
                    next.game_background
                        .titles
                        .insert(explorer.clone(), "파일 탐색기".into());
                    next.game_background.enabled = true;
                    panel.effects.accept(&panel.data, &next);
                    panel.data = next;
                    cx.notify();
                });
                if capture_frames {
                    println!("Game management opening");
                }
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                assert_eq!(
                    panel.read_with(cx, |panel, _| panel
                        .effects
                        .reveal(layout::GAME_SWITCH, true)),
                    1.
                );
                if capture_frames {
                    println!("Registered game settings ready");
                    cx.background_executor()
                        .timer(Duration::from_millis(900))
                        .await;
                }
                window
                    .update(cx, |_, window, cx| {
                        panel.update(cx, |panel, cx| {
                            panel.act(Action::Go(Page::Games), window, cx)
                        });
                    })
                    .unwrap();
                for _ in 0..40 {
                    if panel.read_with(cx, |panel, _| {
                        panel.page == Page::Games
                            && matches!(panel.running_games, Some(Ok(_)))
                            && matches!(panel.game_icons.get(&explorer), Some(Some(_)))
                    }) {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
                assert!(panel.read_with(cx, |panel, _| matches!(
                    panel.game_icons.get(&explorer),
                    Some(Some(_))
                )));
                if capture_frames {
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    println!("Game management ready");
                    cx.background_executor()
                        .timer(Duration::from_millis(1200))
                        .await;
                }
                window
                    .update(cx, |_, window, cx| {
                        panel.update(cx, |panel, cx| panel.act(Action::Back, window, cx));
                    })
                    .unwrap();
                assert!(panel.read_with(cx, |panel, _| panel.games_scan.is_none()));
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                window
                    .update(cx, |_, window, cx| {
                        panel.update(cx, |panel, cx| {
                            let mut next = panel.data.clone();
                            next.game_background.enabled = false;
                            panel.effects.accept(&panel.data, &next);
                            panel.data = next;
                            panel.act(Action::Go(Page::Games), window, cx);
                            assert!(panel.page == Page::Home);
                            cx.notify();
                        });
                    })
                    .unwrap();
                if capture_frames {
                    println!("Game management closing");
                }
                cx.background_executor()
                    .timer(Duration::from_millis(280))
                    .await;
                assert_eq!(
                    panel.read_with(cx, |panel, _| panel
                        .effects
                        .reveal(layout::GAME_SWITCH, false)),
                    0.
                );
                if capture_frames {
                    println!("Game management closed");
                    cx.background_executor()
                        .timer(Duration::from_millis(600))
                        .await;
                }
                panel.update(cx, |panel, cx| {
                    let mut next = panel.data.clone();
                    next.shortcut_enabled = true;
                    next.screen_shortcut_enabled = true;
                    panel.effects.accept(&panel.data, &next);
                    panel.data = next;
                    panel.scroll.set_offset(gpui::point(px(0.), px(-220.)));
                    cx.notify();
                });
                if capture_frames {
                    println!("Shortcut settings opening");
                }
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                assert!(panel.read_with(cx, |panel, _| {
                    panel.effects.reveal(layout::SLEEP_SWITCH, true) == 1.
                        && panel.effects.reveal(layout::SCREEN_SHORTCUT_SWITCH, true) == 1.
                }));
                if capture_frames {
                    println!("Shortcut settings open");
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                }
                panel.update(cx, |panel, cx| {
                    let mut next = panel.data.clone();
                    next.shortcut_enabled = false;
                    next.screen_enabled = false;
                    panel.effects.accept(&panel.data, &next);
                    panel.data = next;
                    cx.notify();
                });
                if capture_frames {
                    println!("Shared settings closing");
                }
                cx.background_executor()
                    .timer(Duration::from_millis(280))
                    .await;
                assert!(panel.read_with(cx, |panel, _| {
                    panel.effects.reveal(layout::SLEEP_SWITCH, false) == 0.
                        && panel.effects.reveal(layout::SCREEN_SWITCH, false) == 0.
                }));
                if capture_frames {
                    println!("Shared settings closed");
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                }
                memory("GPUI fixture with window");
                input_window
                    .update(cx, |_, window, _| window.remove_window())
                    .unwrap();
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                assert!(cx.update(|cx| cx.graphical_environment().is_none()));
                memory("GPUI fixture after graphics release");
                cx.update(|cx| {
                    cx.request_windowing(gpui::WindowingRequest::Windowed(
                        gpui::GraphicalEnvironment::detect(),
                    ))
                })
                .await
                .unwrap();
                let reopened = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        |_, cx| cx.new(|_| ReopenedWindow),
                    )
                    .await
                    .unwrap();
                assert!(cx.update(|cx| cx.graphical_environment().is_some()));
                reopened
                    .update(cx, |_, window, _| window.remove_window())
                    .unwrap();
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

#[cfg(test)]
struct ReopenedWindow;

#[cfg(test)]
impl gpui::Render for ReopenedWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div()
    }
}
