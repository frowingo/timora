use gpui_kit::{
    Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
    component::{
        ActiveTheme as _,
        empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle},
        h_flex, v_flex,
    },
};

/// The sidebar listing connections and what they contain.
pub struct Explorer;

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .child(
                h_flex()
                    .h_9()
                    .px_3()
                    .flex_shrink_0()
                    .text_sm()
                    .child("Connections"),
            )
            .child(
                Empty::new().header(
                    EmptyHeader::new()
                        .title(EmptyTitle::new().child("No connections"))
                        .description(
                            EmptyDescription::new().child("Servers you add will appear here."),
                        ),
                ),
            )
    }
}
