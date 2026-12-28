//! The choice of a container, for a database whose queries do not name the one they are
//! for.

use gpui_kit::{
    App, Context, Entity, IntoElement, SharedString, Styled as _,
    component::{
        ActiveTheme as _, Disableable as _,
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    },
};
use timora_core::{Answer, DriverError, RequestHandle, RequestId};

use super::tab::{QueryTab, Target, choice, picker, scrolling};
use crate::icons;

/// The containers of a database. Asked for once, and again if the user wants to.
pub(super) struct Containers {
    database: SharedString,
    /// Until the answer is there. Dropping it cancels the request.
    request: Option<RequestHandle>,
    names: Vec<SharedString>,
}

impl Containers {
    pub(super) fn is_loading(&self) -> bool {
        self.request.is_some()
    }
}

impl QueryTab {
    pub(super) fn needs_container(&self, cx: &App) -> bool {
        self.target.as_ref().is_some_and(|target| {
            let connections = self.connections.read(cx);
            let can = connections.capabilities(target.connection.kind);
            can.is_some_and(|can| can.queries_one_table)
        })
    }

    /// Loads the containers of the chosen database, if nothing else is going on.
    pub(super) fn list_containers(&mut self, cx: &mut Context<Self>) {
        if self.is_running() || !self.needs_container(cx) {
            return;
        }
        let database = self
            .target
            .as_ref()
            .and_then(|target| target.database.clone());
        let known = self.containers.as_ref().map(|known| &known.database);
        let session = self.link.as_ref().filter(|link| link.connected);
        let session = session.and_then(|link| link.session.as_ref());
        if let (Some(database), Some(session)) = (database, session)
            && known != Some(&database)
        {
            self.containers = Some(Containers {
                request: Some(session.list_tables(database.to_string())),
                database,
                names: Vec::new(),
            });
            cx.notify();
        }
    }

    /// Takes the answer if it is the one it waits for.
    pub(super) fn receive_containers(
        &mut self,
        request: RequestId,
        result: &Result<Answer, DriverError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(containers) = &mut self.containers else {
            return false;
        };
        let answers = |waiting: &mut RequestHandle| waiting.id() == request;
        if containers.request.take_if(answers).is_none() {
            return false;
        }
        // Without a list the menu offers to try again.
        if let Ok(Answer::Tables(tables)) = result {
            let names = tables.iter().map(|table| SharedString::from(&table.name));
            containers.names = names.collect();
        }
        if let (Some(target), [only]) = (&mut self.target, containers.names.as_slice())
            && target.table.is_none()
        {
            target.table = Some(only.clone());
        }
        cx.notify();
        true
    }

    pub(super) fn render_container_menu(
        &self,
        target: &Target,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = target.table.clone();
        let label = label.unwrap_or_else(|| "Choose container".into());
        let tab = cx.weak_entity();
        picker("choose-container", "Container", label)
            .icon(icons::container().text_color(cx.theme().muted_foreground))
            .disabled(self.is_running())
            .dropdown_menu(move |menu, _, cx| match tab.upgrade() {
                Some(tab) => container_menu(menu, &tab, cx),
                None => menu,
            })
    }
}

fn container_menu(menu: PopupMenu, tab: &Entity<QueryTab>, cx: &App) -> PopupMenu {
    let this = tab.read(cx);
    let Some(target) = &this.target else {
        return menu;
    };
    let note =
        |menu: PopupMenu, text: &'static str| menu.item(PopupMenuItem::new(text).disabled(true));
    let known = this.containers.as_ref();
    match known.filter(|known| Some(&known.database) == target.database.as_ref()) {
        _ if target.database.is_none() => note(menu, "Choose a database first"),
        Some(known) if known.is_loading() => note(menu, "Loading containers"),
        Some(known) if !known.names.is_empty() => {
            known.names.iter().fold(scrolling(menu), |menu, name| {
                let chosen = name.clone();
                menu.item(choice(
                    tab.downgrade(),
                    name.clone(),
                    target.table.as_ref() == Some(name),
                    move |tab, _, cx| {
                        if let Some(target) = &mut tab.target {
                            target.table = Some(chosen.clone());
                        }
                        cx.notify();
                    },
                ))
            })
        }
        _ if this.link.is_none() => menu.item(choice(
            tab.downgrade(),
            "Connect to list containers".into(),
            false,
            |tab, window, cx| {
                if tab.link.is_none() {
                    tab.containers = None;
                    tab.connect(None, window, cx);
                }
            },
        )),
        Some(_) => menu.item(choice(
            tab.downgrade(),
            "Load containers again".into(),
            false,
            |tab, _, cx| {
                tab.containers = None;
                tab.list_containers(cx);
            },
        )),
        None => note(menu, "Loading containers"),
    }
}
