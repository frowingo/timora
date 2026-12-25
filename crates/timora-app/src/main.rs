#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod connections;
mod explorer;
mod icons;
mod query;
#[cfg(test)]
mod testing;
mod workspace;

use std::{rc::Rc, sync::Arc};

use gpui_kit::{AppContext as _, TaskExt as _, WindowOptions, component::TitleBar, px, size};

use timora_core::DriverRuntime;
use timora_drivers::{MongoDb, SqlServer};

use crate::{
    connections::{ConnectionFile, Connections, Keychain},
    query::TabFolder,
    workspace::Workspace,
};

fn main() -> std::io::Result<()> {
    let runtime = DriverRuntime::new()?;
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            commands::init(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);

            let connections = cx.new(|cx| {
                Connections::new(
                    ConnectionFile::in_config_folder(),
                    Rc::new(Keychain),
                    runtime,
                    vec![Arc::new(SqlServer), Arc::new(MongoDb)],
                    cx,
                )
            });
            let options = WindowOptions {
                window_min_size: Some(size(px(720.), px(480.))),
                ..TitleBar::window_options()
            };
            let tabs = cx.background_spawn(async { TabFolder::open(TabFolder::standard_root()) });
            cx.spawn(async move |cx| {
                let tabs = tabs.await;
                let window = cx.update(|cx| {
                    gpui_kit::open_window(options, cx, move |window, cx| {
                        window.set_window_title("Timora");
                        cx.new(|cx| Workspace::new(connections, tabs, window, cx))
                    })
                });
                window.await.map(|_| ())
            })
            .detach_and_log_err(cx);
        });
    Ok(())
}
