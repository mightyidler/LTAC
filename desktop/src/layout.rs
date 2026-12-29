use super::*;
use gpui::{
    ClickEvent, Focusable, FontWeight, Hsla, KeyDownEvent, MouseButton, Stateful, div, px, rgb, svg,
};
use motion::{ease, ms, soft, symmetric, unit};

const WIDTH: f32 = 375.;
pub(super) const SLEEP_SWITCH: usize = 2;
pub(super) const SCREEN_SWITCH: usize = 3;
pub(super) const SCREEN_SHORTCUT_SWITCH: usize = 4;
pub(super) const GAME_SWITCH: usize = 5;
const TASKBAR_SWITCH: usize = 6;
const SWITCH_COUNT: usize = 7;
const SHORTCUT_ROW_HEIGHT: f32 = 52.;
#[derive(Clone)]
pub(super) enum Menu {
    More(String),
    Hdmi(String),
}

struct MenuItem {
    action: Action,
    title: String,
    icon: Option<&'static str>,
    selected: bool,
    destructive: bool,
}

impl Menu {
    pub(super) fn initial_cursor(&self, panel: &Panel) -> usize {
        self.items(panel)
            .iter()
            .position(|item| item.selected)
            .unwrap_or(0)
    }
    fn items(&self, panel: &Panel) -> Vec<MenuItem> {
        match self {
            Self::More(id) => vec![
                MenuItem {
                    action: Action::Go(Page::Edit(Some(id.clone()))),
                    title: panel.t("정보 수정").into(),
                    icon: Some("edit"),
                    selected: false,
                    destructive: false,
                },
                MenuItem {
                    action: Action::Delete(id.clone()),
                    title: panel.t("삭제").into(),
                    icon: Some("delete"),
                    selected: false,
                    destructive: true,
                },
            ],
            Self::Hdmi(id) => {
                let port = panel
                    .data
                    .devices
                    .iter()
                    .find(|device| device.id == *id)
                    .and_then(|device| device.pc_hdmi);
                (1..=4)
                    .map(|number| MenuItem {
                        action: Action::Hdmi(id.clone(), number),
                        title: format!("HDMI {number}"),
                        icon: Some("hdmi"),
                        selected: port == Some(number),
                        destructive: false,
                    })
                    .collect()
            }
        }
    }
}

pub(super) struct MenuMotion {
    kind: Menu,
    anchor: gpui::Bounds<gpui::Pixels>,
    opened: Instant,
    closing: Option<(Instant, MenuPose)>,
    cursor: usize,
    keyboard: bool,
}

#[derive(Clone, Copy)]
struct MenuPose {
    shape: f32,
    opacity: f32,
    scale: f32,
}

fn time_presets(current: u32) -> Vec<u32> {
    let mut values = vec![10, 30, 60, 90, 120, 180, 300, 600, 900, 1200, 1800];
    if let Err(index) = values.binary_search(&current) {
        values.insert(index, current);
    }
    values
}

impl MenuMotion {
    #[cfg(test)]
    pub(super) fn focused_action(&self, panel: &Panel) -> Option<Action> {
        self.kind
            .items(panel)
            .into_iter()
            .nth(self.cursor)
            .map(|item| item.action)
    }

    fn open_ms(&self) -> f32 {
        250.
    }

    fn pose(&self, effects: &Effects) -> MenuPose {
        let dropdown = matches!(self.kind, Menu::Hdmi(_));
        let close_ms = 150_f32;
        match self.closing {
            Some((start, from)) => {
                let elapsed = effects.time(start);
                let close = soft(elapsed / close_ms);
                let fade = if dropdown {
                    symmetric(elapsed / close_ms)
                } else {
                    soft(elapsed / close_ms.min(200.))
                };
                MenuPose {
                    shape: from.shape * (1. - close),
                    opacity: from.opacity * (1. - fade),
                    scale: from.scale + (0.99 - from.scale) * close,
                }
            }
            None => {
                let age = effects.time(self.opened);
                let progress = age / self.open_ms();
                MenuPose {
                    shape: ease(progress, 0.34, 1.25, 0.64, 1.),
                    opacity: soft(if dropdown { progress } else { age / 200. }),
                    scale: 0.97 + 0.03 * soft(progress),
                }
            }
        }
    }

    fn progress(&self, effects: &Effects) -> f32 {
        self.pose(effects).opacity
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ShortcutCopy {
    text: String,
    phase: Option<ShortcutPhase>,
}

struct ShortcutTransition {
    from: ShortcutCopy,
    to: ShortcutCopy,
    started: Instant,
}

const STATUS_DELAY: f32 = 80.;
const STATUS_EXIT: f32 = 150.;
const STATUS_SURFACE: f32 = 350.;

impl ShortcutTransition {
    fn sync(previous: Option<Self>, next: ShortcutCopy, now: Instant, motion: bool) -> Self {
        match previous {
            Some(previous) if previous.to == next => previous,
            Some(mut previous) if motion => {
                let age = now.duration_since(previous.started).as_secs_f32() * 1000.;
                if previous.from != previous.to && age < STATUS_DELAY {
                    // Coalesce changes until the first copy starts to leave.
                    previous.to = next;
                } else if previous.from == previous.to
                    || age >= STATUS_DELAY + STATUS_EXIT + STATUS_SURFACE
                {
                    return Self {
                        from: previous.to,
                        to: next,
                        started: now,
                    };
                }
                previous
            }
            _ => Self {
                from: next.clone(),
                to: next,
                started: now - Duration::from_secs(1),
            },
        }
    }

    fn animating(&self) -> bool {
        self.from != self.to && ms(self.started) < STATUS_DELAY + STATUS_EXIT + STATUS_SURFACE
    }
}

#[test]
fn status_copy_coalesces_and_finishes_before_replacing_visible_text() {
    let time = Instant::now();
    let at = |ms| time + Duration::from_millis(ms);
    let copy = |text: &str| ShortcutCopy {
        text: text.into(),
        phase: None,
    };
    let sync = |previous, text, ms| ShortcutTransition::sync(previous, copy(text), at(ms), true);
    let idle = sync(None, "check", 0);
    let checking = sync(Some(idle), "checking", 10);
    let installing = sync(Some(checking), "installing", 65);
    assert_eq!(installing.from.text, "check");
    assert_eq!(installing.to.text, "installing");
    assert_eq!(installing.started, at(10));
    let in_flight = sync(Some(installing), "retry", 170);
    assert_eq!(in_flight.to.text, "installing");
    let retry = sync(Some(in_flight), "retry", 600);
    assert_eq!(retry.from.text, "installing");
    assert_eq!(retry.to.text, "retry");
    assert_eq!(retry.started, at(600));
}

pub(super) struct Effects {
    pub menu: Option<MenuMotion>,
    anchor: gpui::Bounds<gpui::Pixels>,
    pub selection: Instant,
    pub search: Instant,
    pub result: Option<Instant>,
    pub cancelled: bool,
    pairing: Instant,
    ribbon: motion::RibbonFrame,
    switches: [Instant; SWITCH_COUNT],
    switch_press: [(bool, f32, Instant); SWITCH_COUNT],
    reveal_from: [f32; SWITCH_COUNT],
    shortcut_copy: [Option<ShortcutTransition>; 3],
    current: Option<Page>,
    outgoing: Option<Page>,
    started: Instant,
    motion: bool,
    toast: Option<(String, Instant)>,
    appeared: Instant,
    header_scroll: (bool, f32, Instant),
    home_reveal: Option<Instant>,
}
fn flags(s: &Snapshot) -> [bool; SWITCH_COUNT] {
    [
        s.automatic,
        s.keep_tv_on,
        s.shortcut_enabled,
        s.screen_enabled,
        s.screen_shortcut_enabled,
        s.game_background.enabled,
        s.taskbar_enabled,
    ]
}

fn reveal_progress(from: f32, enabled: bool, age: f32) -> f32 {
    let target = f32::from(enabled);
    let duration = if enabled { 300. } else { 240. };
    let duration = duration * (0.5 + 0.5 * (target - from).abs());
    let progress = if enabled {
        soft(age / duration)
    } else {
        ease(age / duration, 0.3, 0., 0.32, 1.)
    };
    from + (target - from) * progress
}

#[test]
fn disclosure_reverses_from_its_current_position() {
    let open = reveal_progress(0., true, 100.);
    assert!(open > 0. && open < 1.);
    assert_eq!(reveal_progress(open, false, 0.), open);
    let closing = reveal_progress(open, false, 60.);
    assert!(closing > 0. && closing < open);
    assert_eq!(reveal_progress(closing, true, 0.), closing);
    assert_eq!(reveal_progress(closing, true, 300.), 1.);
    assert_eq!(reveal_progress(open, false, 240.), 0.);
}

impl Effects {
    fn switch_pressed(&self, index: usize) -> f32 {
        let (pressed, from, started) = self.switch_press[index];
        from + (f32::from(pressed) - from) * soft(self.time(started) / 150.)
    }

    fn set_switch_press(&mut self, index: usize, pressed: bool) {
        if self.switch_press[index].0 != pressed {
            self.switch_press[index] = (pressed, self.switch_pressed(index), Instant::now());
        }
    }

    fn header_progress(&self) -> f32 {
        let (scrolled, from, started) = self.header_scroll;
        from + (f32::from(scrolled) - from) * symmetric(self.time(started) / 180.)
    }

    pub fn new(s: &Snapshot) -> Self {
        let now = Instant::now();
        let past = now - Duration::from_secs(10);
        Self {
            menu: None,
            anchor: Default::default(),
            selection: past,
            search: now,
            result: (s.stage == "pair_error").then_some(past),
            cancelled: false,
            pairing: now,
            ribbon: Default::default(),
            switches: [past; SWITCH_COUNT],
            switch_press: [(false, 0., past); SWITCH_COUNT],
            reveal_from: flags(s).map(f32::from),
            shortcut_copy: [None, None, None],
            current: None,
            outgoing: None,
            started: past,
            motion: motion::enabled(),
            toast: None,
            appeared: past,
            header_scroll: (false, 0., past),
            home_reveal: None,
        }
    }
    pub fn accept(&mut self, old: &Snapshot, new: &Snapshot) {
        let now = Instant::now();
        for (i, (a, b)) in flags(old).into_iter().zip(flags(new)).enumerate() {
            if a != b {
                self.reveal_from[i] = self.reveal(i, a);
                self.switches[i] = now;
            }
        }
        if old.stage == "searching" && new.stage != "searching" {
            self.appeared = now;
        }
        if old.stage == "pairing"
            && matches!(new.stage.as_str(), "ready" | "pair_error")
            && !self.cancelled
        {
            self.result = Some(if self.motion {
                now
            } else {
                now - Duration::from_millis(4580)
            });
        }
        if new.stage == "pairing" && old.stage != "pairing" {
            self.begin();
        }
    }

    pub(super) fn reveal(&self, index: usize, enabled: bool) -> f32 {
        reveal_progress(
            self.reveal_from[index],
            enabled,
            self.time(self.switches[index]),
        )
    }
    pub fn open_menu(&mut self, kind: Menu, cursor: usize) {
        self.menu = Some(MenuMotion {
            kind,
            anchor: self.anchor,
            opened: Instant::now(),
            closing: None,
            cursor,
            keyboard: false,
        });
    }

    pub fn close_menu(&mut self) {
        if let Some(menu) = self.menu.as_ref()
            && menu.closing.is_none()
        {
            let pose = menu.pose(self);
            self.menu.as_mut().unwrap().closing = Some((Instant::now(), pose));
        }
    }

    pub fn begin(&mut self) {
        self.result = None;
        self.cancelled = false;
        self.pairing = Instant::now();
    }
    fn time(&self, start: Instant) -> f32 {
        if self.motion { ms(start) } else { 10000. }
    }
}

#[derive(Clone, Copy)]
struct Paint {
    canvas: Hsla,
    text: Hsla,
    secondary: Hsla,
    label: Hsla,
    control: Hsla,
    subtle: Hsla,
    hover: Hsla,
    green: Hsla,
    red: Hsla,
    off: Hsla,
    weight: f32,
}
impl Paint {
    fn new(cx: &App) -> Self {
        let dark = cx.theme().is_dark();
        let text: Hsla = rgb(if dark { 0xffffff } else { 0x000000 }).into();
        Self {
            canvas: rgb(if dark { 0x1d1d1d } else { 0xf6f6f6 }).into(),
            text,
            secondary: text.opacity(if dark { 0.6 } else { 0.56 }),
            label: text.opacity(if dark { 0.7 } else { 0.63 }),
            control: text.opacity(if dark { 0.08 } else { 0.06 }),
            subtle: text.opacity(0.04),
            hover: text.opacity(if dark { 0.12 } else { 0.08 }),
            green: rgb(if dark { 0x31d158 } else { 0x34c759 }).into(),
            red: rgb(if dark { 0xff4245 } else { 0xff383c }).into(),
            off: text.opacity(0.2),
            weight: 400.,
        }
    }
    fn heading(self, text: &'static str) -> Div {
        label(text, 13., 18.).text_color(self.label)
    }
    fn line(self) -> Div {
        div().flex_none().h(px(1.)).bg(self.subtle)
    }
    fn title(self, text: &'static str) -> Div {
        col()
            .gap(px(2.))
            .mb(px(16.))
            .child(label("LGTV Auto Control", 15., 20.).text_color(self.secondary))
            .child(label(text, 20., 28.).font_weight(FontWeight(self.weight + 200.)))
    }
}
fn col() -> Div {
    div().flex().flex_col().flex_none()
}

struct BlurredElement {
    child: gpui::AnyElement,
    sigma: f32,
}

impl gpui::Element for BlurredElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        gpui_renderer_d3d11::blur_layer(window, cx, bounds, self.sigma, |window, cx| {
            self.child.paint(window, cx);
        });
    }
}
#[derive(Clone)]
struct HeaderInsetScroll(gpui::ScrollHandle);

impl gpui_component::scroll::ScrollbarHandle for HeaderInsetScroll {
    fn viewport_bounds(&self) -> gpui::Bounds<gpui::Pixels> {
        self.0.bounds()
    }
    fn offset(&self) -> gpui::Point<gpui::Pixels> {
        self.0.offset()
    }
    fn set_offset(&self, offset: gpui::Point<gpui::Pixels>) {
        self.0.set_offset(offset);
    }
    fn content_size(&self) -> gpui::Size<gpui::Pixels> {
        // The list extends beneath the header. Compare its real scroll range
        // against the shorter visible track to keep the thumb endpoints exact.
        let mut size = self.0.bounds().size;
        size.height = (size.height - px(52.)).max(px(0.)) + self.0.max_offset().y;
        size
    }
}

fn page_scrollbar(id: &'static str, handle: &gpui::ScrollHandle, p: Paint) -> Div {
    use gpui_component::scroll::{
        Scrollbar, ScrollbarMode, ScrollbarThumbStyle, ScrollbarTrackStyle,
    };
    let track = |style: ScrollbarTrackStyle| {
        style
            .width(px(4.))
            .bg(gpui::transparent_black())
            .border_color(gpui::transparent_black())
    };
    let thumb = |style: ScrollbarThumbStyle, opacity| {
        style
            .width(px(4.))
            .inset(px(0.))
            .radius(px(4.))
            .bg(p.text.opacity(opacity))
    };
    div()
        .absolute()
        .right(px(3.))
        .top(px(52.))
        .bottom(px(5.))
        .w(px(4.))
        .child(
            Scrollbar::vertical(&HeaderInsetScroll(handle.clone()))
                .id(id)
                .mode(ScrollbarMode::Always)
                .viewport_from_layout()
                .styles(|styles| {
                    styles
                        .track(track)
                        .track_hover(track)
                        .track_active(track)
                        .thumb(|style| thumb(style, 0.15))
                        .thumb_hover(|style| thumb(style, 0.25))
                        .thumb_active(|style| thumb(style, 0.32))
                }),
        )
}

fn row() -> Div {
    div().flex().items_center().flex_none()
}
fn center() -> Div {
    row().justify_center()
}
fn label(text: impl Into<gpui::SharedString>, size: f32, line: f32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(line))
        .child(text.into())
}

fn icon(name: &str, sz: f32, color: Hsla) -> gpui::Svg {
    macro_rules! asset {
        ($file:literal) => {
            include_bytes!(concat!("../../resources/icons/ui/", $file, ".svg")).as_slice()
        };
    }
    let bytes = match name {
        "tv" => asset!("tv-24"),
        "refresh" => asset!("refresh-20"),
        "right" => asset!("chevron-right-20"),
        "down" => asset!("chevron-down-16"),
        "hdmi" => asset!("port-hdmi-16"),
        "edit" => asset!("edit-16"),
        "delete" => asset!("delete-16"),
        "small" => asset!("check-16"),
        _ => asset!("check-24"),
    };
    // Center the visible paths within the viewBox, including the TV stand
    // and the slightly high check marks. Symmetric assets need no correction.
    let correction = match name {
        "tv" => -sz / 48.,
        "check" | "small" => sz / 48.,
        _ => 0.,
    };
    svg()
        .data(bytes)
        .size(px(sz))
        .flex_none()
        .text_color(color)
        .with_transformation(gpui::Transformation::translate(gpui::point(
            px(0.),
            px(correction),
        )))
}

fn click(id: impl Into<String>, action: Action, cx: &Context<Panel>) -> Stateful<Div> {
    let hover = Paint::new(cx).hover;
    button(id, action, cx).hover(move |s| s.bg(hover))
}

fn settings_link(
    id: &'static str,
    title: &'static str,
    value: impl Into<gpui::SharedString>,
    page: Page,
    cx: &Context<Panel>,
) -> Div {
    let p = Paint::new(cx);
    row().justify_between().child(title).child(
        click(id, Action::Go(page), cx)
            .h(px(28.))
            .pl(px(8.))
            .pr(px(4.))
            .text_color(p.label)
            .child(value.into())
            .child(icon("right", 20., p.label)),
    )
}

fn button(id: impl Into<String>, action: Action, cx: &Context<Panel>) -> Stateful<Div> {
    action_control(id, action, cx).active(|s| s.opacity(0.75))
}

fn action_control(id: impl Into<String>, action: Action, cx: &Context<Panel>) -> Stateful<Div> {
    let trigger = matches!(action, Action::Menu(_))
        .then(|| std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default())));
    let bounds = trigger.clone();
    center()
        .relative()
        .id(gpui::SharedString::from(id.into()))
        .cursor_pointer()
        .rounded(px(8.))
        .when_some(bounds, |element, bounds| {
            element.child(
                gpui::canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
        })
        .on_click(cx.listener(move |panel, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if let Some(trigger) = &trigger {
                panel.effects.anchor = trigger.get();
            }
            panel.act(action.clone(), window, cx);
        }))
}
fn primary(title: &'static str, action: Option<Action>, cx: &Context<Panel>) -> gpui::AnyElement {
    let p = Paint::new(cx);
    let content = label(title, 15., 20.)
        .font_weight(FontWeight(p.weight + 200.))
        .text_color(p.canvas);
    match action {
        Some(action) => button("primary", action, cx)
            .flex_1()
            .h(px(36.))
            .bg(p.text)
            .hover(move |s| s.bg(p.text.opacity(0.9)))
            .child(content)
            .into_any_element(),
        None => center()
            .flex_1()
            .h(px(36.))
            .bg(p.off)
            .rounded(px(8.))
            .child(content)
            .into_any_element(),
    }
}
fn footer() -> Div {
    row().gap(px(8.)).px(px(15.)).py(px(16.))
}
fn language_name(lang: Language) -> &'static str {
    lang.translator()("한국어", "English", "日本語")
}
fn time_label(seconds: u32, lang: Language) -> String {
    let tr = lang.translator();
    let mut values = Vec::new();
    if seconds >= 60 {
        values.push(format!("{}{}", seconds / 60, tr("분", "m", "分")))
    }
    if !seconds.is_multiple_of(60) {
        values.push(format!("{}{}", seconds % 60, tr("초", "s", "秒")))
    }
    values.join(" ")
}

#[test]
fn screen_delay_preserves_saved_choices_and_localized_labels() {
    let custom = time_presets(91);
    assert!(custom.windows(3).any(|values| values == [90, 91, 120]));
    assert_eq!(custom.iter().filter(|&&value| value == 91).count(), 1);
    assert_eq!(time_presets(90), time_presets(10));
    assert_eq!(time_label(10, Language::Korean), "10초");
    assert_eq!(time_label(91, Language::Korean), "1분 31초");
    assert_eq!(time_label(91, Language::English), "1m 31s");
    assert_eq!(time_label(91, Language::Japanese), "1分 31秒");
    assert_eq!(time_label(1800, Language::Korean), "30분");
}

impl Panel {
    fn t(&self, key: &'static str) -> &'static str {
        self.language.label(key)
    }
    fn theme_name(&self, theme: Appearance) -> &'static str {
        self.t(match theme {
            Appearance::System => "시스템",
            Appearance::Dark => "다크",
            Appearance::Light => "라이트",
        })
    }

    fn switch(
        &self,
        index: usize,
        title: &'static str,
        copy: &'static str,
        action: Action,
        cx: &Context<Self>,
    ) -> Div {
        let p = Paint::new(cx);
        let on = flags(&self.data)[index];
        let t = self.effects.time(self.effects.switches[index]);
        let bounce = ease(t / 380., 0.34, 1.56, 0.64, 1.);
        let shift = if on { bounce } else { 1. - bounce };
        let amount = ease(t / 260., 0.25, 0.1, 0.25, 1.);
        let track =
            p.canvas
                .blend(p.off)
                .blend(p.green.opacity(if on { amount } else { 1. - amount }));
        let press = self.effects.switch_pressed(index);
        let shrink = 3.6 * press;
        let change_press = |pressed| {
            cx.listener(move |panel, _, _, cx| {
                panel.effects.set_switch_press(index, pressed);
                cx.notify();
            })
        };
        row()
            .gap(px(8.))
            .py(px(16.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(label(title, 15., 20.).font_weight(FontWeight(p.weight + 100.)))
                    .child(label(copy, 12., 16.).text_color(p.secondary)),
            )
            .child(
                action_control(format!("switch-{index}"), action, cx)
                    .w(px(64.))
                    .h(px(28.))
                    .rounded_full()
                    .justify_start()
                    .bg(track)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, _, _, cx| {
                            panel.effects.set_switch_press(index, true);
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(MouseButton::Left, change_press(false))
                    .on_mouse_up_out(MouseButton::Left, change_press(false))
                    .child(
                        div()
                            .ml(px(2. + (24. + shrink) * shift))
                            .w(px(36. - shrink))
                            .h(px(24.))
                            .rounded_full()
                            .bg(rgb(0xffffff))
                            .shadow_sm(),
                    ),
            )
    }

    fn expand(&self, index: usize, height: f32, content: impl FnOnce() -> Div) -> Div {
        let progress = self.effects.reveal(index, flags(&self.data)[index]);
        col()
            .h(px(height * progress))
            .overflow_hidden()
            .when(progress > 0., |panel| {
                panel.child(
                    col()
                        .relative()
                        .top(px(-14. * (1. - progress)))
                        .opacity(symmetric((progress - 0.1) / 0.8))
                        .child(content()),
                )
            })
    }

    fn shortcut_copy(&self, target: Shortcut) -> ShortcutCopy {
        let phase = (self.recording == Some(target)).then_some(self.shortcut_phase);
        let key = match target {
            Shortcut::Sleep => &self.data.shortcut,
            Shortcut::Screen => &self.data.screen_shortcut,
        };
        ShortcutCopy {
            text: if let Some(phase) = phase {
                self.t(match phase {
                    ShortcutPhase::Waiting => "키를 눌러주세요",
                    ShortcutPhase::Saving => "저장 중",
                    ShortcutPhase::Invalid => "다른 키 사용",
                })
                .into()
            } else {
                key.as_deref()
                    .unwrap_or(self.t("단축키 지정"))
                    .replace('+', " + ")
            },
            phase,
        }
    }

    fn update_shortcut_copy(&mut self) {
        let update = ShortcutCopy {
            text: self.t(self.update_status.label()).into(),
            phase: self.update_status.busy().then_some(ShortcutPhase::Waiting),
        };
        for (index, next) in [
            self.shortcut_copy(Shortcut::Sleep),
            self.shortcut_copy(Shortcut::Screen),
            update,
        ]
        .into_iter()
        .enumerate()
        {
            let copy = &mut self.effects.shortcut_copy[index];
            *copy = Some(ShortcutTransition::sync(
                copy.take(),
                next,
                Instant::now(),
                self.effects.motion,
            ));
        }
    }

    fn key_row(&self, target: Shortcut, window: &Window, cx: &Context<Self>) -> Div {
        let p = Paint::new(cx);
        let (id, index) = match target {
            Shortcut::Sleep => ("sleep", 0),
            Shortcut::Screen => ("screen", 1),
        };
        let mut control = self.status_button(id, index, Action::Record(target), window, cx);
        if self.recording == Some(target) {
            control = control
                .track_focus(&self.recorder)
                .on_mouse_down_out(cx.listener(|panel, _, _, cx| panel.cancel_recording(cx)))
                .on_key_down(cx.listener(move |panel, event: &KeyDownEvent, window, cx| {
                    cx.stop_propagation();
                    if !event.is_held {
                        panel.capture_key(&event.keystroke, window, cx);
                    }
                }));
        }
        row()
            .h(px(52.))
            .justify_between()
            .child(label(self.t("단축키 설정"), 15., 20.).font_weight(FontWeight(p.weight + 100.)))
            .child(control)
    }

    fn status_button(
        &self,
        id: &'static str,
        index: usize,
        action: Action,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = Paint::new(cx);
        let swap = self.effects.shortcut_copy[index].as_ref().unwrap();
        let age = if swap.from == swap.to {
            f32::INFINITY
        } else {
            self.effects.time(swap.started) - STATUS_DELAY
        };
        let weight = FontWeight(p.weight + 100.);
        let run = |len, color| {
            let mut font = gpui::font(native::UI_FONT);
            font.weight = weight;
            gpui::TextRun {
                len,
                font,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }
        };
        let layout = |text: &str| {
            window
                .text_system()
                .layout_line(text, px(13.), &[run(text.len(), p.text)], None)
        };
        let width = |text: &str| (f32::from(layout(text).width).ceil() + 18.).min(220.);
        let from_width = width(&swap.from.text);
        let to_width = width(&swap.to.text);
        let shrink_delay = if to_width < from_width {
            STATUS_EXIT
        } else {
            0.
        };
        let resize = soft((age - shrink_delay) / STATUS_SURFACE);
        let surface = soft(age / STATUS_SURFACE);
        let base = p.canvas.blend(
            p.text
                .opacity(if cx.theme().is_dark() { 0.10 } else { 0.032 }),
        );
        let dark = cx.theme().is_dark();
        let orange: Hsla = rgb(if dark { 0xff9230 } else { 0xff8d28 }).into();
        let highlight: Hsla = rgb(if dark { 0xffbd80 } else { 0xffb574 }).into();
        let background = |copy: &ShortcutCopy| match copy.phase {
            Some(ShortcutPhase::Waiting) => p.canvas.blend(orange.opacity(0.12)),
            Some(_) => p.text,
            None => base,
        };
        let foreground = |copy: &ShortcutCopy| match copy.phase {
            Some(ShortcutPhase::Waiting) => orange,
            Some(_) => p.canvas,
            None => p.text.opacity(0.60),
        };
        let bg = background(&swap.from).blend(background(&swap.to).opacity(surface));
        let copy = |copy: &ShortcutCopy, width: f32, alpha: f32, y: f32| {
            let sigma = 2. * (1. - alpha) * window.scale_factor();
            let ink = |color| gpui_renderer_d3d11::blurred_glyph_color(color, sigma);
            let text = if copy.phase == Some(ShortcutPhase::Waiting) && self.effects.motion {
                let line = layout(&copy.text);
                let phase = (ms(swap.started) / 2000.).fract() * 1.8 - 0.4;
                let width = f32::from(line.width).max(1.);
                let runs = copy
                    .text
                    .char_indices()
                    .map(|(index, ch)| {
                        let start = f32::from(line.x_for_index(index));
                        let end = f32::from(line.x_for_index(index + ch.len_utf8()));
                        let pos = (start + end) / (2. * width);
                        let glow = 1. - soft((pos - phase).abs() / 0.35);
                        run(ch.len_utf8(), ink(orange.blend(highlight.opacity(glow))))
                    })
                    .collect();
                gpui::StyledText::new(copy.text.clone()).with_runs(runs)
            } else {
                gpui::StyledText::new(copy.text.clone())
            };
            center()
                .absolute()
                .inset_0()
                .top(px(y))
                .bottom(px(-y))
                .opacity(alpha)
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .font_weight(weight)
                        .text_color(ink(foreground(copy)))
                        .w(px(width - 16.))
                        .flex_none()
                        .text_center()
                        .truncate()
                        .child(text),
                )
        };
        let busy = matches!(action, Action::Update) && self.update_status.busy();
        let border = |copy: &ShortcutCopy| {
            let base = background(copy);
            if copy.phase == Some(ShortcutPhase::Waiting) {
                base.blend(orange.opacity(0.12))
            } else {
                base.blend(p.subtle)
            }
        };
        let mut control = action_control(id, action, cx)
            .h(px(28.))
            .w(px(from_width + (to_width - from_width) * resize))
            .rounded(px(8.))
            .bg(bg)
            .border_1()
            .border_color(border(&swap.from).blend(border(&swap.to).opacity(surface)))
            .when(busy, |s| s.cursor_default())
            .when(!busy, |s| s.hover(move |s| s.bg(bg.blend(p.hover))));
        if age < STATUS_EXIT {
            let out = symmetric(age / STATUS_EXIT);
            control = control.child(copy(&swap.from, from_width, 1. - out, -8. * out));
        }
        let enter = symmetric((age - 50.) / STATUS_EXIT);
        control.child(copy(&swap.to, to_width, enter, 8. * (1. - enter)))
    }

    fn home(&self, window: &Window, cx: &Context<Self>) -> Div {
        let s = &self.data;
        let p = Paint::new(cx);
        let game_count = s.game_background.games.len();
        let game_summary = if game_count == 0 {
            self.t("등록된 게임 없음").to_owned()
        } else {
            match self.language {
                Language::Korean => format!("{game_count}개 등록됨"),
                Language::English => format!("{game_count} registered"),
                Language::Japanese => format!("{game_count}件登録済み"),
            }
        };
        let reveal_age = self.effects.home_reveal.map_or(f32::INFINITY, |start| {
            self.effects.time(start)
                - if self.effects.outgoing == Some(Page::Connection) {
                    250.
                } else {
                    0.
                }
        });
        let mut index = 0;
        let mut appear = |element: Div| {
            let delay = (index * 40).min(160) as f32;
            index += 1;
            if reveal_age < delay + 350. {
                let alpha = soft((reveal_age - delay) / 350.);
                let child = col()
                    .relative()
                    .top(px(8. * (1. - alpha)))
                    .opacity(alpha)
                    .child(element)
                    .into_any_element();
                if alpha <= 0. {
                    child
                } else {
                    BlurredElement {
                        child,
                        sigma: 3. * (1. - alpha),
                    }
                    .into_any_element()
                }
            } else {
                element.into_any_element()
            }
        };
        let mut content = col()
            .px(px(15.))
            .pt(px(56.))
            .child(appear(p.heading(self.t("기기 목록"))));
        if s.devices.is_empty() {
            content = content.child(appear(center().h(px(50.)).child(
                label(self.t("연결된 기기가 없습니다"), 13., 18.).text_color(p.secondary),
            )));
        }
        for (i, d) in s.devices.iter().enumerate() {
            if i > 0 {
                content = content.child(appear(p.line().ml(px(52.))))
            }
            let more_open = self
                .effects
                .menu
                .as_ref()
                .filter(|menu| matches!(&menu.kind, Menu::More(id) if id == &d.id))
                .map_or(0., |menu| menu.progress(&self.effects));
            let arrow_turn = self
                .effects
                .menu
                .as_ref()
                .filter(|menu| matches!(&menu.kind, Menu::Hdmi(id) if id == &d.id))
                .map_or(0., |menu| menu.progress(&self.effects));
            let hdmi = d
                .pc_hdmi
                .map(|port| format!("HDMI {port}"))
                .unwrap_or_else(|| self.t("HDMI 선택").to_owned());
            content = content.child(appear(
                row()
                    .py(px(12.))
                    .gap(px(12.))
                    .child(
                        center()
                            .size(px(40.))
                            .rounded(px(12.))
                            .bg(p.subtle)
                            .text_color(p.secondary)
                            .child(icon("tv", 24., p.secondary)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .items_start()
                            .child(
                                label(d.name.clone(), 15., 20.)
                                    .font_weight(FontWeight(p.weight + 100.)),
                            )
                            .child(
                                click(
                                    format!("hdmi-{i}"),
                                    Action::Menu(Menu::Hdmi(d.id.clone())),
                                    cx,
                                )
                                .h(px(20.))
                                .ml(px(-4.))
                                .pl(px(4.))
                                .pr(px(2.))
                                .rounded(px(4.))
                                .text_color(p.secondary)
                                .child(label(hdmi, 12., 16.))
                                .child(
                                    icon("down", 16., p.secondary).with_transformation(
                                        gpui::Transformation::rotate(gpui::radians(
                                            std::f32::consts::PI * arrow_turn,
                                        )),
                                    ),
                                ),
                            ),
                    )
                    .child(
                        click(
                            format!("more-{i}"),
                            Action::Menu(Menu::More(d.id.clone())),
                            cx,
                        )
                        .size(px(24.))
                        .opacity(1. - soft(more_open / 0.35))
                        .rounded_full()
                        .bg(p.control)
                        .text_color(p.secondary)
                        .child(motion::window_glyph(motion::WindowGlyph::More, p.secondary)),
                    ),
            ));
        }
        let toggle = |i, title, copy, a| self.switch(i, self.t(title), self.t(copy), a, cx);
        let sleep = self.expand(SLEEP_SWITCH, SHORTCUT_ROW_HEIGHT, || {
            self.key_row(Shortcut::Sleep, window, cx)
        });
        let screen_key_progress = self
            .effects
            .reveal(SCREEN_SHORTCUT_SWITCH, s.screen_shortcut_enabled);
        let screen = || {
            let screen_key = self.expand(SCREEN_SHORTCUT_SWITCH, SHORTCUT_ROW_HEIGHT, || {
                self.key_row(Shortcut::Screen, window, cx)
            });
            col()
                .child(
                    settings_link(
                        "seconds",
                        self.t("화면 보호 시작 시간"),
                        time_label(s.screen_timeout_seconds, self.language),
                        Page::ScreenTime,
                        cx,
                    )
                    .pb(px(16.)),
                )
                .child(p.line())
                .child(toggle(
                    SCREEN_SHORTCUT_SWITCH,
                    "화면 보호 단축키",
                    "PC 단축키로 TV 화면을 끄고 켭니다",
                    Action::Screen(s.screen_enabled, !s.screen_shortcut_enabled),
                ))
                .child(screen_key)
        };
        content = content
            .child(appear(p.heading(self.t("전원")).mt(px(16.))))
            .child(appear(toggle(
                0,
                "전원 동기화",
                "PC 전원에 맞춰 TV도 자동으로 켜지고 꺼집니다",
                Action::Automatic,
            )))
            .child(appear(p.line()))
            .child(appear(toggle(
                1,
                "TV 단독 사용 시 전원 유지",
                "PC가 아닌 TV 화면을 사용 중일 때는 TV를 끄지 않습니다",
                Action::Keep,
            )))
            .child(appear(p.line()))
            .child(appear(toggle(
                SLEEP_SWITCH,
                "절전 단축키",
                "PC와 TV를 함께 절전 상태로 전환합니다",
                Action::Sleep(!s.shortcut_enabled),
            )))
            .child(appear(sleep))
            .child(appear(p.heading(self.t("화면 보호")).mt(px(16.))))
            .child(appear(toggle(
                SCREEN_SWITCH,
                "자동 화면 보호",
                "PC 미사용 시 화면을 끕니다",
                Action::Screen(!s.screen_enabled, s.screen_shortcut_enabled),
            )))
            .child(appear(self.expand(
                SCREEN_SWITCH,
                117. + SHORTCUT_ROW_HEIGHT * screen_key_progress,
                screen,
            )))
            .child(appear(p.heading(self.t("게임")).mt(px(16.))))
            .child(appear(toggle(
                GAME_SWITCH,
                "게임 집중 모드",
                "플레이 중 바탕화면을 어둡게 유지합니다",
                Action::GameBackground(game_background::Edit::Enable(!s.game_background.enabled)),
            )))
            .child(appear(self.expand(GAME_SWITCH, 52., || {
                settings_link(
                    "registered-games",
                    self.t("게임 관리"),
                    game_summary,
                    Page::Games,
                    cx,
                )
                .h(px(52.))
            })))
            .when(s.game_background_error, |content| {
                content.child(
                    label(
                        self.t("Windows 배경을 변경하지 못했어요. 다시 시도하고 있습니다."),
                        12.,
                        16.,
                    )
                    .text_color(p.red),
                )
            })
            .child(appear(p.heading(self.t("작업 표시줄")).mt(px(16.))))
            .child(appear(toggle(
                TASKBAR_SWITCH,
                "투명 작업 표시줄",
                "평소엔 투명하고, 창을 최대화하면 검게 바뀝니다.",
                Action::Taskbar(!s.taskbar_enabled),
            )))
            .when_some(s.taskbar_issue, |content, issue| {
                content.child(appear(
                    label(self.t(issue.message()), 12., 16.).text_color(p.red),
                ))
            })
            .child(appear(p.heading(self.t("일반")).mt(px(16.))));
        for (id, key, value, page) in [
            ("lang", "언어", language_name(self.language), Page::Language),
            ("theme", "테마", self.theme_name(self.theme), Page::Theme),
        ] {
            if id == "theme" {
                content = content.child(appear(p.line()))
            }
            content = content.child(appear(
                settings_link(id, self.t(key), value, page, cx).h(px(52.)),
            ));
        }
        content = content.child(appear(
            row()
                .mt(px(16.))
                .pt(px(16.))
                .pb(px(10.))
                .justify_between()
                .child(
                    col()
                        .gap(px(4.))
                        .child(label("LTAC", 15., 20.).font_weight(FontWeight(p.weight + 100.)))
                        .child(label(env!("CARGO_PKG_VERSION"), 12., 16.).text_color(p.secondary)),
                )
                .child(self.status_button("update", 2, Action::Update, window, cx)),
        ));
        col()
            .relative()
            .h_full()
            .pb(px(5.))
            .child(
                div()
                    .id("home-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(52.))
                    .bottom(px(5.))
                    .on_scroll(self.home_wheel.bind(
                        &self.scroll,
                        self.effects.motion,
                        cx.entity_id(),
                    )),
            )
            .child(
                page_scrollbar("home-scrollbar", &self.scroll, p)
                    .opacity(soft((reveal_age - 160.) / 350.)),
            )
    }

    fn choose(&self, cx: &Context<Self>) -> Div {
        let p = Paint::new(cx);
        let s = &self.data;
        let mut content = col()
            .pt(px(8.))
            .px(px(5.))
            .child(p.title(self.t("연결할 장치를 선택하세요")).mx(px(10.)));
        if s.stage == "searching" {
            let phase = self.effects.time(self.effects.search) / 1400. % 2.;
            let x = symmetric(1. - (phase - 1.).abs()) * 248.4;
            content = content.child(
                div()
                    .mx(px(8.))
                    .mt(px(12.))
                    .h(px(2.))
                    .overflow_hidden()
                    .rounded_full()
                    .bg(p.subtle)
                    .child(
                        div()
                            .ml(px(x))
                            .w(px(103.5))
                            .h_full()
                            .bg(p.text.opacity(0.44)),
                    ),
            );
        } else if s.choices.is_empty() {
            content = content.child(
                col()
                    .h(px(224.))
                    .justify_center()
                    .items_center()
                    .opacity(soft(self.effects.time(self.effects.appeared) / 400.))
                    .child(
                        center()
                            .size(px(48.))
                            .bg(p.subtle)
                            .rounded(px(14.))
                            .text_color(p.text.opacity(0.4))
                            .child(icon("tv", 24., p.secondary)),
                    )
                    .child(label(self.t("장치를 찾을 수 없어요"), 16., 24.).mt(px(16.)))
                    .child(
                        label(
                            self.t("같은 네트워크에 연결되어 있는지 확인해주세요"),
                            13.,
                            20.,
                        )
                        .mt(px(6.))
                        .text_color(p.label),
                    ),
            );
        } else {
            for (i, d) in s.choices.iter().enumerate() {
                if i > 0 {
                    content = content.child(p.line().ml(px(40.)).mr(px(8.)).my(px(4.)))
                }
                let selected = self.selected.as_ref() == Some(&d.id);
                let age = self.effects.time(self.effects.appeared) - (i.min(6) as f32 * 40.);
                let reveal = soft(age / 250.);
                content = content.child(
                    button(format!("tv-{i}"), Action::Select(d.id.clone()), cx)
                        .justify_start()
                        .py(px(10.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(10.))
                        .opacity(reveal)
                        .relative()
                        .top(px(-8. * (1. - reveal)))
                        .hover(move |s| s.bg(p.subtle))
                        .child(icon("tv", 24., p.secondary))
                        .child(
                            label(d.name.clone(), 16., 24.)
                                .flex_1()
                                .font_weight(FontWeight(p.weight + 100.)),
                        )
                        .when(selected, |d| {
                            d.child(
                                div()
                                    .opacity(symmetric(
                                        self.effects.time(self.effects.selection) / 250.,
                                    ))
                                    .child(icon("check", 24., p.text)),
                            )
                        }),
                );
            }
        }
        let pair = self
            .selected
            .as_ref()
            .filter(|id| s.choices.iter().any(|d| d.id == **id))
            .map(|id| Action::Pair(id.clone(), false));
        col()
            .h_full()
            .child(
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.choices_scroll)
                            .child(content),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .on_scroll(self.choices_wheel.bind(
                                &self.choices_scroll,
                                self.effects.motion,
                                cx.entity_id(),
                            )),
                    ),
            )
            .child(
                footer()
                    .child(
                        click("refresh", Action::Search, cx)
                            .size(px(36.))
                            .bg(p.control)
                            .text_color(p.secondary)
                            .child(icon("refresh", 20., p.text)),
                    )
                    .child(
                        click("manual", Action::Go(Page::Edit(None)), cx)
                            .flex_1()
                            .h(px(36.))
                            .bg(p.control)
                            .child(self.t("직접 입력")),
                    )
                    .child(primary(self.t("연결"), pair, cx)),
            )
    }

    fn form(&self, edit: bool, window: &Window, cx: &Context<Self>) -> Div {
        let p = Paint::new(cx);
        let mut content = col()
            .flex_1()
            .pt(px(8.))
            .px(px(15.))
            .child(p.title(self.t(if edit {
                "정보 수정"
            } else {
                "직접 입력"
            })));
        for (range, caption) in [
            (0..4, "IP 주소"),
            (
                4..10,
                if edit {
                    "MAC 주소"
                } else {
                    "MAC 주소 (선택)"
                },
            ),
        ] {
            let mut fields = row().gap(px(4.));
            for i in range {
                if i != 0 && i != 4 {
                    fields =
                        fields.child(center().w(px(11.)).text_color(p.secondary).child(if i < 4 {
                            "."
                        } else {
                            ":"
                        }));
                }
                if let Some(input) = self.fields.get(i) {
                    fields = fields.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(34.))
                            .rounded(px(8.))
                            .bg(p.subtle)
                            .border_1()
                            .border_color(p.subtle)
                            .when(input.focus_handle(cx).is_focused(window), |d| {
                                d.border_color(p.text)
                            })
                            .child(Input::new(input).appearance(false).bordered(false)),
                    );
                }
            }
            content = content
                .child(p.heading(self.t(caption)).py(px(6.)))
                .child(fields.mb(px(16.)));
        }
        let (ip, mac) = self.addresses(cx);
        let valid = ip.parse::<std::net::Ipv4Addr>().is_ok()
            && mac
                .as_ref()
                .is_none_or(|m| m.parse::<ltac::wol::MacAddress>().is_ok());
        col().h_full().child(content).child(footer().child(primary(
            self.t(if edit { "저장" } else { "연결" }),
            valid.then_some(Action::Save),
            cx,
        )))
    }

    fn preference(&self, lang: bool, cx: &Context<Self>) -> Div {
        let mut content = col().pt(px(8.)).px(px(7.)).gap(px(9.));
        for i in 0..3 {
            let (name, selected, action) = if lang {
                let value = [Language::Korean, Language::English, Language::Japanese][i];
                (
                    language_name(value),
                    self.language == value,
                    Action::Language(value),
                )
            } else {
                let value = [Appearance::System, Appearance::Light, Appearance::Dark][i];
                (
                    self.theme_name(value),
                    self.theme == value,
                    Action::Theme(value),
                )
            };
            content = content.child(self.preference_option(i, name, selected, action, cx));
        }
        content
    }

    fn preference_option(
        &self,
        index: usize,
        name: impl Into<gpui::SharedString>,
        selected: bool,
        action: Action,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = Paint::new(cx);
        click(format!("pref-{index}"), action, cx)
            .justify_between()
            .px(px(8.))
            .h(px(48.))
            .text_color(if selected { p.text } else { p.secondary })
            .child(label(name, 16., 24.))
            .when(selected, |d| d.child(icon("check", 24., p.text)))
    }

    pub(super) fn reveal_saved_time(&self) {
        let seconds = self.data.screen_timeout_seconds;
        let index = time_presets(seconds).partition_point(|&preset| preset < seconds);
        self.time_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.time_scroll.scroll_to_item(index);
    }

    fn screen_time(&self, cx: &Context<Self>) -> Div {
        let seconds = self.data.screen_timeout_seconds;
        let options = time_presets(seconds)
            .into_iter()
            .enumerate()
            .map(|(index, preset)| {
                self.preference_option(
                    index,
                    time_label(preset, self.language),
                    seconds == preset,
                    Action::Time(preset),
                    cx,
                )
            });
        col()
            .relative()
            .h_full()
            .pb(px(5.))
            .child(
                col()
                    .id("time-page-list")
                    .flex_1()
                    .min_h_0()
                    .pt(px(60.))
                    .pb(px(8.))
                    .px(px(7.))
                    .gap(px(9.))
                    .overflow_y_scroll()
                    .track_scroll(&self.time_scroll)
                    .children(options),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(52.))
                    .on_scroll(self.time_wheel.bind(
                        &self.time_scroll,
                        self.effects.motion,
                        cx.entity_id(),
                    )),
            )
            .child(page_scrollbar(
                "time-scrollbar",
                &self.time_scroll,
                Paint::new(cx),
            ))
    }

    fn connection(&self, cx: &Context<Self>) -> Div {
        let p = Paint::new(cx);
        let failed = self.data.stage == "pair_error";
        let done = self.effects.result;
        let elapsed = done.map(ms).unwrap_or(0.);
        let idle = done
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(self.effects.pairing)
            .as_secs_f32()
            * 1000.;
        let finished = elapsed >= 4300.;
        let title = self.t(if finished {
            if failed {
                "연결하지 못했어요"
            } else {
                "연결 완료"
            }
        } else {
            "TV에서 연결을 허용해 주세요"
        });
        let subtitle = if finished && failed {
            self.t("TV 전원과 네트워크를 확인해주세요").to_string()
        } else if self.pair_label.is_empty() {
            self.data.name.clone()
        } else {
            self.pair_label.clone()
        };
        let alpha = if self.effects.motion {
            unit((elapsed - 4300.).abs() / 300.)
        } else {
            1.
        };
        col()
            .h_full()
            .relative()
            .justify_center()
            .items_center()
            .pb(px(52.))
            .gap(px(48.))
            .child(
                col()
                    .gap(px(8.))
                    .items_center()
                    .opacity(alpha)
                    .child(label(title, 24., 32.).font_weight(FontWeight(p.weight + 200.)))
                    .child(label(subtitle, 16., 24.).text_color(p.secondary)),
            )
            .child(self.effects.ribbon.element(
                if self.effects.motion { idle } else { 0. },
                elapsed,
                failed,
                [p.text, p.red],
            ))
            .when(failed && elapsed >= 4620., |d| {
                d.child(footer().absolute().bottom_0().w_full().child(primary(
                    self.t("다시 시도"),
                    Some(Action::Retry),
                    cx,
                )))
            })
    }

    fn games(&self, cx: &Context<Self>) -> Div {
        let p = Paint::new(cx);
        let games = &self.data.game_background.games;
        let running = self
            .running_games
            .as_ref()
            .and_then(|result| result.as_ref().ok());
        let game_row = |path: &Path, title: String, subtitle: String, edit, registered: bool| {
            let action_label =
                |text| label(self.t(text), 13., 18.).font_weight(FontWeight(p.weight + 100.));
            let control = if self.game_edits.contains_key(path) {
                center()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .when(registered, |d| d.border_1().border_color(p.control))
                    .when(!registered, |d| d.bg(p.subtle))
                    .text_color(p.secondary)
                    .child(action_label(if registered {
                        "해제 중"
                    } else {
                        "등록 중"
                    }))
                    .into_any_element()
            } else {
                let action = button(
                    format!("game-{}", path.display()),
                    Action::GameBackground(edit),
                    cx,
                )
                .h(px(28.))
                .px(px(8.));
                if registered {
                    action
                        .border_1()
                        .border_color(p.off)
                        .text_color(p.label)
                        .hover(move |s| s.border_color(p.label.opacity(0.4)))
                        .child(action_label("등록 해제"))
                        .into_any_element()
                } else {
                    action
                        .bg(p.control)
                        .text_color(p.text)
                        .hover(move |s| s.bg(p.hover))
                        .child(action_label("등록"))
                        .into_any_element()
                }
            };
            let app_icon = match self.game_icons.get(path).and_then(|icon| icon.as_ref()) {
                Some(image) => gpui::img(image.clone()).size(px(24.)).into_any_element(),
                None => center()
                    .size(px(24.))
                    .rounded(px(5.))
                    .bg(p.control)
                    .child(
                        div()
                            .w(px(14.))
                            .h(px(11.))
                            .rounded(px(2.))
                            .border_1()
                            .border_color(p.label)
                            .child(div().mt(px(2.)).h(px(1.)).bg(p.label)),
                    )
                    .into_any_element(),
            };
            row()
                .min_h(px(48.))
                .gap(px(10.))
                .py(px(6.))
                .child(center().size(px(24.)).child(app_icon))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(label(title, 15., 20.).truncate())
                        .when(!subtitle.is_empty(), |d| {
                            d.child(label(subtitle, 12., 16.).text_color(p.secondary).truncate())
                        }),
                )
                .child(control)
        };
        let executable_name = |path: &Path| {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let candidates: Vec<_> = running
            .into_iter()
            .flatten()
            .filter(|game| {
                !games
                    .iter()
                    .any(|path| game_background::same_path(path, &game.path))
            })
            .collect();
        let empty_text = match &self.running_games {
            None => "실행 중인 앱을 확인하고 있어요.",
            Some(Err(())) => "앱 목록을 읽지 못했어요. 다시 확인하고 있습니다.",
            Some(Ok(_)) => "추가할 게임이 보이지 않으면 게임 창을 먼저 여세요.",
        };
        col()
            .relative()
            .h_full()
            .child(
                col()
                    .id("games-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.games_scroll)
                    .px(px(15.))
                    .py(px(16.))
                    .child(p.heading(self.t("등록된 게임")).mb(px(8.)))
                    .when(games.is_empty(), |d| {
                        d.child(
                            label(self.t("아직 등록된 게임이 없어요."), 13., 19.)
                                .py(px(8.))
                                .text_color(p.secondary),
                        )
                    })
                    .children(games.iter().map(|path| {
                        let exe = executable_name(path);
                        let title = self
                            .data
                            .game_background
                            .titles
                            .get(path)
                            .cloned()
                            .unwrap_or_else(|| exe.clone());
                        let subtitle = if title == exe { String::new() } else { exe };
                        game_row(
                            path,
                            title,
                            subtitle,
                            game_background::Edit::Remove(path.clone()),
                            true,
                        )
                    }))
                    .child(p.line().my(px(16.)))
                    .child(p.heading(self.t("실행 중인 앱")).mb(px(8.)))
                    .when(candidates.is_empty(), |d| {
                        d.child(
                            label(self.t(empty_text), 13., 19.)
                                .py(px(8.))
                                .text_color(p.secondary),
                        )
                    })
                    .children(candidates.into_iter().map(|game| {
                        game_row(
                            &game.path,
                            game.title.clone(),
                            executable_name(&game.path),
                            game_background::Edit::Add(game.clone()),
                            false,
                        )
                    })),
            )
            .child(div().absolute().inset_0().on_scroll(self.games_wheel.bind(
                &self.games_scroll,
                self.effects.motion,
                cx.entity_id(),
            )))
    }

    fn layer(&self, page: &Page, x: f32, opacity: f32, window: &Window, cx: &Context<Self>) -> Div {
        let body = match page {
            Page::Home => self.home(window, cx),
            Page::Choose => self.choose(cx),
            Page::Connection => self.connection(cx),
            Page::Edit(id) => self.form(id.is_some(), window, cx),
            Page::Language => self.preference(true, cx),
            Page::Theme => self.preference(false, cx),
            Page::ScreenTime => self.screen_time(cx),
            Page::Games => self.games(cx),
        };
        div()
            .absolute()
            .top(px(if matches!(page, Page::Home | Page::ScreenTime) {
                0.
            } else {
                52.
            }))
            .bottom_0()
            .left(px(x))
            .w_full()
            .opacity(opacity)
            .overflow_hidden()
            .bg(Paint::new(cx).canvas)
            .child(body)
    }

    fn menu(&self, motion: &MenuMotion, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let p = Paint::new(cx);
        let pose = motion.pose(&self.effects);
        let t = pose.opacity;
        let menu = &motion.kind;
        let anchor = motion.anchor;
        let more = matches!(menu, Menu::More(_));
        let morph = more;
        let interactive =
            motion.closing.is_none() && self.effects.time(motion.opened) >= motion.open_ms();
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        let (width, height): (f32, f32) = match menu {
            Menu::More(_) => (140., 84.),
            Menu::Hdmi(_) => (145., 156.),
        };
        let height = height.min((vh - 57.).max(0.));
        let menu_items = menu.items(self);
        let mut body = col().p(px(8.)).gap(px(4.)).w(px(width));
        for (index, item) in menu_items.iter().enumerate() {
            let text = if item.destructive { p.red } else { p.text };
            body = body.child(
                button(format!("menu-item-{index}"), item.action.clone(), cx)
                    .when(interactive, |item| {
                        item.hover(move |style| style.bg(p.subtle))
                    })
                    .justify_start()
                    .h(px(32.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(16.))
                    .text_size(px(13.))
                    .font_weight(FontWeight(
                        p.weight + if item.selected { 200. } else { 100. },
                    ))
                    .text_color(text)
                    .when_some(item.icon, |d, name| {
                        let color = if name == "hdmi" { p.secondary } else { text };
                        d.child(icon(name, 16., color))
                    })
                    .child(div().flex_1().child(item.title.clone()))
                    .when(item.selected, |d| {
                        d.bg(p.control).child(icon("small", 16., p.text))
                    })
                    .when(
                        motion.keyboard && motion.cursor == index && !item.selected,
                        |d| d.bg(p.hover),
                    ),
            );
        }
        let mix = |a, b| a + (b - a) * pose.shape;
        let start_width = f32::from(anchor.size.width);
        let start_height = f32::from(anchor.size.height);
        let w = if morph {
            mix(start_width, width)
        } else {
            width * pose.scale
        };
        let h = if morph {
            mix(start_height, height)
        } else {
            height * pose.scale
        };
        let x = if more {
            f32::from(anchor.right()) - width
        } else {
            f32::from(anchor.left()) - 6.
        };
        let below = f32::from(anchor.bottom()) + 4.;
        let above = f32::from(anchor.top()) - height - 4.;
        let opens_up = !morph && below + height > vh - 5.;
        let y = if morph {
            f32::from(anchor.top())
        } else if !opens_up {
            below
        } else {
            above
        };
        let inset = 3.;
        let left = x.clamp(inset, (vw - width - inset).max(inset));
        let top = y.clamp(52., (vh - height - 5.).max(52.));
        let left = if morph {
            mix(f32::from(anchor.left()), left)
        } else {
            left
        };
        let top = if morph {
            mix(f32::from(anchor.top()), top).clamp(52., (vh - h - 5.).max(52.))
        } else if opens_up {
            top + height - h
        } else {
            top
        };
        let radius = if morph {
            mix(if more { 12. } else { 8. }, 24.)
        } else {
            24. * pose.scale
        };
        let tint: Hsla = rgb(if cx.theme().is_dark() {
            0x2f2f2f
        } else {
            0xffffff
        })
        .into();
        let overlay = p.canvas.blend(tint.opacity(0.60));
        let shadow_opacity = if more && !cx.theme().is_dark() {
            0.04
        } else {
            0.08
        };
        let shadow = gpui::BoxShadow::new(
            px(0.),
            px(4.),
            gpui::black().opacity(shadow_opacity * if morph { t } else { 1. }),
        )
        .blur_radius(px(if more { 8. } else { 16. }));
        let surface = if morph {
            p.canvas
                .blend(if more { p.control } else { p.subtle })
                .blend(overlay.opacity(t))
        } else {
            overlay
        };
        let items = div().id("menu").size_full().overflow_hidden().child(body);
        div()
            .id("active-menu")
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "escape" | "tab") {
                    panel.effects.close_menu();
                    cx.stop_propagation();
                    cx.notify();
                } else if let Some(menu) = panel.effects.menu.as_ref()
                    && menu.closing.is_none()
                {
                    let options = menu.kind.items(panel);
                    let cursor = menu.cursor.min(options.len() - 1);
                    let next = match event.keystroke.key.as_str() {
                        "up" => (cursor + options.len() - 1) % options.len(),
                        "down" => (cursor + 1) % options.len(),
                        "home" => 0,
                        "end" => options.len() - 1,
                        "enter" | "space" if menu.progress(&panel.effects) >= 0.35 => {
                            panel.act(options[cursor].action.clone(), window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    };
                    if let Some(menu) = panel.effects.menu.as_mut() {
                        menu.cursor = next;
                        menu.keyboard = true;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(w))
            .h(px(h))
            .rounded(px(radius))
            .opacity(if morph { 1. } else { t })
            .overflow_hidden()
            .shadow(vec![shadow])
            .bg(surface)
            .child(
                items
                    .opacity(if morph { t } else { 1. })
                    .relative()
                    .left(px(if morph { 40. * (1. - t) } else { 0. })),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .border_1()
                    .border_color(p.subtle),
            )
            .when(more && t < 0.35, |element| {
                element.child(
                    center()
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(px(24.))
                        .opacity(1. - soft(t / 0.35))
                        .child(motion::window_glyph(motion::WindowGlyph::More, p.secondary)),
                )
            })
            .when(!interactive, |element| {
                element.child(div().absolute().inset_0().occlude())
            })
    }

    fn header(&self, page: &Page, progress: f32, window: &Window, cx: &Context<Self>) -> Div {
        let p = Paint::new(cx);
        let circle = || {
            center()
                .relative()
                .size(px(28.))
                .rounded_full()
                .bg(p.control)
                .text_color(p.secondary)
        };
        let home = page == &Page::Home;
        let back = page != &Page::Choose || self.adding || self.data.configured;
        let scroll = self.effects.header_progress();
        let scrim = p.canvas.opacity(0.70);
        let mut nav = row()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(52.))
            .px(px(11.))
            .gap(px(12.))
            .occlude()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        gpui_renderer_d3d11::backdrop_blur(window, bounds, scrim, 16.);
                    },
                )
                .absolute()
                .inset_0(),
            )
            .when(scroll > 0., |nav| {
                nav.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(1. / window.scale_factor()))
                        .bg(p.text.opacity(0.04 * scroll)),
                )
            });
        if back {
            let phase = if home { 1. - progress } else { progress };
            nav = nav.child(
                click(
                    "navigation",
                    if home { Action::Search } else { Action::Back },
                    cx,
                )
                .size(px(28.))
                .rounded_full()
                .bg(p.control)
                .child(
                    motion::navigation(phase, p.secondary)
                        .absolute()
                        .inset_0()
                        .size_full(),
                ),
            );
        }
        let title = match page {
            Page::Language => Some("언어"),
            Page::Theme => Some("테마"),
            Page::ScreenTime => Some("화면 보호 시작 시간"),
            Page::Games => Some("게임 관리"),
            _ => None,
        };
        if let Some(title) = title {
            nav = nav.child(
                label(self.t(title), 16., 24.)
                    .font_weight(FontWeight(p.weight + 200.))
                    .opacity(progress),
            );
        }
        nav.child(
            div()
                .flex_1()
                .h_full()
                .window_control_area(gpui::WindowControlArea::Drag),
        )
        .child(
            circle()
                .id("minimize")
                .cursor_pointer()
                .hover(move |d| d.bg(p.hover))
                .child(motion::window_glyph(
                    motion::WindowGlyph::Minimize,
                    p.secondary,
                ))
                .on_click(|_, win, _| win.minimize_window()),
        )
        .child(
            circle()
                .id("close")
                .cursor_pointer()
                .hover(move |d| d.bg(p.hover))
                .child(motion::window_glyph(
                    motion::WindowGlyph::Close,
                    p.secondary,
                ))
                .on_click(|_, win, _| win.remove_window()),
        )
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Paint::new(cx);
        self.update_shortcut_copy();
        let result = self.effects.result.map(ms);
        let page = if self.page != Page::Home {
            self.page.clone()
        } else if self.data.stage == "pairing"
            || self.data.stage == "pair_error"
            || result.is_some_and(|t| t < 5480.)
        {
            Page::Connection
        } else if self.data.stage == "ready" {
            Page::Home
        } else {
            Page::Choose
        };
        if self.effects.current.as_ref() != Some(&page) {
            self.effects.outgoing = self.effects.current.replace(page.clone());
            if page == Page::Home
                && (self.effects.outgoing.is_none()
                    || (self.effects.outgoing == Some(Page::Connection) && !self.effects.cancelled))
            {
                self.effects.home_reveal = Some(Instant::now());
            }
            if self.effects.outgoing.is_some() {
                self.effects.started = Instant::now();
            }
            self.effects.menu = None;
        }
        let scrolled = match page {
            Page::Home => self.scroll.offset().y < px(-0.5),
            Page::Choose => self.choices_scroll.offset().y < px(-0.5),
            Page::ScreenTime => self.time_scroll.offset().y < px(-0.5),
            Page::Games => self.games_scroll.offset().y < px(-0.5),
            _ => false,
        };
        if scrolled != self.effects.header_scroll.0 {
            self.effects.header_scroll = (scrolled, self.effects.header_progress(), Instant::now());
        }
        let age = self.effects.time(self.effects.started);
        let slide = ease(age / 350., 0.32, 0.72, 0., 1.);
        let old = self.effects.outgoing.as_ref();
        let complete =
            old == Some(&Page::Connection) && page == Page::Home && !self.effects.cancelled;
        let mut pages = div().relative().flex_1().min_h_0().overflow_hidden();
        if let Some(previous) = old
            && age < if complete { 760. } else { 350. }
        {
            if complete {
                if age < 250. {
                    let fade = soft(age / 250.);
                    pages = pages.child(BlurredElement {
                        child: self
                            .layer(previous, 0., 1. - fade, window, cx)
                            .into_any_element(),
                        sigma: 6. * fade,
                    })
                } else {
                    pages = pages.child(self.layer(&page, 0., 1., window, cx))
                }
            } else if page == Page::Home || (page == Page::Choose && previous != &Page::Home) {
                pages = pages
                    .child(self.layer(&page, -WIDTH * 0.3 * (1. - slide), 1., window, cx))
                    .child(self.layer(previous, WIDTH * slide, 1., window, cx));
            } else {
                pages = pages
                    .child(self.layer(previous, -WIDTH * 0.3 * slide, 1., window, cx))
                    .child(self.layer(&page, WIDTH * (1. - slide), 1., window, cx));
            }
            pages = pages.child(div().absolute().inset_0().occlude());
        } else {
            pages = pages.child(self.layer(&page, 0., 1., window, cx));
        }
        if page != Page::Connection && (old != Some(&Page::Connection) || age >= 760.) {
            self.effects.ribbon.clear(window);
        }
        let nav_progress = if page != Page::Home && old.is_some_and(|prev| prev != &Page::Home) {
            1.
        } else {
            symmetric(age / 350.)
        };
        let mut root = col()
            .size_full()
            .bg(p.canvas)
            .overflow_hidden()
            .font_family(native::UI_FONT)
            .font_weight(FontWeight(p.weight))
            .text_color(p.text)
            .text_size(px(15.))
            .line_height(px(20.))
            .child(pages)
            .child(self.header(&page, nav_progress, window, cx));
        if self.effects.menu.as_ref().is_some_and(|menu| {
            menu.closing.is_some() && {
                let pose = menu.pose(&self.effects);
                pose.shape <= 0. && pose.opacity <= 0.
            }
        }) {
            self.effects.menu = None;
        }
        if let Some(menu) = &self.effects.menu {
            root = root
                .child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|panel, _, _, cx| {
                        panel.effects.close_menu();
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(self.menu(menu, window, cx).occlude());
        }
        let message = self.notice.as_ref().or(self.data.error.as_ref());
        if message != self.effects.toast.as_ref().map(|(msg, _)| msg) {
            self.effects.toast = message.map(|msg| (msg.clone(), Instant::now()));
        }
        let mut toast_motion = false;
        if let Some((message, start)) = &self.effects.toast {
            let age = ms(*start);
            if age < 3200. {
                let opacity = if self.effects.motion {
                    soft(age / 400.) * (1. - soft((age - 2850.) / 350.))
                } else {
                    1.
                };
                let y = if matches!(page, Page::Edit(_) | Page::Choose) {
                    76.
                } else {
                    16.
                };
                root = root.child(
                    div()
                        .absolute()
                        .bottom(px(y - 8. * (1. - opacity)))
                        .left(px(15.))
                        .right(px(15.))
                        .bg(p.text)
                        .text_color(p.canvas)
                        .rounded(px(12.))
                        .px(px(14.))
                        .py(px(10.))
                        .opacity(opacity)
                        .child(label(self.language.error(message).to_owned(), 13., 18.)),
                );
                toast_motion = true;
            }
        }
        if toast_motion
            || (self.effects.motion
                && (age < if complete { 760. } else { 350. }
                    || self.effects.switches.iter().any(|&time| ms(time) < 380.)
                    || self
                        .effects
                        .switch_press
                        .iter()
                        .any(|press| ms(press.2) < 150.)
                    || ms(self.effects.header_scroll.2) < 180.
                    || (page == Page::Home
                        && self
                            .effects
                            .home_reveal
                            .is_some_and(|start| ms(start) < 760.))
                    || self
                        .effects
                        .shortcut_copy
                        .iter()
                        .flatten()
                        .any(ShortcutTransition::animating)
                    || (page == Page::Home
                        && (self.update_status.busy()
                            || (self.recording.is_some()
                                && self.shortcut_phase == ShortcutPhase::Waiting)))
                    || ms(self.effects.selection) < 250.
                    || ms(self.effects.appeared) < 550.
                    || self.effects.menu.as_ref().is_some_and(|menu| {
                        menu.closing.is_some() || ms(menu.opened) < menu.open_ms()
                    })
                    || (page == Page::Choose && self.data.stage == "searching")))
            || (page == Page::Connection
                && result.is_none_or(|t| {
                    t < if self.data.stage == "pair_error" {
                        4650.
                    } else {
                        5480.
                    }
                })
                && (self.effects.motion || result.is_some()))
        {
            window.request_animation_frame();
        }
        root
    }
}
