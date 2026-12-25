//! Folders of the user in the sidebar, with every file in them.
//!
//! A folder is read when it is expanded, and again when the files are shown or
//! refreshed. Nothing here changes a file or a folder.

use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Subscription, Task, TestSupportExt as _,
    Window, actions,
    assets::IconName,
    base::actions::Confirm,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
        alert::Alert,
        button::{Button, ButtonVariants as _},
        empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
        h_flex,
        list::ListItem,
        menu::{PopupMenu, PopupMenuItem},
        spinner::Spinner,
        tree::{TreeEntry, TreeEvent, TreeItem, TreeState, tree},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    rems,
};
use serde::{Deserialize, Serialize};

use crate::disk::Stored;

actions!(files, [OpenFolder, RefreshFiles]);

const KEY_CONTEXT: &str = "Files";
/// The most rows of one folder. Some hold millions of files.
const LIMIT: usize = 5_000;
/// What systems and Git put into folders for themselves.
const LEFT_OUT: [&str; 4] = [".DS_Store", ".git", "Thumbs.db", "desktop.ini"];

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f5", RefreshFiles, Some(KEY_CONTEXT)),
        // The tree knows what to do with it but binds no key.
        KeyBinding::new("enter", Confirm { secondary: false }, Some("Files > Tree")),
    ]);
}

/// The menu command that shows a file in the program of the system for files.
pub fn reveal_label() -> &'static str {
    match cfg!(target_os = "macos") {
        true => "Show in Finder",
        false => "Show in Folder",
    }
}

/// What is there again at the next start. Names that are not Unicode cannot be
/// written, so [`Folders::add`] and [`Folders::expand`] leave them out.
#[derive(Default, Serialize, Deserialize)]
struct Folders {
    /// In the order in which they were added.
    folders: Vec<PathBuf>,
    #[serde(default)]
    expanded: BTreeSet<PathBuf>,
}

impl Folders {
    fn add(&mut self, folder: &Path) {
        if folder.to_str().is_some() && !self.folders.iter().any(|known| known == folder) {
            self.folders.push(folder.to_owned());
        }
        self.expand(folder, true);
    }

    fn remove(&mut self, folder: &Path) {
        self.folders.retain(|known| known != folder);
        let folders = &self.folders;
        // One of the others can be inside of it, or the other way round.
        self.expanded
            .retain(|path| folders.iter().any(|folder| path.starts_with(folder)));
    }

    fn expand(&mut self, folder: &Path, expanded: bool) {
        match expanded {
            true if folder.to_str().is_some() => {
                self.expanded.insert(folder.to_owned());
            }
            _ => {
                self.expanded.remove(folder);
            }
        }
    }
}

/// The user wants to see a file.
pub struct OpenPath(pub PathBuf);

pub struct FilesPanel {
    stored: Entity<Stored<Folders>>,
    /// Has the focus while there is no tree. Shortcuts do nothing while the focus is
    /// on something that is not there.
    focus: FocusHandle,
    /// What is known of the expanded folders.
    listings: HashMap<PathBuf, Listing>,
    tree: Entity<TreeState>,
    /// What each visible row of the tree stands for.
    rows: HashMap<SharedString, Row>,
    /// It has been shown, so folders may be read. macOS asks the user before an
    /// app may look into some of them, and that should have a visible reason.
    in_use: bool,
    choosing: Option<Task<()>>,
    problem: Option<SharedString>,
    _changes: [Subscription; 2],
}

impl EventEmitter<OpenPath> for FilesPanel {}

#[derive(Default)]
struct Listing {
    /// `None` until it was read the first time.
    contents: Option<Result<Contents, SharedString>>,
    reading: Option<Task<()>>,
}

#[derive(Debug, Default, PartialEq)]
struct Contents {
    items: Vec<Item>,
    left_out: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Item {
    path: PathBuf,
    is_folder: bool,
}

#[derive(Clone)]
struct Row {
    path: PathBuf,
    kind: RowKind,
    text: SharedString,
}

#[derive(Clone, Copy, PartialEq)]
enum RowKind {
    /// One that the user added.
    Root,
    Folder,
    File,
    Loading,
    Note,
    Failed,
}

fn name_of(path: &Path) -> SharedString {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned().into()
}

/// Waits for the disk. Folders come first, and case does not matter.
fn read_folder(folder: &Path) -> io::Result<Contents> {
    let mut items = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if LEFT_OUT.iter().any(|other| name == OsStr::new(other)) {
            continue;
        }
        let path = entry.path();
        let is_folder = match entry.file_type() {
            // What it leads to counts.
            Ok(kind) if kind.is_symlink() => path.is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => false,
        };
        let key = name.to_string_lossy().to_lowercase();
        items.push((key, Item { path, is_folder }));
    }
    items.sort_by(|(one, a), (other, b)| {
        let folders_first = b.is_folder.cmp(&a.is_folder);
        folders_first.then_with(|| by_name(one, other))
    });
    let left_out = items.len().saturating_sub(LIMIT);
    items.truncate(LIMIT);
    Ok(Contents {
        items: items.into_iter().map(|(_, item)| item).collect(),
        left_out,
    })
}

/// So that `2.sql` comes before `10.sql`.
fn by_name(one: &str, other: &str) -> Ordering {
    let (mut a, mut b) = (one, other);
    let digits =
        |text: &str| text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    loop {
        let (in_a, in_b) = (digits(a), digits(b));
        if in_a > 0 && in_b > 0 {
            let (number, rest) = a.split_at(in_a);
            let (against, other_rest) = b.split_at(in_b);
            let (number, against) = (
                number.trim_start_matches('0'),
                against.trim_start_matches('0'),
            );
            let order = number.len().cmp(&against.len());
            let order = order.then_with(|| number.cmp(against));
            if order != Ordering::Equal {
                return order;
            }
            (a, b) = (rest, other_rest);
            continue;
        }
        let (mut in_one, mut in_other) = (a.chars(), b.chars());
        match (in_one.next(), in_other.next()) {
            // `01` and `1` are the same number, but not the same name.
            (None, None) => return one.cmp(other),
            (one, other) if one != other => return one.cmp(&other),
            _ => (a, b) = (in_one.as_str(), in_other.as_str()),
        }
    }
}

impl FilesPanel {
    pub fn new(path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stored = cx.new(|cx| Stored::new(path, cx));
        let tree = cx.new(|cx| TreeState::new(cx));
        Self {
            _changes: [
                cx.observe_in(&stored, window, |this, _, window, cx| {
                    let tree = this.tree.focus_handle(cx);
                    if this.is_empty(cx) && tree.is_focused(window) {
                        this.focus.focus(window, cx);
                    }
                    this.update_tree(cx);
                }),
                cx.subscribe(&tree, |this, _, event, cx| this.toggled(event, cx)),
            ],
            stored,
            focus: cx.focus_handle(),
            listings: HashMap::new(),
            tree,
            rows: HashMap::new(),
            in_use: false,
            choosing: None,
            problem: None,
        }
    }

    fn is_empty(&self, cx: &App) -> bool {
        self.stored.read(cx).value().folders.is_empty()
    }

    /// Reads all expanded folders again, because other programs change them.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.in_use = true;
        let known: Vec<_> = self.listings.keys().cloned().collect();
        for folder in known {
            self.read(folder, cx);
        }
        self.update_tree(cx);
    }

    /// Shows folders, each with what is in it.
    pub fn add(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.in_use = true;
        self.stored.update(cx, |stored, cx| {
            stored.change(
                move |all| folders.iter().for_each(|folder| all.add(folder)),
                cx,
            );
        });
    }

    /// Lets the user choose folders.
    pub fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: None,
        });
        self.choosing = Some(cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update(cx, |this, cx| {
                match chosen {
                    Ok(Ok(Some(folders))) => {
                        this.problem = None;
                        this.add(folders, cx);
                    }
                    Ok(Err(error)) => {
                        this.problem =
                            Some(format!("The open dialog did not open: {error}.").into());
                    }
                    _ => {}
                }
                cx.notify();
            });
        }));
    }

    fn remove(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.stored.update(cx, |stored, cx| {
            stored.change(move |all| all.remove(&folder), cx);
        });
    }

    fn toggled(&mut self, event: &TreeEvent, cx: &mut Context<Self>) {
        let (id, expanded) = match event {
            TreeEvent::Expanded(id) => (id, true),
            TreeEvent::Collapsed(id) => (id, false),
        };
        let Some(folder) = self.rows.get(id).map(|row| row.path.clone()) else {
            return;
        };
        if expanded {
            self.read(folder.clone(), cx);
        }
        self.stored.update(cx, |stored, cx| {
            stored.change(move |all| all.expand(&folder, expanded), cx);
        });
    }

    fn read(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let read = cx.background_spawn({
            let folder = folder.clone();
            async move { read_folder(&folder) }
        });
        let path = folder.clone();
        let reading = cx.spawn(async move |this, cx| {
            let contents = read.await;
            let _ = this.update(cx, |this, cx| {
                // It may have been collapsed meanwhile.
                if let Some(listing) = this.listings.get_mut(&path) {
                    listing.reading = None;
                    let contents = contents.map_err(|error| SharedString::from(error.to_string()));
                    if listing.contents.as_ref() != Some(&contents) {
                        listing.contents = Some(contents);
                        this.update_tree(cx);
                    }
                }
            });
        });
        self.listings.entry(folder).or_default().reading = Some(reading);
    }

    fn selected(&self, cx: &App) -> Option<&Row> {
        let item = self.tree.read(cx).selected_item()?;
        self.rows.get(&item.id)
    }

    fn open(&self, row: &Row, cx: &mut Context<Self>) {
        if row.kind == RowKind::File {
            cx.emit(OpenPath(row.path.clone()));
        }
    }

    fn update_tree(&mut self, cx: &mut Context<Self>) {
        // Before that, nothing may be read.
        if !self.in_use {
            return;
        }
        let selected = self.tree.read(cx).selected_item();
        let selected = selected.map(|item| item.id.clone());
        self.rows.clear();
        let stored = self.stored.clone();
        let mut missing = Vec::new();
        let mut used = BTreeSet::new();
        let items: Vec<_> = {
            let folders = stored.read(cx).value();
            let roots = folders.folders.iter();
            roots
                .map(|root| {
                    let id = format!("{root:?}");
                    let item = Item {
                        path: root.clone(),
                        is_folder: true,
                    };
                    self.item(&id, &item, true, folders, &mut used, &mut missing)
                })
                .collect()
        };
        // A folder that is expanded again is read again.
        self.listings.retain(|folder, _| used.contains(folder));
        for folder in missing {
            self.read(folder, cx);
        }
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = selected.and_then(|id| tree.index_of(&id));
            tree.set_selected_index(index, cx);
        });
        cx.notify();
    }

    /// `parent` tells the same folder apart when it is in the tree twice.
    fn item(
        &mut self,
        parent: &str,
        item: &Item,
        is_root: bool,
        folders: &Folders,
        used: &mut BTreeSet<PathBuf>,
        missing: &mut Vec<PathBuf>,
    ) -> TreeItem {
        let path = &item.path;
        let id = SharedString::from(format!("{parent}{path:?}"));
        let text = name_of(path);
        let kind = match item.is_folder {
            _ if is_root => RowKind::Root,
            true => RowKind::Folder,
            false => RowKind::File,
        };
        let row = |kind, text| Row {
            path: path.clone(),
            kind,
            text,
        };
        self.rows.insert(id.clone(), row(kind, text.clone()));
        let tree_item = TreeItem::new(id.clone(), text).folder(item.is_folder);
        if !item.is_folder || !folders.expanded.contains(path) {
            return tree_item;
        }
        let tree_item = tree_item.expanded(true);
        if used.insert(path.clone()) && !self.listings.contains_key(path) {
            missing.push(path.clone());
        }
        let listing = self.listings.get(path);
        let (items, left_out) = match listing.and_then(|listing| listing.contents.as_ref()) {
            None => {
                let (id, text) = (format!("{id}#loading"), "Loading");
                self.rows
                    .insert(id.clone().into(), row(RowKind::Loading, text.into()));
                return tree_item.child(TreeItem::new(id, text).disabled(true));
            }
            Some(Err(error)) => {
                let id = format!("{id}#failed");
                let text = error.clone();
                self.rows
                    .insert(id.clone().into(), row(RowKind::Failed, text.clone()));
                return tree_item.child(TreeItem::new(id, text).disabled(true));
            }
            Some(Ok(contents)) => (contents.items.clone(), contents.left_out),
        };
        let note = match (items.is_empty(), left_out) {
            (true, _) => Some("Empty".to_owned()),
            (false, 0) => None,
            (false, left_out) => Some(format!("{left_out} more are not shown")),
        };
        let children = items
            .iter()
            .map(|item| self.item(parent, item, false, folders, used, missing));
        let children: Vec<_> = children.collect();
        let note = note.map(|text| {
            let (id, text) = (format!("{id}#note"), SharedString::from(text));
            self.rows
                .insert(id.clone().into(), row(RowKind::Note, text.clone()));
            TreeItem::new(id, text).disabled(true)
        });
        tree_item.children(children).children(note)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_empty = self.is_empty(cx);
        h_flex()
            .h_10()
            .pl_3()
            .pr_2()
            .flex_shrink_0()
            .text_sm()
            .child(div().flex_1().font_semibold().child("Files"))
            .child(
                Button::new("refresh-files")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .accessibility_label("Refresh")
                    .tooltip_with_action("Refresh", &RefreshFiles, Some(KEY_CONTEXT))
                    .disabled(is_empty)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("add-folder")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .accessibility_label("Open Folder…")
                    .tooltip("Open Folder…")
                    .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
            )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.is_empty(cx) {
            return Empty::new()
                .header(
                    EmptyHeader::new()
                        .title(EmptyTitle::new().child("No folders"))
                        .description(
                            EmptyDescription::new()
                                .child("Folders you open will stay here with their files."),
                        ),
                )
                .content(
                    EmptyContent::new().child(
                        Button::new("add-first-folder")
                            .label("Open Folder…")
                            .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
                    ),
                )
                .into_any_element();
        }
        let (panel, for_menu) = (cx.entity(), cx.weak_entity());
        div()
            .flex_1()
            .min_h_0()
            // The tree itself opens folders only.
            .capture_action(cx.listener(|this, _: &Confirm, _, cx| {
                if let Some(row) = this.selected(cx).cloned() {
                    this.open(&row, cx);
                }
            }))
            .child(
                tree(&self.tree, move |_, entry, _, _, cx| {
                    render_row(&panel, entry, cx)
                })
                .context_menu(move |_, entry, menu, _, cx| {
                    let Some(panel) = for_menu.upgrade() else {
                        return menu;
                    };
                    match panel.read(cx).rows.get(&entry.item().id).cloned() {
                        Some(row) => build_menu(menu, &panel, row),
                        None => menu,
                    }
                }),
            )
            .into_any_element()
    }
}

fn render_row(panel: &Entity<FilesPanel>, entry: &TreeEntry, cx: &App) -> ListItem {
    let id = &entry.item().id;
    let item = ListItem::new(id.clone())
        .h_7()
        .mx_1p5()
        .rounded(cx.theme().radius)
        .py_0()
        .pr_2()
        .pl(rems(0.25 + entry.depth() as f32 * 0.75))
        .text_sm();
    let Some(row) = panel.read(cx).rows.get(id).cloned() else {
        return item;
    };
    let muted = cx.theme().muted_foreground;
    let slot = || h_flex().size_4().flex_shrink_0().justify_center();
    let icon = |icon: IconName| Icon::new(icon).small().text_color(muted);
    let arrow = match entry.is_expanded() {
        true => IconName::ChevronDown,
        false => IconName::ChevronRight,
    };
    let (arrow, icon) = match row.kind {
        RowKind::Root | RowKind::Folder => {
            let folder = match entry.is_expanded() {
                true => IconName::FolderOpen,
                false => IconName::Folder,
            };
            (Some(arrow), Some(icon(folder).into_any_element()))
        }
        RowKind::File => (None, Some(icon(IconName::File).into_any_element())),
        RowKind::Loading => (None, Some(Spinner::new().xsmall().into_any_element())),
        RowKind::Note => (None, None),
        RowKind::Failed => {
            let icon = Icon::new(IconName::CircleX).small();
            let icon = icon.text_color(cx.theme().danger);
            (None, Some(icon.into_any_element()))
        }
    };
    let line = h_flex()
        .w_full()
        .gap_1p5()
        .child(slot().children(arrow.map(|arrow| Icon::new(arrow).xsmall().text_color(muted))))
        .child(slot().children(icon))
        .child(div().flex_1().min_w_0().truncate().child(row.text.clone()));
    match row.kind {
        RowKind::File => {
            let panel = panel.downgrade();
            item.child(line).on_click(move |_, _, cx| {
                // Fails only when the window is closing.
                let _ = panel.update(cx, |panel, cx| panel.open(&row, cx));
            })
        }
        RowKind::Root => {
            let panel = panel.downgrade();
            let button = Button::new(SharedString::from(format!("remove-folder-{}", row.text)))
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .accessibility_label(format!("Close Folder {}", row.text))
                .tooltip("Close Folder. Nothing is deleted.")
                .on_click(move |_, _, cx| {
                    // The row would take the click too.
                    cx.stop_propagation();
                    let _ = panel.update(cx, |panel, cx| panel.remove(row.path.clone(), cx));
                });
            item.child(line.child(button))
        }
        _ => item.child(line),
    }
}

fn build_menu(menu: PopupMenu, panel: &Entity<FilesPanel>, row: Row) -> PopupMenu {
    let command = |label: &'static str,
                   action: fn(&mut FilesPanel, &Row, &mut Context<FilesPanel>)| {
        let (panel, row) = (panel.downgrade(), row.clone());
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = panel.update(cx, |panel, cx| action(panel, &row, cx));
        })
    };
    menu.when(row.kind == RowKind::File, |menu| {
        menu.item(command("Open", |this, row, cx| this.open(row, cx)))
    })
    .item(command(reveal_label(), |_, row, cx| {
        cx.reveal_path(&row.path);
    }))
    .item(command("Copy Path", |_, row, cx| {
        let path = row.path.to_string_lossy().into_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(path));
    }))
    .when(row.kind == RowKind::Root, |menu| {
        menu.separator()
            .item(command("Close Folder", |this, row, cx| {
                this.remove(row.path.clone(), cx);
            }))
    })
}

impl Focusable for FilesPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.is_empty(cx) {
            true => self.focus.clone(),
            false => self.tree.focus_handle(cx),
        }
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let not_kept = self.stored.read(cx).problem().cloned().map(|why| {
            Alert::error("folders-problem", why).title("Folders not kept for the next start")
        });
        let problem = self.problem.clone().map(|why| {
            let alert = Alert::error("open-folder-problem", why);
            alert.on_close(cx.listener(|this, _, _, cx| {
                this.problem = None;
                cx.notify();
            }))
        });
        v_flex()
            .id("files")
            .test_support()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &RefreshFiles, _, cx| this.refresh(cx)))
            .child(self.render_header(cx))
            .children(
                [not_kept, problem]
                    .into_iter()
                    .flatten()
                    .map(|alert| div().px_2().pb_2().child(alert)),
            )
            .child(self.render_list(cx))
    }
}

#[cfg(test)]
mod tests;
