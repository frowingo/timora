//! Offers the names of tables and columns while the user writes a query.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use gpui_kit::{
    App, AppContext as _, Entity, Result, Task, WeakEntity, Window,
    component::input::{CompletionProvider, Rope, RopeExt as _, highlight_contains},
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, Range, TextEdit,
};
use timora_core::{Driver, WantedNames};
use tokio::sync::Notify;

use super::tab::QueryTab;
use crate::explorer::{Explorer, KnownName};

/// A longer text takes too long to read after every letter.
const LONGEST: usize = 1024 * 1024;

/// The most names shown at once. Typing more is faster than scrolling further.
const LIMIT: usize = 100;

pub fn offer_names(tab: &Entity<QueryTab>, explorer: WeakEntity<Explorer>, cx: &mut App) {
    let names = Rc::new(KnownNames {
        tab: tab.downgrade(),
        explorer,
    });
    let editor = tab.read(cx).editor.clone();
    editor.update(cx, |editor, _| {
        let lsp = editor.lsp_mut();
        lsp.completion_provider = Some(names);
        lsp.set_completion_highlighter(Rc::new(highlight_contains));
        // Names of columns next to their types.
        lsp.completion_menu.max_width = gpui_kit::px(480.);
    });
}

struct KnownNames {
    tab: WeakEntity<QueryTab>,
    explorer: WeakEntity<Explorer>,
}

fn nothing() -> CompletionResponse {
    CompletionResponse::Array(Vec::new())
}

impl CompletionProvider for KnownNames {
    fn completions(
        &self,
        text: &Rope,
        cursor: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let tab = self.tab.upgrade().map(|tab| tab.read(cx));
        let about = tab.and_then(|tab| tab.names_for(cx));
        let Some((driver, connection, database)) = about.filter(|_| text.len() <= LONGEST) else {
            return Task::ready(Ok(nothing()));
        };
        let text = text.clone();
        let explorer = self.explorer.clone();
        cx.spawn(async move |cx| {
            let reading = {
                let (driver, text) = (Arc::clone(&driver), text.clone());
                cx.background_spawn(async move { driver.names_at(&text.to_string(), cursor) })
            };
            let Some(wanted) = reading.await else {
                return Ok(nothing());
            };
            let changed = Rc::new(Notify::new());
            let _changes = cx.update(|cx| {
                let changed = Rc::clone(&changed);
                let explorer = explorer.upgrade()?;
                Some(cx.observe(&explorer, move |_, _| changed.notify_one()))
            });
            // The editor drops this task when the user goes on.
            let known = loop {
                let known = explorer.update(cx, |explorer, cx| {
                    explorer.names(&connection, database.as_deref(), &wanted.names, cx)
                })?;
                match known {
                    Some(known) => break known,
                    None => changed.notified().await,
                }
            };
            let fitting = cx.background_spawn(async move {
                let range = Range {
                    start: text.offset_to_position(wanted.range.start),
                    end: text.offset_to_position(wanted.range.end),
                };
                items(&wanted, known, range, driver.as_ref())
            });
            Ok(CompletionResponse::Array(fitting.await))
        })
    }

    fn is_completion_trigger(&self, _: usize, typed: &str, _: &mut App) -> bool {
        let mut typed = typed.chars();
        let is_part = |typed: char| typed.is_alphanumeric() || typed == '_' || typed == '.';
        // Not for what was pasted.
        typed.next().is_some_and(is_part) && typed.next().is_none()
    }
}

/// The names that contain what is written, those that start with it first.
fn items(
    wanted: &WantedNames,
    known: Vec<KnownName>,
    range: Range,
    driver: &dyn Driver,
) -> Vec<CompletionItem> {
    let written = wanted.written.to_lowercase();
    let mut places: HashMap<(Option<String>, String), usize> = HashMap::new();
    let mut names: Vec<KnownName> = Vec::new();
    for known in known {
        // Several tables can have a column of the same name.
        let key = (known.schema.clone(), known.name.clone());
        let same = places.get(&key).and_then(|place| names.get_mut(*place));
        if let Some(same) = same {
            same.detail = format!("{}, {}", same.detail, known.detail).into();
            continue;
        }
        places.insert(key, names.len());
        names.push(known);
    }
    let mut fitting: Vec<_> = names
        .into_iter()
        .filter_map(|known| {
            let name = known.name.to_lowercase();
            let rank = match name.find(&written) {
                Some(0) if name.len() == written.len() => 0,
                Some(0) => 1,
                Some(_) => 2,
                None if known.schema.as_ref()?.to_lowercase().starts_with(&written) => 3,
                None => return None,
            };
            Some((rank, known))
        })
        .collect();
    fitting.sort_by_key(|(rank, _)| *rank);
    // With nothing left to add, Enter should begin a new line.
    if let [(0, KnownName { schema: None, .. })] = fitting.as_slice() {
        return Vec::new();
    }
    let items = fitting.into_iter().take(LIMIT).map(|(_, known)| {
        let name = driver.quoted(&known.name);
        let text = match &known.schema {
            Some(schema) => format!("{}.{name}", driver.quoted(schema)),
            None => name,
        };
        let label = match &known.schema {
            Some(schema) => format!("{schema}.{}", known.name),
            None => known.name,
        };
        CompletionItem {
            label,
            detail: (!known.detail.is_empty()).then(|| known.detail.to_string()),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: text,
            })),
            ..CompletionItem::default()
        }
    });
    items.collect()
}
