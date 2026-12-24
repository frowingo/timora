use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window,
    assets::IconName,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        alert::Alert,
        button::{Button, ButtonVariant, ButtonVariants as _},
        empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
        notification::Notification,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::connections::{AddConnection, Connections, SavedConnection, open_form};

/// The sidebar listing connections and what they contain.
pub struct Explorer {
    connections: Entity<Connections>,
    _changes: Subscription,
}

impl Explorer {
    pub fn new(connections: Entity<Connections>, cx: &mut Context<Self>) -> Self {
        Self {
            _changes: cx.observe(&connections, |_, _, cx| cx.notify()),
            connections,
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h_9()
            .pl_3()
            .pr_1()
            .flex_shrink_0()
            .justify_between()
            .text_sm()
            .child("Connections")
            .child(
                Button::new("add-connection")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .accessibility_label("Add Connection…")
                    .tooltip_with_action("Add Connection…", &AddConnection, None)
                    .on_click(cx.listener(|this, _, window, cx| {
                        open_form(&this.connections, window, cx);
                    })),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Empty::new()
            .header(
                EmptyHeader::new()
                    .title(EmptyTitle::new().child("No connections"))
                    .description(
                        EmptyDescription::new().child("Servers you add will appear here."),
                    ),
            )
            .content(
                EmptyContent::new().child(
                    Button::new("add-first-connection")
                        .label("Add Connection…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            open_form(&this.connections, window, cx);
                        })),
                ),
            )
    }

    fn render_connection(&self, connection: &SavedConnection, cx: &App) -> impl IntoElement {
        let id = connection.id;
        let name = SharedString::from(&connection.name);
        let delete = {
            let connections = self.connections.clone();
            let connection = connection.clone();
            move |window: &mut Window, cx: &mut App| {
                confirm_delete(&connections, &connection, window, cx);
            }
        };
        h_flex()
            .id(format!("connection-{id}"))
            .role(gpui_kit::Role::ListItem)
            .aria_label(name.clone())
            .test_support()
            .pl_3()
            .pr_1()
            .py_1()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(div().truncate().child(name.clone()))
                    .when(connection.name != connection.host, |this| {
                        this.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(SharedString::from(&connection.host)),
                        )
                    }),
            )
            .child(
                Button::new(format!("connection-menu-{id}"))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .accessibility_label(format!("Commands for {name}"))
                    .dropdown_menu(move |menu, _, _| {
                        let delete = delete.clone();
                        menu.item(
                            PopupMenuItem::new("Delete…")
                                .danger()
                                .on_click(move |_, window, cx| delete(window, cx)),
                        )
                    }),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.connections.read(cx).list() {
            // Reading the file takes a moment. Saying "No connections" first
            // would be wrong for most starts.
            None => div().into_any_element(),
            Some([]) => self.render_empty(cx).into_any_element(),
            Some(connections) => v_flex()
                .id("connections")
                .role(gpui_kit::Role::List)
                .aria_label("Connections")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(
                    connections
                        .iter()
                        .map(|connection| self.render_connection(connection, cx)),
                )
                .into_any_element(),
        }
    }
}

/// Asks first, because the password cannot be brought back.
fn confirm_delete(
    connections: &Entity<Connections>,
    connection: &SavedConnection,
    window: &mut Window,
    cx: &mut App,
) {
    let connections = connections.clone();
    let id = connection.id;
    let title = SharedString::from(format!("Delete “{}”?", connection.name));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let connections = connections.clone();
        alert
            .title(title.clone())
            .description(
                "This also deletes its password from the system keychain. Nothing changes on \
                 the server.",
            )
            .show_cancel(true)
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let delete = connections.update(cx, |connections, cx| connections.delete(id, cx));
                window
                    .spawn(cx, async move |cx| {
                        if let Err(error) = delete.await {
                            let _ = cx.update(|window, cx| {
                                window.push_notification(
                                    Notification::error(error).title("Connection not deleted"),
                                    cx,
                                );
                            });
                        }
                    })
                    .detach();
                true
            })
    });
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notice = self.connections.read(cx).notice().cloned();
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .child(self.render_header(cx))
            .when_some(notice, |this, notice| {
                this.child(
                    div()
                        .id("connections-notice")
                        .test_support()
                        .px_2()
                        .pb_2()
                        .child(Alert::warning("alert", notice).on_close(cx.listener(
                            |this, _, _, cx| {
                                this.connections
                                    .update(cx, |connections, cx| connections.dismiss_notice(cx));
                            },
                        ))),
                )
            })
            .child(self.render_list(cx))
    }
}
