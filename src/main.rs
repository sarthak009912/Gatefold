#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod atmosphere;
mod audio;
mod controls;
mod innertube;
mod lyrics;
mod model;
mod scrubber;
mod search;
mod shell;
mod stage;
mod theme;

use gpui_kit::*;
// This feature-only dependency enables X11 in Kit's re-exported platform.
#[cfg(target_os = "linux")]
use gpui_platform as _;
use shell::Shell;

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        cx.set_global(theme::Theme::default());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let frame = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(frame)),
            titlebar: Some(TitlebarOptions {
                title: Some("Gatefold".into()),
                #[cfg(target_os = "windows")]
                appears_transparent: true,
                ..Default::default()
            }),
            window_min_size: Some(size(px(960.), px(640.))),
            #[cfg(target_os = "windows")]
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            #[cfg(not(target_os = "windows"))]
            window_background: WindowBackgroundAppearance::Opaque,
            #[cfg(target_os = "linux")]
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| Shell::new(window, cx))
        })
        .detach_and_log_err(cx);
    });
}
