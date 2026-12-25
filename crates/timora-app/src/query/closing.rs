//! Asks before the text of a query is lost.

use gpui_kit::{
    App, Context, Entity, SharedString, Window,
    component::{WindowExt as _, button::ButtonVariant},
};

use super::{QueryPane, QueryTab};

impl QueryPane {
    /// Closes a tab, and asks first if it has text.
    pub(super) fn ask_to_close(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The answer to another question comes first.
        if window.has_active_dialog(cx) {
            return;
        }
        let tabs = self.tabs.iter().map(|tab| &tab.view);
        let Some(tab) = tabs.clone().find(|tab| tab.read(cx).number() == number) else {
            return;
        };
        if !tab.read(cx).has_text(cx) {
            self.close(number, window, cx);
            return;
        }
        let title = SharedString::from(format!("Close “{}”?", tab.read(cx).title()));
        let (tab, pane) = (tab.clone(), cx.entity());
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let pane = pane.clone();
            let running = match tab.read(cx).is_running() {
                true => " What is still running in it will be cancelled.",
                false => "",
            };
            alert
                .title(title.clone())
                .description(format!("Its text is not saved and will be lost.{running}"))
                .show_cancel(true)
                .ok_text("Close")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    pane.update(cx, |pane, cx| pane.close(number, window, cx));
                    true
                })
        });
    }

    /// What closing every tab loses, or `None` if no tab has text.
    pub fn loses(&self, cx: &App) -> Option<String> {
        let tabs = || self.tabs.iter().map(|tab| tab.view.read(cx));
        let with_text: Vec<&QueryTab> = tabs().filter(|tab| tab.has_text(cx)).collect();
        let texts = match with_text.as_slice() {
            [] => return None,
            [tab] => format!("The text of “{}”", tab.title()),
            several => format!("The text of {} queries", several.len()),
        };
        let running = match tabs().any(QueryTab::is_running) {
            true => " What is still running will be cancelled.",
            false => "",
        };
        Some(format!("{texts} is not saved and will be lost.{running}"))
    }
}

/// Asks once for all tabs whether to quit. `quit` runs if the user agrees.
pub fn ask_to_quit(
    queries: &Entity<QueryPane>,
    window: &mut Window,
    cx: &mut App,
    quit: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui_kit::component::dialog::DialogId {
    let queries = queries.clone();
    let quit = std::rc::Rc::new(quit);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let quit = quit.clone();
        alert
            .title("Quit Timora?")
            .description(queries.read(cx).loses(cx).unwrap_or_default())
            .show_cancel(true)
            .ok_text("Quit")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                quit(window, cx);
                true
            })
    })
}
