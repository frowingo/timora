//! What is shown while no tab is open.

use gpui_kit::{
    Action, AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{
        button::{Button, ButtonVariants as _},
        h_flex,
        kbd::Kbd,
        v_flex,
    },
    div,
};

use super::{NewQuery, OpenFile, QueryPane};
use crate::{
    connections::{AddConnection, open_form},
    icons, theme,
};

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
                            "start-connection",
                            "Add connection…",
                            &AddConnection,
                            window,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            open_form(&this.connections, None, window, cx);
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
                .child(keys(action, window)),
        )
}

/// The shortcut with one box for each key.
fn keys(action: &dyn Action, window: &Window) -> AnyElement {
    let Some(binding) = window.highest_precedence_binding_for_action(action) else {
        return div().into_any_element();
    };
    let Some(key) = binding.keystrokes().first() else {
        return div().into_any_element();
    };
    let text = Kbd::format(&gpui_kit::Keystroke {
        modifiers: *key.modifiers(),
        key: key.key().into(),
        key_char: None,
    });
    // `⇧⌘N` on macOS, `Ctrl+Shift+N` elsewhere.
    let keys: Vec<String> = match text.contains('+') {
        true => text.split('+').map(str::to_owned).collect(),
        false => text.chars().map(String::from).collect(),
    };
    h_flex()
        .gap_1()
        .children(keys.into_iter().map(Kbd::label))
        .into_any_element()
}
