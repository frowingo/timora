#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod explorer;
mod query;
mod workspace;

use gpui_kit::{AppContext as _, TaskExt as _, WindowOptions, component::TitleBar, px, size};

use crate::workspace::Workspace;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            commands::init(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);

            let options = WindowOptions {
                window_min_size: Some(size(px(720.), px(480.))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Timora");
                cx.new(|cx| Workspace::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
