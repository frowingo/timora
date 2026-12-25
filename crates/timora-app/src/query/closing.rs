//! Closes tabs, and asks before text is lost.

use gpui_kit::{
    Context, ParentElement as _, Window,
    component::{
        WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
    },
};

use super::{QueryPane, TabView};

impl QueryPane {
    /// Closes a tab, and asks first if it has text or rows that are not saved.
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
        let Some(index) = self.position(number, cx) else {
            return;
        };
        let tab = self.tabs[index].view.clone();
        if !tab.has_unsaved_work(cx) {
            self.close(number, window, cx);
            return;
        }
        // To see what the question is about.
        self.activate(index, window, cx);
        let pane = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let lost = match &tab {
                TabView::Table(_) => {
                    "Its changed rows are not in the database and will be lost if you don’t save \
                     them."
                }
                TabView::Query(tab) if tab.read(cx).has_file() => {
                    "Its changes are not in the file and will be lost if you don’t save them."
                }
                TabView::Query(_) => {
                    "Its text is in no file and will be lost if you don’t save it."
                }
            };
            let running = match tab.is_running(cx) {
                true => " What is still running in it will be cancelled.",
                false => "",
            };
            let on_click = |save: bool| {
                let pane = pane.clone();
                move |_: &_, window: &mut Window, cx: &mut _| {
                    window.close_dialog(cx);
                    // Fails only when the window is closing.
                    let _ = pane.update(cx, |pane: &mut QueryPane, cx| match save {
                        true => pane.save_and_close(number, window, cx),
                        false => pane.close(number, window, cx),
                    });
                }
            };
            alert
                .title(format!("Save “{}” before closing?", tab.title(cx)))
                .description(format!("{lost}{running}"))
                .footer(
                    // The first in the tab order has the focus, and Enter must not
                    // lose the text.
                    DialogFooter::new()
                        .child(
                            Button::new("dont-save")
                                .danger()
                                .label("Don’t Save")
                                .tab_index(1)
                                .on_click(on_click(false)),
                        )
                        .child(
                            Button::new("cancel")
                                .outline()
                                .label("Cancel")
                                .tab_index(1)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("save-and-close")
                                .primary()
                                .label("Save")
                                .on_click(on_click(true)),
                        ),
                )
        });
    }

    /// The tab stays if it was not saved.
    fn save_and_close(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(number, cx) else {
            return;
        };
        let tab = self.tabs[index].view.clone();
        let saved = match tab {
            TabView::Query(tab) => tab.update(cx, |tab, cx| tab.save(false, window, cx)),
            TabView::Table(tab) => tab.update(cx, |tab, cx| tab.save(window, cx)),
        };
        cx.spawn_in(window, async move |this, cx| {
            if saved.await {
                let _ = this.update_in(cx, |this, window, cx| this.close(number, window, cx));
            }
        })
        .detach();
    }
}
