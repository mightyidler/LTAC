//! Open and close a GPUI window without registering hotkeys, starting services or contacting TVs.
use gpui::{AppContext, Bounds, WindowBounds, WindowOptions, div, prelude::*, px, size};
use gpui_component::{Root, Theme, ThemeMode};

struct Frame;
impl Render for Frame {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child("LTAC")
    }
}

fn main() {
    gpui_platform::application().run(|cx| {
        gpui_component::init(cx);
        let bounds = Bounds::centered(None, size(px(375.), px(500.)), cx);
        cx.spawn(async move |cx| {
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        titlebar: None,
                        is_resizable: false,
                        ..Default::default()
                    },
                    |window, cx| {
                        window.set_window_title("LTAC");
                        let frame = cx.new(|_| Frame);
                        cx.new(|cx| Root::new(frame, window, cx))
                    },
                )
                .await
                .expect("open GPUI window");
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                handle
                    .update(cx, |_, window, cx| {
                        let size = window.viewport_size();
                        assert!(
                            (size.width - px(375.)).abs() <= px(1.)
                                && (size.height - px(500.)).abs() <= px(1.)
                        );
                        println!("GPUI viewport {size:?}, scale {}", window.scale_factor());
                        Theme::change(mode, Some(window), cx);
                    })
                    .expect("live window");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
