//! What is shown while no tab is open.

use gpui_kit::{
    Action, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{
        button::{Button, ButtonVariants as _},
        h_flex, v_flex,
    },
};

use super::{NewQuery, OpenFile, QueryPane};
use crate::{connections::AddConnection, icons, keys, theme, workspace::Search};

impl QueryPane {
    pub(super) fn render_start(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        v_flex()
            .id("start")
            .role(gpui_kit::Role::Group)
            .aria_label("Start")
            .test_support()
            // Shortcuts need something that has the focus.
            .track_focus(&self.start_focus)
            .size_full()
            .items_center()
            .justify_center()
            .gap_8()
            .overflow_hidden()
            .child(
                icons::watermark()
                    .size_64()
                    .text_color(theme::colors(cx).watermark),
            )
            .child(
                v_flex()
                    .w_80()
                    .child(
                        command("start-query", "New query", &NewQuery, window)
                            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
                    )
                    .child(
                        command("start-open", "Open file…", &OpenFile, window).on_click(
                            cx.listener(|this, _, window, cx| this.open_files(window, cx)),
                        ),
                    )
                    .child(
                        command(
                            "start-search",
                            "Search tables and commands",
                            &Search,
                            window,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            // The window opens it, and gets what the focus gets.
                            this.start_focus.focus(window, cx);
                            window.dispatch_action(Box::new(Search), cx);
                        })),
                    )
                    .child(
                        command(
                            "start-connection",
                            "Add connection…",
                            &AddConnection,
                            window,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_focus.focus(window, cx);
                            window.dispatch_action(Box::new(AddConnection), cx);
                        })),
                    ),
            )
    }
}

fn command(id: &'static str, label: &'static str, action: &dyn Action, window: &Window) -> Button {
    Button::new(id)
        .ghost()
        .w_full()
        .h_9()
        .accessibility_label(label)
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .child(label)
                .children(keys::boxes(action, window)),
        )
}
