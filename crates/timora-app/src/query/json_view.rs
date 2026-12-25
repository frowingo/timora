//! Documents as formatted JSON, next to the table of them.

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _,
    Window,
    component::{
        ActiveTheme as _,
        input::{Editor, EditorState},
        v_flex,
    },
    div, relative,
};

use super::{
    highlight,
    kind::Kind,
    result::{Items, Part, json_list},
};

/// How much JSON to show, in bytes. Its lines are coloured one by one before the
/// first of them appears.
const LONGEST: usize = 4 * 1024 * 1024;

pub struct JsonView {
    editor: Entity<EditorState>,
    /// How many documents it shows or is about to show.
    documents: Option<usize>,
    /// Only the first ones, because all together are too long.
    cut_to: Option<usize>,
    work: Option<Task<()>>,
}

impl JsonView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false)
                .folding(false);
            editor.set_highlighter_factory(highlight::factory(Kind::Json, None), cx);
            editor
        });
        Self {
            editor,
            documents: None,
            cut_to: None,
            work: None,
        }
    }

    /// Whether these are more documents than it knows.
    pub fn is_behind(&self, documents: usize) -> bool {
        self.documents != Some(documents)
    }

    /// Writes the JSON in the background and then shows it.
    pub fn show(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        self.documents = Some(part.len());
        self.work = Some(cx.spawn_in(window, async move |this, cx| {
            let write = cx.background_spawn(async move { shortened(&part) });
            let (text, cut_to) = write.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.cut_to = cut_to;
                this.editor
                    .update(cx, |editor, cx| editor.set_value(text, window, cx));
                cx.notify();
            });
        }));
    }
}

/// The JSON of as many documents as fit, and how many that are if not all.
fn shortened(part: &Part) -> (String, Option<usize>) {
    let (mut length, mut shown) = (0, 0);
    let documents = part.documents().map(|document| document.to_pretty_json());
    let fitting = documents.take_while(|json| {
        length += json.len();
        let fits = length <= LONGEST || shown == 0;
        shown += usize::from(fits);
        fits
    });
    let text = json_list(fitting);
    (text, (shown < part.len()).then_some(shown))
}

impl Render for JsonView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = Editor::new(&self.editor)
            .aria_label("Documents as JSON")
            .readonly(true)
            .bordered(false)
            .p_0()
            .h(relative(1.))
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(cx.theme().mono_font_size);
        let note = self.cut_to.map(|shown| {
            SharedString::from(format!(
                "This shows only the first {}, because all of them are too long. Export to JSON \
                 to get the rest.",
                Items::Documents.count(shown)
            ))
        });
        v_flex()
            .size_full()
            .children(note.map(|note| {
                div()
                    .id("json-note")
                    .role(gpui_kit::Role::Status)
                    .aria_label(note.clone())
                    .test_support()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(note)
            }))
            .child(div().flex_1().min_h_0().child(editor))
    }
}
