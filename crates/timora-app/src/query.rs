use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, actions,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Editor, EditorState},
        resizable::{resizable_panel, v_resizable},
        tab::{Tab, TabBar},
        v_flex,
    },
    div, px, relative,
};

actions!(query, [NewQuery, CloseQuery]);

/// Open queries: a tab bar, the active editor and its output.
///
/// There is always at least one tab, so `active` is always a valid index.
pub struct QueryPane {
    tabs: Vec<QueryTab>,
    active: usize,
    opened: usize,
    output: Output,
}

struct QueryTab {
    /// Never reused, so it identifies the tab after others are closed.
    number: usize,
    editor: Entity<EditorState>,
}

impl QueryTab {
    fn title(&self) -> SharedString {
        format!("Query {}", self.number).into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Results,
    Messages,
}

impl Output {
    const ALL: [Self; 2] = [Self::Results, Self::Messages];

    fn title(self) -> &'static str {
        match self {
            Self::Results => "Results",
            Self::Messages => "Messages",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Results => "Run a query to see its results.",
            Self::Messages => "Server messages will appear here.",
        }
    }
}

impl QueryPane {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut pane = Self {
            tabs: Vec::new(),
            active: 0,
            opened: 0,
            output: Output::Results,
        };
        pane.open(window, cx);
        pane
    }

    /// Opens an empty query in a new tab and focuses it.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.opened += 1;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
        });
        self.tabs.push(QueryTab {
            number: self.opened,
            editor,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(self.tabs[self.active].number, window, cx);
    }

    fn close(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.number == number) else {
            return;
        };
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.open(window, cx);
            return;
        }
        let active = active_after_close(self.active, index, self.tabs.len());
        self.activate(active, window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        self.tabs[index].editor.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        TabBar::new("query-tabs")
            .selected_index(self.active)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                this.activate(*index, window, cx);
            }))
            .children(self.tabs.iter().map(|tab| {
                let number = tab.number;
                Tab::new().label(tab.title()).suffix(
                    Button::new(("close-query", number))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .accessibility_label(format!("Close {}", tab.title()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(number, window, cx);
                        })),
                )
            }))
            .suffix(
                Button::new("new-query")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .accessibility_label("New Query")
                    .tooltip_with_action("New Query", &NewQuery, None)
                    .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
            )
    }

    /// Run and Cancel stay disabled until queries can run (phase 1).
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h_9()
            .px_2()
            .gap_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("run-query")
                    .ghost()
                    .small()
                    .icon(IconName::Play)
                    .label("Run")
                    .disabled(true),
            )
            .child(
                Button::new("cancel-query")
                    .ghost()
                    .small()
                    .icon(IconName::Square)
                    .label("Cancel")
                    .disabled(true),
            )
    }

    fn render_output(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = Output::ALL.iter().position(|tab| *tab == self.output);
        v_flex()
            .size_full()
            .child(
                TabBar::new("output-tabs")
                    .underline()
                    .small()
                    .px_2()
                    .selected_index(selected.unwrap_or_default())
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.output = Output::ALL[*index];
                        cx.notify();
                    }))
                    .children(Output::ALL.map(|tab| Tab::new().label(tab.title()))),
            )
            .child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.output.placeholder()),
            )
    }
}

impl Render for QueryPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = &self.tabs[self.active];
        v_flex()
            .size_full()
            .min_w_0()
            .child(self.render_tabs(cx))
            .child(self.render_toolbar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    v_resizable("query-panels")
                        .child(
                            resizable_panel().size_range(px(80.)..px(4000.)).child(
                                Editor::new(&tab.editor)
                                    .aria_label(tab.title())
                                    .bordered(false)
                                    .p_0()
                                    .h(relative(1.))
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(cx.theme().mono_font_size),
                            ),
                        )
                        .child(
                            resizable_panel()
                                .size(px(240.))
                                .size_range(px(80.)..px(4000.))
                                .child(self.render_output(cx)),
                        ),
                ),
            )
    }
}

/// The tab to show after the one at `closed` was removed, leaving `remaining`.
///
/// Keeps the same tab active when possible. When the active tab itself was
/// closed, its right neighbour takes over, or the last tab if there is none.
fn active_after_close(active: usize, closed: usize, remaining: usize) -> usize {
    let shifted = if closed < active { active - 1 } else { active };
    shifted.min(remaining - 1)
}

#[cfg(test)]
mod tests;
