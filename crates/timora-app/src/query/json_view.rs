//! Documents as formatted JSON, next to the table of them.

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _,
        input::{Editor, EditorState},
        v_flex,
    },
    div, relative,
};

use super::{
    folding, highlight,
    kind::Kind,
    result::{Items, Part, json_list},
};

/// How much JSON to show, in bytes. Its lines are coloured one by one before the
/// first of them appears.
const LONGEST: usize = 4 * 1024 * 1024;

/// What is shown if that is not everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// The first documents.
    Documents(usize),
    /// The start of the first one.
    Start,
}

pub struct JsonView {
    editor: Entity<EditorState>,
    /// How many documents it shows or is about to show.
    documents: Option<usize>,
    /// Only the first ones, because all together are too long.
    cut_to: Option<Shown>,
    work: Option<Task<()>>,
    _search: Subscription,
}

impl JsonView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false);
            folding::show_dots(&mut editor, cx);
            editor.set_highlighter_factory(highlight::factory(Kind::Json, None), cx);
            editor
        });
        Self {
            _search: folding::open_matches(&editor, cx),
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

/// The JSON of as many documents as fit, and what that is if not all.
fn shortened(part: &Part) -> (String, Option<Shown>) {
    let (mut length, mut shown) = (0, 0);
    let documents = part.documents().map(|document| document.to_pretty_json());
    let fitting = documents.take_while(|json| {
        length += json.len();
        let fits = length <= LONGEST || shown == 0;
        shown += usize::from(fits);
        fits
    });
    let mut text = json_list(fitting);
    // One document can have a million lines, and the editor would stop everything.
    if shown == 1 && text.len() > LONGEST {
        let end = text.floor_char_boundary(LONGEST);
        text.truncate(text[..end].rfind('\n').unwrap_or(end));
        return (text, Some(Shown::Start));
    }
    let shown = (shown < part.len()).then_some(Shown::Documents(shown));
    (text, shown)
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
            SharedString::from(match shown {
                Shown::Documents(shown) => format!(
                    "This shows only the first {}, because all of them are too long. Export to \
                     JSON to get the rest.",
                    Items::Documents.count(shown)
                ),
                Shown::Start => "This shows only the start of the first document, because it is \
                                 too long. Export to JSON to get the rest."
                    .into(),
            })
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

#[cfg(test)]
mod tests {
    use timora_core::{Document, Value};

    use super::*;
    use crate::query::result::ResultTable;

    #[test]
    fn a_document_that_is_too_long_ends_after_a_whole_line() {
        let shown = |lengths: &[usize]| {
            let mut table = ResultTable::documents();
            let documents = lengths.iter().map(|length| Document {
                fields: vec![(
                    "a".into(),
                    Value::Array(vec![Value::Text("ç".into()); *length]),
                )],
            });
            table.add_documents(documents.collect());
            shortened(&table.part(None, None))
        };
        let lines = LONGEST / 10;
        let (text, cut_to) = shown(&[lines, 1]);
        assert_eq!(cut_to, Some(Shown::Start));
        assert!(text.len() <= LONGEST && text.ends_with("\"ç\","));
        assert_eq!(shown(&[1, lines]).1, Some(Shown::Documents(1)));
        assert_eq!(shown(&[1, 1]).1, None);
    }
}
