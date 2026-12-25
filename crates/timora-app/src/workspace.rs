use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window,
    component::{
        ActiveTheme as _, Root, Theme, TitleBar, WindowExt as _,
        button::ButtonVariant,
        resizable::{h_resizable, resizable_panel},
        status_bar::StatusBar,
        v_flex,
    },
    div, px,
};

use std::time::Duration;

use crate::{
    connections::{AddConnection, Connections, SavedConnection, open_form},
    explorer::{Browse, Explorer},
    query::{
        BeautifyJson, CancelQuery, CloseQuery, NewQuery, OpenFile, QueryPane, Restored, RunQuery,
        SaveQuery, SaveQueryAs, TabFolder,
    },
};

pub const KEY_CONTEXT: &str = "Workspace";
/// How long closing the window waits for the disk.
const PATIENCE: Duration = Duration::from_secs(3);

/// The main window: connections on the left, queries on the right.
///
/// It only arranges features. Their state and logic live in their own modules.
pub struct Workspace {
    connections: Entity<Connections>,
    explorer: Entity<Explorer>,
    queries: Entity<QueryPane>,
    /// Writes the tabs a last time before the window closes.
    closing: Option<Task<()>>,
    _subscriptions: [Subscription; 4],
}

impl Workspace {
    pub fn new(
        connections: Entity<Connections>,
        tabs: (TabFolder, Restored),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        let explorer = cx.new(|cx| Explorer::new(connections.clone(), cx));
        let queries = cx.new(|cx| QueryPane::new(connections.clone(), tabs, window, cx));
        let workspace = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            workspace
                .update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        Self {
            connections,
            closing: None,
            _subscriptions: [
                cx.observe_window_appearance(window, |_, window, cx| {
                    Theme::sync_system_appearance(Some(window), cx);
                }),
                // The status bar says what is connected.
                cx.observe(&explorer, |_, _, cx| cx.notify()),
                cx.observe(&queries, |_, _, cx| cx.notify()),
                cx.subscribe_in(&explorer, window, |this, _, event: &Browse, window, cx| {
                    this.queries
                        .update(cx, |queries, cx| queries.browse(event, window, cx));
                }),
            ],
            explorer,
            queries,
        }
    }

    /// Closes the window, which quits the app. What was open comes back at the
    /// next start, so there is nothing to ask.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    /// Whether the open tabs are on disk. Otherwise this writes them first and
    /// closes the window then.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing.is_some() {
            return false;
        }
        let Some(save) = self.queries.update(cx, |pane, cx| pane.save_tabs(cx)) else {
            self.queries.update(cx, |pane, cx| pane.cancel_all(cx));
            return true;
        };
        self.closing = Some(cx.spawn_in(window, async move |this, cx| {
            let too_long = cx.background_executor().timer(PATIENCE);
            let saved = tokio::select! {
                saved = save => saved,
                () = too_long => Err("The disk did not answer in time.".into()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.closing = None;
                match saved {
                    Err(error) if this.queries.read(cx).has_unsaved_text(cx) => {
                        ask_to_quit(error, window, cx);
                    }
                    _ => {
                        this.queries.update(cx, |pane, cx| pane.cancel_all(cx));
                        window.remove_window();
                    }
                }
            });
        }));
        false
    }

    /// The names of the connections that the explorer or a query has open. An
    /// open session keeps the name it had if its connection now leads elsewhere.
    fn connected(&self, cx: &App) -> Vec<SharedString> {
        let explorer = self.explorer.read(cx).connected(cx);
        let queries = self.queries.read(cx).connected(cx);
        let mut open: Vec<&SavedConnection> = Vec::new();
        for connection in explorer.chain(queries) {
            if !open
                .iter()
                .any(|known| known.id == connection.id && known.leads_to_same_place(connection))
            {
                open.push(connection);
            }
        }
        open.iter()
            .map(|connection| SharedString::from(&connection.name))
            .collect()
    }
}

/// Only if the open tabs could not be kept.
fn ask_to_quit(error: SharedString, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title("Quit and lose the open tabs?")
            .description(format!(
                "Timora couldn’t keep them for the next start. {error} Cancel to save what you \
                 need to a file."
            ))
            .show_cancel(true)
            .ok_text("Quit")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(|_, window, _| {
                window.remove_window();
                true
            })
    });
}

/// Closes every window. The app ends with the last one, see `main`.
pub fn quit(cx: &mut App) {
    let mut found = false;
    for window in cx.windows() {
        // Fails for a window that is already gone, or of another kind.
        let closed = window.downcast::<Root>().map(|window| {
            window.update(cx, |root, window, cx| {
                let view = root.view().clone().downcast::<Workspace>().ok()?;
                // `root` is in use, and closing needs it.
                window.defer(cx, move |window, cx| {
                    view.update(cx, |workspace, cx| workspace.close(window, cx));
                });
                Some(())
            })
        });
        found |= matches!(closed, Some(Ok(Some(()))));
    }
    if !found {
        cx.quit();
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match self.connected(cx).as_slice() {
            [] => SharedString::from("Not connected"),
            [name] => format!("Connected to {name}").into(),
            names => format!("Connected to {} servers", names.len()).into(),
        };
        v_flex()
            .id("workspace")
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context(KEY_CONTEXT)
            // Handled here rather than in the pane so that the commands work
            // wherever the focus is.
            .on_action(cx.listener(|this, _: &NewQuery, window, cx| {
                this.queries.update(cx, |pane, cx| pane.open(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CloseQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.close_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.open_files(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SaveQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.save_active(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &SaveQueryAs, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.save_active(true, window, cx));
            }))
            .on_action(cx.listener(|this, _: &BeautifyJson, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.beautify_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.run_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CancelQuery, _, cx| {
                this.queries.update(cx, |pane, cx| pane.cancel_active(cx));
            }))
            .on_action(cx.listener(|this, _: &AddConnection, window, cx| {
                open_form(&this.connections, None, window, cx);
            }))
            .child(
                TitleBar::new()
                    // Linux only. The other systems ask `on_window_should_close`.
                    .on_close_window(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .child(div().text_sm().child("Timora")),
            )
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("workspace-panels")
                        .child(
                            resizable_panel()
                                .size(px(260.))
                                .size_range(px(180.)..px(480.))
                                .child(self.explorer.clone()),
                        )
                        .child(resizable_panel().child(self.queries.clone())),
                ),
            )
            .child(StatusBar::new().left(status))
    }
}
