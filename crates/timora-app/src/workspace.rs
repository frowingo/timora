use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Theme, TitleBar,
        resizable::{h_resizable, resizable_panel},
        status_bar::StatusBar,
        v_flex,
    },
    div, px,
};

use crate::{
    connections::{AddConnection, Connections, open_form},
    explorer::Explorer,
    query::{CloseQuery, NewQuery, QueryPane},
};

/// The main window: connections on the left, queries on the right.
///
/// It only arranges features. Their state and logic live in their own modules.
pub struct Workspace {
    connections: Entity<Connections>,
    explorer: Entity<Explorer>,
    queries: Entity<QueryPane>,
    _subscriptions: [Subscription; 2],
}

impl Workspace {
    pub fn new(
        connections: Entity<Connections>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        let explorer = cx.new(|cx| Explorer::new(connections.clone(), cx));
        Self {
            connections,
            queries: cx.new(|cx| QueryPane::new(window, cx)),
            _subscriptions: [
                cx.observe_window_appearance(window, |_, window, cx| {
                    Theme::sync_system_appearance(Some(window), cx);
                }),
                // The status bar says what is connected.
                cx.observe(&explorer, |_, _, cx| cx.notify()),
            ],
            explorer,
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match self.explorer.read(cx).connected(cx).as_slice() {
            [] => SharedString::from("Not connected"),
            [name] => format!("Connected to {name}").into(),
            names => format!("Connected to {} servers", names.len()).into(),
        };
        v_flex()
            .id("workspace")
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            // Handled here rather than in the pane so that the commands work
            // wherever the focus is.
            .on_action(cx.listener(|this, _: &NewQuery, window, cx| {
                this.queries.update(cx, |pane, cx| pane.open(window, cx));
            }))
            .on_action(cx.listener(|this, _: &CloseQuery, window, cx| {
                this.queries
                    .update(cx, |pane, cx| pane.close_active(window, cx));
            }))
            .on_action(cx.listener(|this, _: &AddConnection, window, cx| {
                open_form(&this.connections, window, cx);
            }))
            .child(TitleBar::new().child(div().text_sm().child("Timora")))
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
