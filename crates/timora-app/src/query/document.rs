//! The text of a tab: its file on disk, its kind, and what it is kept as.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui_kit::{
    App, AppContext as _, AsyncWindowContext, Context, Entity, ParentElement as _, SharedString,
    Styled as _, Task, WeakEntity, Window,
    component::{
        Disableable as _, Rope, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        h_flex,
        input::default_context_menu,
        menu::{DropdownMenu as _, PopupMenuItem},
        native_menu::NativeMenu,
    },
    prelude::FluentBuilder as _,
};
use timora_core::{DatabaseKind, Driver};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{
    Beautify,
    file_view::{self, FileView},
    highlight, json,
    kept::{About, KeptFile, KeptTab},
    kind::{Decided, Kind},
    tab::{Notice, Origin, QueryTab, Target, picker},
    text_file::{self, Outside, Refused, Stamp},
};
use crate::connections::{Connections, Problem};

/// How long the typing pauses before the kind of a new text is looked at.
const PAUSE: Duration = Duration::from_millis(200);
/// A menu cannot wait, so longer texts are only looked at from outside.
const CHECKED_AT_ONCE: usize = 64 * 1024;
/// Starting to wrap a longer text can block the window for seconds.
const LONGEST_WRAPPED: usize = 1024 * 1024;

pub(super) struct Document {
    /// Stays the same across restarts.
    pub id: Uuid,
    pub kind: Kind,
    /// The database whose colours the editor has. `None` for those that a text has
    /// without a connection.
    pub colours_of: Option<DatabaseKind>,
    decided: Decided,
    file: Option<OpenFile>,
    /// Takes the place of the editor for a file that cannot be edited.
    pub(super) view: Option<Entity<FileView>>,
    /// The text without a file, as it was when it came from somewhere where it still
    /// is, such as a cell of a result.
    copy_of: Option<Rope>,
    /// Goes up when the text changes.
    revision: u64,
    /// The text differs from the file.
    changed: bool,
    saving: bool,
    wraps: bool,
    /// Finds out the kind, or formats.
    work: Option<Task<()>>,
}

struct OpenFile {
    path: PathBuf,
    stamp: Stamp,
    marked: bool,
    /// Texts that have nothing which is not in the file: what was read or
    /// written last, and the same formatted. Empty if that is not known.
    clean: Vec<Rope>,
}

/// A file that was read, ready to be shown.
pub(super) struct ReadFile {
    path: PathBuf,
    kind: Kind,
    contents: text_file::Contents,
    formatted: Option<Result<String, json::Invalid>>,
}

/// What there is to show of a file.
pub(super) enum Opened {
    Text(ReadFile),
    /// Not to be edited.
    Other(PathBuf, Stamp),
}

impl ReadFile {
    /// Waits for the disk.
    pub fn read(path: PathBuf) -> Result<Opened, String> {
        let contents = match text_file::read(&path) {
            Ok(contents) => contents,
            Err(Refused::Unreadable(why)) => return Err(why),
            Err(Refused::TooLarge | Refused::NotText) => {
                let stamp = file_view::stamp(&path).map_err(|error| format!("{error}."))?;
                return Ok(Opened::Other(path, stamp));
            }
        };
        let kind = Kind::of_file(&path).unwrap_or(Kind::Text);
        let formatted = (kind == Kind::Json).then(|| json::beautify(&contents.text, ""));
        Ok(Opened::Text(Self {
            path,
            kind,
            contents,
            formatted,
        }))
    }
}

impl Document {
    pub fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            kind: Kind::default(),
            colours_of: None,
            decided: Decided::default(),
            file: None,
            view: None,
            copy_of: None,
            revision: 0,
            changed: false,
            saving: false,
            wraps: true,
            work: None,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.file.as_ref().map(|file| file.path.as_path())
    }

    /// The name of the file.
    pub fn name(&self) -> Option<SharedString> {
        let name = self.path()?.file_name()?.to_string_lossy();
        Some(name.into_owned().into())
    }

    pub fn is_changed(&self) -> bool {
        self.changed
    }

    /// It is a query from now on, whatever it looks like.
    pub fn has_run(&mut self) {
        if self.decided == Decided::Content {
            self.decided = Decided::Run;
            // It may still be finding out the kind.
            self.work = None;
        }
    }

    /// Closing the tab does not lose this text.
    pub fn is_copy_of(&mut self, text: Rope) {
        self.copy_of = Some(text);
    }

    fn compare(&mut self, text: &Rope) {
        let is_clean = |file: &OpenFile| file.clean.contains(text);
        self.changed = self.file.as_ref().is_some_and(|file| !is_clean(file));
    }
}

impl QueryTab {
    /// A tab as it was when Timora ended. It connects only when it is used.
    pub fn restore(
        kept: KeptTab,
        number: usize,
        connections: Entity<Connections>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut tab = Self::new(number, Origin::default(), connections, window, cx);
        let KeptTab { about, text, .. } = kept;
        tab.named = about.named.map(|named| (about.kind.untitled(), named));
        if let Some(file) = about.file.as_ref().filter(|file| file.only_shown) {
            tab.document.id = about.id;
            tab.show_only(file.path.clone(), file.stamp.clone(), window, cx);
            return tab;
        }
        tab.set_text(text.to_string(), window, cx);
        tab.document.id = about.id;
        tab.document.decided = about.decided;
        tab.document.changed = about.file.as_ref().is_some_and(|file| file.changed);
        tab.document.file = about.file.map(|file| OpenFile {
            path: file.path,
            stamp: file.stamp,
            marked: file.marked,
            clean: match file.changed {
                true => Vec::new(),
                false => vec![tab.editor.read(cx).text().clone()],
            },
        });
        tab.target = about.connection.map(|connection| Target {
            connection,
            database: about.database.map(SharedString::from),
            table: about.table.map(SharedString::from),
        });
        tab.set_kind(about.kind, window, cx);
        tab.follow_connections(cx);
        tab
    }

    /// What is needed to restore it.
    pub fn kept(&self, cx: &App) -> KeptTab {
        let document = &self.document;
        // A list in JSON has no room for other names.
        let file = document.file.as_ref();
        let file = file.filter(|file| file.path.to_str().is_some());
        KeptTab {
            about: About {
                id: document.id,
                number: self.number(),
                named: self.named.map(|(_, number)| number),
                kind: document.kind,
                decided: document.decided,
                file: file.map(|file| KeptFile {
                    path: file.path.clone(),
                    stamp: file.stamp.clone(),
                    marked: file.marked,
                    changed: document.changed,
                    only_shown: document.view.is_some(),
                }),
                connection: self.target.as_ref().map(|target| target.connection.clone()),
                database: self
                    .target
                    .as_ref()
                    .and_then(|target| target.database.as_ref())
                    .map(ToString::to_string),
                table: self
                    .target
                    .as_ref()
                    .and_then(|target| target.table.as_ref())
                    .map(ToString::to_string),
            },
            text: self.editor.read(cx).text().clone(),
            revision: document.revision,
        }
    }

    /// Shows a file that cannot be edited. The editor stays empty behind it.
    pub fn show_only(
        &mut self,
        path: PathBuf,
        stamp: Stamp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.document.view = Some(cx.new(|cx| FileView::new(path.clone(), window, cx)));
        self.document.file = Some(OpenFile {
            path,
            stamp,
            marked: false,
            clean: vec![Rope::new()],
        });
        self.set_kind(Kind::Text, window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    pub fn show_file(&mut self, read: ReadFile, window: &mut Window, cx: &mut Context<Self>) {
        let ReadFile {
            path,
            kind,
            contents,
            formatted,
        } = read;
        let mut clean = vec![Rope::from(contents.text.as_str())];
        let (text, problem) = match formatted {
            Some(Ok(formatted)) => (formatted, None),
            Some(Err(invalid)) => (contents.text, Some(invalid)),
            None => (contents.text, None),
        };
        self.set_text(text, window, cx);
        clean.push(self.editor.read(cx).text().clone());
        self.document.file = Some(OpenFile {
            path,
            stamp: contents.stamp,
            marked: contents.marked,
            clean,
        });
        // A query for another database than the one the tab was opened for.
        let fits = |target: &Target| Kind::of_database(target.connection.kind) == kind;
        if kind.is_query() && !self.target.as_ref().is_some_and(fits) {
            self.leave_connection();
        }
        self.set_kind(kind, window, cx);
        let encoding = contents.encoding.map(|encoding| {
            format!(
                "This file was read as {encoding}. Check that its letters are right. Saving \
                 writes it as UTF-8."
            )
        });
        self.notice = match (problem, encoding) {
            (Some(invalid), _) => Some(not_json(&invalid)),
            (None, Some(encoding)) => Some(Notice::Hint(encoding.into())),
            (None, None) => None,
        };
        cx.notify();
    }

    /// Shows the JSON of a cell, already formatted or with what is wrong with it.
    pub fn show_json(
        &mut self,
        text: String,
        invalid: Option<json::Invalid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_text(text, window, cx);
        self.document
            .is_copy_of(self.editor.read(cx).text().clone());
        self.choose_kind(Some(Kind::Json), window, cx);
        self.notice = invalid.as_ref().map(not_json);
        cx.notify();
    }

    pub(super) fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.set_wraps(can_wrap(&Rope::from(text.as_str())), window, cx);
        // It reports no change, because nobody typed.
        self.editor
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
        self.document.revision += 1;
    }

    /// Has to come before the text, because the editor wraps while it changes.
    pub(super) fn before_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pasted = cx.read_from_clipboard().and_then(|item| item.text());
        if pasted.is_some_and(|text| !can_wrap(&Rope::from(text))) {
            self.set_wraps(false, window, cx);
        }
    }

    fn set_wraps(&mut self, wraps: bool, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.document.wraps, wraps) != wraps {
            self.editor
                .update(cx, |editor, cx| editor.set_soft_wrap(wraps, window, cx));
        }
    }

    pub(super) fn text_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wraps = can_wrap(self.editor.read(cx).text());
        self.set_wraps(wraps, window, cx);
        self.document.revision += 1;
        let text = self.editor.read(cx).text().clone();
        self.document.compare(&text);
        // Whatever ran on the old text is of no use.
        self.document.work = None;
        self.find_kind(text, window, cx);
        cx.notify();
    }

    /// Looks at the contents of a tab without a file, once the typing pauses.
    fn find_kind(&mut self, text: Rope, window: &mut Window, cx: &mut Context<Self>) {
        let document = &mut self.document;
        if document.file.is_some() || document.decided == Decided::User {
            return;
        }
        if text.len() == 0 {
            document.decided = Decided::Content;
            let kind = self.query_kind();
            self.set_kind(kind, window, cx);
            return;
        }
        if document.decided != Decided::Content {
            return;
        }
        document.work = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let find = cx.background_spawn(async move { Kind::of_text(&text.to_string()) });
            // Without an answer it stays what it is.
            if let Some(kind) = find.await {
                let _ = this.update_in(cx, |this, window, cx| this.set_kind(kind, window, cx));
            }
        }));
    }

    /// What a query on the connection of the tab is, and a tab without text.
    pub(super) fn query_kind(&self) -> Kind {
        self.target.as_ref().map_or_else(Kind::default, |target| {
            Kind::of_database(target.connection.kind)
        })
    }

    /// A query is always one for the connection of the tab, if it has one.
    pub(super) fn set_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let kind = match kind.is_query() && self.target.is_some() {
            true => self.query_kind(),
            false => kind,
        };
        let target = self.target.as_ref().filter(|_| kind.is_query());
        let database = target.map(|target| target.connection.kind);
        if self.document.kind == kind && self.document.colours_of == database {
            return;
        }
        self.document.kind = kind;
        self.document.colours_of = database;
        let connections = self.connections.read(cx);
        let highlighter = kind
            .language()
            .and_then(|language| connections.highlighter(database, language));
        self.editor.update(cx, |editor, cx| {
            editor.set_highlighter_factory(highlight::factory(kind, highlighter), cx);
            editor.set_folding(kind == Kind::Json, window, cx);
        });
        cx.notify();
    }

    /// `None` lets the contents decide again.
    fn choose_kind(&mut self, kind: Option<Kind>, window: &mut Window, cx: &mut Context<Self>) {
        self.document.work = None;
        match kind {
            Some(kind) => {
                self.document.decided = Decided::User;
                self.set_kind(kind, window, cx);
            }
            None => {
                self.document.decided = Decided::Content;
                let text = self.editor.read(cx).text().clone();
                self.find_kind(text, window, cx);
            }
        }
        cx.notify();
    }

    /// Whether closing the tab would lose text.
    pub fn has_unsaved_text(&self, cx: &App) -> bool {
        match self.document.file {
            Some(_) => self.document.changed,
            None => {
                let text = self.editor.read(cx).text();
                self.document.copy_of.as_ref() != Some(text) && self.has_text(cx)
            }
        }
    }

    /// Writes the text to its file, and asks for one if it has none or if
    /// `elsewhere`. The answer is whether all of the text is in the file now.
    pub fn save(
        &mut self,
        elsewhere: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        if self.document.saving {
            return Task::ready(false);
        }
        // Saving the empty editor would destroy the file.
        if self.document.view.is_some() {
            return Task::ready(true);
        }
        self.document.saving = true;
        let file = self.document.file.as_ref();
        let known = file.map(|file| (file.path.clone(), file.stamp.clone()));
        let suggested = match self.document.name() {
            Some(name) => name.to_string(),
            None => format!("{}.{}", self.title(), self.document.kind.extension()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = match known {
                Some((path, stamp)) if !elsewhere => {
                    match may_overwrite(&this, path.clone(), stamp, cx).await {
                        true => Self::write(&this, path, cx).await,
                        false => Ok(false),
                    }
                }
                known => {
                    let folder = known.and_then(|(path, _)| Some(path.parent()?.to_owned()));
                    match ask_for_file(&suggested, folder, cx).await {
                        Ok(Some(path)) => Self::write(&this, path, cx).await,
                        Ok(None) => Ok(false),
                        Err(error) => Err(error),
                    }
                }
            };
            this.update(cx, |this, cx| {
                this.document.saving = false;
                cx.notify();
                result.unwrap_or_else(|message| {
                    this.notice = Some(Notice::Problem(Problem {
                        title: "Couldn’t save",
                        message: message.into(),
                    }));
                    false
                })
            })
            .unwrap_or(false)
        })
    }

    async fn write(
        this: &WeakEntity<Self>,
        path: PathBuf,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool, String> {
        let read = this.read_with(cx, |this, cx| {
            let file = this.document.file.as_ref();
            let marked = file.is_some_and(|file| file.marked);
            (this.editor.read(cx).text().clone(), marked)
        });
        let Ok((text, marked)) = read else {
            return Ok(false);
        };
        let written = cx.background_spawn({
            let (path, text) = (path.clone(), text.clone());
            async move { (text_file::write(&path, &text, marked), path) }
        });
        let (stamp, path) = written.await;
        let stamp = stamp.map_err(|error| format!("{}: {error}", path.display()))?;
        let saved = this.update_in(cx, |this, window, cx| {
            // A choice of the user stays.
            if let Some(kind) = Kind::of_file(&path)
                && this.document.decided != Decided::User
            {
                this.set_kind(kind, window, cx);
            }
            this.document.file = Some(OpenFile {
                path,
                stamp,
                marked,
                clean: vec![text],
            });
            this.document.work = None;
            this.notice = None;
            // The user may have typed on meanwhile.
            this.document.compare(this.editor.read(cx).text());
            !this.document.changed
        });
        Ok(saved.unwrap_or(false))
    }

    /// Formats the selected text, or all of it if nothing is selected.
    pub fn beautify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.document.view.is_some() {
            return;
        }
        let editor = self.editor.read(cx);
        let selection = editor.selected_range();
        let all = editor.text().clone();
        let whole = selection.is_empty();
        let revision = self.document.revision;
        let layout = self.layout(cx).filter(|_| !self.offers_json(cx)).cloned();
        self.document.work = Some(cx.spawn_in(window, async move |this, cx| {
            let range = selection.clone();
            let format = cx.background_spawn(async move {
                if let Some(driver) = layout {
                    let text = match whole {
                        true => all.to_string(),
                        false => all.slice(range).to_string(),
                    };
                    return Ok(driver.format(&text).unwrap_or(text));
                }
                if whole {
                    return json::beautify(&all.to_string(), "");
                }
                let text = all.slice(range.clone()).to_string();
                let before = all.slice(..range.start).to_string();
                let line = before.rsplit('\n').next().unwrap_or_default();
                let indent: String = line.chars().take_while(|c| " \t".contains(*c)).collect();
                json::beautify(&text, &indent)
            });
            let formatted = format.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.document.revision != revision {
                    return;
                }
                match formatted {
                    Ok(text) => this.replace(selection, whole, text, window, cx),
                    Err(invalid) => this.notice = Some(not_json(&invalid)),
                }
                cx.notify();
            });
        }));
    }

    fn replace(
        &mut self,
        selection: std::ops::Range<usize>,
        whole: bool,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        if whole {
            // Only the space changed, so it has nothing new to lose. In a query the
            // keywords can have changed too.
            if self.document.kind == Kind::Json
                && !self.document.changed
                && let Some(file) = &mut self.document.file
            {
                file.clean.push(Rope::from(text.as_str()));
            }
            self.editor
                .update(cx, |editor, cx| editor.replace_all(text, window, cx));
        } else {
            self.editor.update(cx, |editor, cx| {
                editor.set_selected_range(selection, cx);
                editor.replace(text, window, cx);
            });
        }
    }

    /// What lays out the queries of this tab, if their database has a layout.
    fn layout<'a>(&self, cx: &'a App) -> Option<&'a Arc<dyn Driver>> {
        let language = self.document.kind.language()?;
        let connections = self.connections.read(cx);
        let driver = connections.language(self.document.colours_of, language)?;
        driver.format("").is_some().then_some(driver)
    }

    /// Whether there is JSON to format, in the selection or in all of the text.
    fn offers_json(&self, cx: &App) -> bool {
        let editor = self.editor.read(cx);
        let selection = editor.selected_range();
        if selection.is_empty() {
            return self.document.kind == Kind::Json || looks_like_json(editor.text());
        }
        looks_like_json(&Rope::from(editor.text().slice(selection)))
    }

    pub(super) fn editor_menu(tab: &WeakEntity<Self>, menu: NativeMenu, cx: &App) -> NativeMenu {
        let Some(tab) = tab.upgrade() else {
            return menu;
        };
        let tab = tab.read(cx);
        let menu = default_context_menu(menu, tab.editor.read(cx).context_menu_capabilities());
        let label = match tab.offers_json(cx) {
            true => "Beautify JSON",
            false if tab.layout(cx).is_some() => "Beautify SQL",
            false => return menu,
        };
        menu.separator().menu(label, Box::new(Beautify))
    }

    pub(super) fn render_kind(&self, cx: &mut Context<Self>) -> impl gpui_kit::IntoElement {
        let (kind, tab) = (self.document.kind, cx.weak_entity());
        // Without a file the contents can decide.
        let by_content = self.document.file.is_none();
        // With a connection there is only one language for queries.
        let language = self.target.as_ref().map(|_| self.query_kind());
        let fits = move |kind: &&Kind| !kind.is_query() || language.is_none_or(|own| own == **kind);
        let decided = self.document.decided;
        let offers_layout = kind == Kind::Json || self.layout(cx).is_some();
        h_flex()
            .gap_1()
            .flex_shrink_0()
            .when(offers_layout, |this| {
                this.child(
                    Button::new("beautify")
                        .ghost()
                        .small()
                        .label("Beautify")
                        .on_click(cx.listener(|this, _, window, cx| this.beautify(window, cx))),
                )
            })
            .child(
                picker("choose-kind", "Type", kind.label().into())
                    .disabled(self.is_running())
                    .dropdown_menu(move |menu, _, _| {
                        let choice = |label: &'static str, checked, chosen: Option<Kind>| {
                            let tab = tab.clone();
                            PopupMenuItem::new(label).checked(checked).on_click(
                                move |_, window, cx| {
                                    // Fails only when the tab was closed.
                                    let _ = tab
                                        .update(cx, |tab, cx| tab.choose_kind(chosen, window, cx));
                                },
                            )
                        };
                        let menu = Kind::ALL.iter().filter(fits).fold(menu, |menu, other| {
                            menu.item(choice(other.label(), *other == kind, Some(*other)))
                        });
                        menu.when(by_content, |menu| {
                            let checked = decided != Decided::User;
                            menu.separator()
                                .item(choice("Detect from Content", checked, None))
                        })
                    }),
            )
    }
}

fn can_wrap(text: &Rope) -> bool {
    text.len() <= LONGEST_WRAPPED && !highlight::has_very_long_line(text)
}

fn not_json(invalid: &json::Invalid) -> Notice {
    Notice::Problem(Problem {
        title: "This is not valid JSON",
        message: invalid.to_string().into(),
    })
}

fn looks_like_json(text: &Rope) -> bool {
    let first = text.chars().find(|c| !c.is_whitespace());
    if !matches!(first, Some('{' | '[')) {
        return false;
    }
    text.len() > CHECKED_AT_ONCE || json::check(&text.to_string()).is_ok()
}

/// Asks if someone else changed the file since it was read or written.
async fn may_overwrite(
    tab: &WeakEntity<QueryTab>,
    path: PathBuf,
    stamp: Stamp,
    cx: &mut AsyncWindowContext,
) -> bool {
    let name = tab.read_with(cx, |tab, _| tab.title()).unwrap_or_default();
    let compare = cx.background_spawn(async move { text_file::compare(&path, &stamp) });
    let (title, text, answer) = match compare.await {
        Outside::Unchanged => return true,
        Outside::Changed => (
            format!("Overwrite “{name}”?"),
            "Another program has changed this file since Timora read it. Saving replaces those \
             changes. To keep both, cancel and choose Save As.",
            "Overwrite",
        ),
        Outside::Missing => (
            format!("Save “{name}” again?"),
            "The file was moved or deleted. Saving creates it again in the same place.",
            "Save",
        ),
    };
    let (sender, answered) = oneshot::channel();
    let sender = Rc::new(Cell::new(Some(sender)));
    let asked = cx.update(|window, cx| {
        window.open_alert_dialog(cx, move |alert, _, _| {
            let sender = Rc::clone(&sender);
            alert
                .title(title.clone())
                .description(text)
                .show_cancel(true)
                .ok_text(answer)
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, _| {
                    if let Some(sender) = sender.take() {
                        let _ = sender.send(());
                    }
                    true
                })
        });
    });
    // Closing the question in any other way drops the sender.
    asked.is_ok() && answered.await.is_ok()
}

/// Shows the save dialog. The answer is `None` if the user closed it.
async fn ask_for_file(
    name: &str,
    folder: Option<PathBuf>,
    cx: &mut AsyncWindowContext,
) -> Result<Option<PathBuf>, String> {
    let folder = folder.or_else(dirs::document_dir).or_else(dirs::home_dir);
    let chosen = cx.update(|_, cx| cx.prompt_for_new_path(&folder.unwrap_or_default(), Some(name)));
    let Ok(chosen) = chosen else {
        return Ok(None);
    };
    match chosen.await {
        Ok(Ok(path)) => Ok(path),
        Ok(Err(error)) => Err(format!("The save dialog did not open: {error}")),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decides whether the menu of the editor offers to format.
    #[test]
    fn knows_what_can_be_formatted() {
        let looks = |text: &str| looks_like_json(&Rope::from(text));
        assert!(looks(" {\"a\": 1}\n") && looks("[]"));
        assert!(!looks("") && !looks("SELECT 1") && !looks("[Order Details]"));
        assert!(!looks("12"), "nothing to format");
        // Checking it would keep the menu waiting.
        assert!(looks(&"[".repeat(CHECKED_AT_ONCE + 1)));
    }
}
