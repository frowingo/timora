//! How the last run of the active tab went, for the status bar.

use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window,
    component::{Sizable as _, h_flex, spinner::Spinner},
    div,
    prelude::FluentBuilder as _,
};

use super::output::Output;

/// A view of its own, so that a running clock draws nothing else.
#[derive(Default)]
pub struct RunStatus {
    output: Option<(Entity<Output>, Subscription)>,
}

impl RunStatus {
    pub fn follow(&mut self, output: Option<Entity<Output>>, cx: &mut Context<Self>) {
        let known = self.output.as_ref().map(|(known, _)| known);
        if known == output.as_ref() {
            return;
        }
        self.output = output.map(|output| {
            let changes = cx.observe(&output, |_, _, cx| cx.notify());
            (output, changes)
        });
        cx.notify();
    }
}

impl Render for RunStatus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let output = self.output.as_ref().map(|(output, _)| output.read(cx));
        let running = output.is_some_and(Output::is_running);
        let summary = output.and_then(|output| output.summary(cx));
        div().children(summary.map(|summary| {
            h_flex()
                .id("query-status")
                .role(gpui_kit::Role::Status)
                .aria_label(summary.join(" · "))
                .test_support()
                .gap_4()
                .when(running, |this| this.child(Spinner::new().xsmall()))
                .children(summary)
        }))
    }
}
