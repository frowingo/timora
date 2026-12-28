#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod connections;
mod disk;
mod explorer;
mod files;
mod history;
mod icons;
mod keys;
mod query;
mod search;
mod settings;
#[cfg(test)]
mod testing;
mod theme;
mod workspace;

use std::{rc::Rc, sync::Arc};

use gpui_kit::{AppContext as _, TaskExt as _, WindowOptions, component::TitleBar, px, size};

use timora_core::DriverRuntime;
use timora_drivers::{CosmosDb, MongoDb, MySql, PostgreSql, SqlServer, Sqlite};

use crate::{
    connections::{ConnectionFile, Connections, Keychain},
    query::TabFolder,
    theme::ThemeChoice,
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
                    vec![
                        Arc::new(SqlServer),
                        Arc::new(MongoDb),
                        Arc::new(PostgreSql),
                        Arc::new(MySql),
                        Arc::new(Sqlite),
                        Arc::new(CosmosDb),
                    ],
                    cx,
                )
            });
            let options = WindowOptions {
                window_min_size: Some(size(px(720.), px(480.))),
                ..TitleBar::window_options()
            };
            let kept = cx.background_spawn(async {
                let theme = ThemeChoice::load(ThemeChoice::standard_path());
                (theme, TabFolder::open(TabFolder::standard_root()))
            });
            cx.spawn(async move |cx| {
                let (theme, tabs) = kept.await;
                let window = cx.update(|cx| {
                    theme::init(theme, cx);
                    commands::set_menus(cx);
                    gpui_kit::open_window(options, cx, move |window, cx| {
                        window.set_window_title("Timora");
                        cx.new(|cx| {
                            Workspace::new(connections, tabs, disk::data_folder(), window, cx)
                        })
                    })
                });
                window.await.map(|_| ())
            })
            .detach_and_log_err(cx);
        });
    Ok(())
}
