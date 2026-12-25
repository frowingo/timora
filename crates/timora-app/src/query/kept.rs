//! Keeps the open tabs on disk, so that they are there again at the next start.
//!
//! Every running Timora has a folder of its own and holds a lock on it. In it
//! are `window.json`, which lists the tabs, and one file for the text of each.
//! A text that changed gets a new file name, and `window.json` names it only
//! afterwards, so after a crash the list and the texts still fit together. See
//! `docs/decisions/0010-kept-tabs.md`.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use gpui_kit::{AppContext as _, Context, SharedString, Subscription, Task, component::Rope};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    kind::{Decided, Kind},
    text_file::Stamp,
};
use crate::connections::SavedConnection;

/// Raise this when an older Timora could no longer read the list, or would lose
/// something by writing it.
///
/// 2 added queries and connections for MongoDB. 3 added files that are only
/// shown, which would look empty and could be overwritten.
const VERSION: u32 = 3;
/// The most that a crash can lose, and how often a long text is written while
/// the user types.
const DELAY: Duration = Duration::from_secs(1);
const LIST: &str = "window.json";
const LOCK: &str = "lock";

/// All that is known about a tab except its text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub id: Uuid,
    /// Only for older versions, which named the tab after it.
    pub number: usize,
    /// The number in the name of a tab without a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named: Option<usize>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub decided: Decided,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<KeptFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<SavedConnection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptFile {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub marked: bool,
    /// The tab has changes that are not in the file.
    pub changed: bool,
    /// It cannot be edited, so its text is not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_shown: bool,
}

#[derive(Clone, Debug)]
pub struct KeptTab {
    pub about: About,
    pub text: Rope,
    /// Goes up when the text changes.
    pub revision: u64,
}

impl PartialEq for KeptTab {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision && self.about == other.about
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tabs {
    pub tabs: Vec<KeptTab>,
    pub active: usize,
}

#[derive(Debug, Default)]
pub struct Restored {
    pub tabs: Tabs,
    /// What the user has to know about it.
    pub notice: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct List {
    version: u32,
    active: usize,
    tabs: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    about: About,
    /// The file with the text. An empty text has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

/// A folder and the lock that says it is in use.
struct Claimed {
    path: PathBuf,
    _lock: fs::File,
}

/// Where the tabs of this window are. All methods wait for the disk, so they
/// must not run on the UI thread. Errors are meant for the user.
pub struct TabFolder {
    root: Option<PathBuf>,
    /// `None` until something is written the first time.
    own: Option<Claimed>,
    /// The file of each text and the revision that is in it.
    written: HashMap<Uuid, (u64, String)>,
    /// Folders whose tabs are now in this window. They go when those are safe.
    absorbed: Vec<Claimed>,
    next_name: u64,
    /// The newest state that was written.
    saved: u64,
}

impl TabFolder {
    /// The place for all windows in the user's own data folder. Not the one for
    /// configuration, which people copy between computers.
    pub fn standard_root() -> Option<PathBuf> {
        let folder = match cfg!(target_os = "linux") {
            true => "timora",
            false => "Timora",
        };
        dirs::data_local_dir().map(|data| data.join(folder).join("tabs"))
    }

    /// Takes over every folder that no running Timora uses, and reads its tabs.
    /// There is more than one if several were running.
    pub fn open(root: Option<PathBuf>) -> (Self, Restored) {
        let mut folder = Self {
            root,
            own: None,
            written: HashMap::new(),
            absorbed: Vec::new(),
            next_name: 1,
            saved: 0,
        };
        let mut notices = Vec::new();
        let tabs = folder.restore(&mut notices).unwrap_or_else(|error| {
            notices.push(error);
            Tabs::default()
        });
        let notice = (!notices.is_empty()).then(|| notices.join(" "));
        (folder, Restored { tabs, notice })
    }

    fn restore(&mut self, notices: &mut Vec<String>) -> Result<Tabs, String> {
        let mut all = Tabs::default();
        let Some(root) = self.root.clone().filter(|root| root.exists()) else {
            return Ok(all);
        };
        let _only_one = lock_root(&root).map_err(|error| cannot("read", &root, &error))?;
        let mut folders = Vec::new();
        for entry in fs::read_dir(&root).map_err(|error| cannot("read", &root, &error))? {
            let path = entry.map_err(|error| cannot("read", &root, &error))?.path();
            if path.is_dir() {
                let changed = fs::metadata(path.join(LIST)).and_then(|list| list.modified());
                folders.push((changed.unwrap_or(SystemTime::UNIX_EPOCH), path));
            }
        }
        // The last one that was used decides which tab is active.
        folders.sort_by(|one, other| other.cmp(one));

        for (_, path) in folders {
            let claimed = match claim(path.clone()) {
                Ok(Some(claimed)) => claimed,
                Ok(None) => continue,
                Err(error) => {
                    notices.push(cannot("read", &path, &error));
                    continue;
                }
            };
            let (tabs, names) = match self.read(&path, notices) {
                Ok(found) => found,
                // It stays as it is, for a later start.
                Err(error) => {
                    notices.push(error);
                    continue;
                }
            };
            if self.own.is_none() {
                self.own = Some(claimed);
                self.written = names;
                all = tabs;
                continue;
            }
            self.absorbed.push(claimed);
            let known = |tab: &KeptTab| all.tabs.iter().any(|one| one.about.id == tab.about.id);
            let empty = |tab: &KeptTab| tab.text.len() == 0 && tab.about.file.is_none();
            let new = tabs.tabs.into_iter();
            let new: Vec<_> = new.filter(|tab| !known(tab) && !empty(tab)).collect();
            all.tabs.extend(new);
        }
        Ok(all)
    }

    #[allow(clippy::type_complexity)]
    fn read(
        &mut self,
        folder: &Path,
        notices: &mut Vec<String>,
    ) -> Result<(Tabs, HashMap<Uuid, (u64, String)>), String> {
        let path = folder.join(LIST);
        let bytes = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(cannot("read", &path, &error)),
        };
        if let Some(bytes) = &bytes
            && serde_json::from_slice::<Header>(bytes).is_ok_and(|header| header.version > VERSION)
        {
            return Err(format!(
                "The tabs in {} were kept by a newer version of Timora. Update Timora to see them.",
                folder.display()
            ));
        }
        let mut texts = text_files(folder).map_err(|error| cannot("read", folder, &error))?;
        let newest = texts.iter().map(|text| text.number).max();
        self.next_name = self.next_name.max(newest.unwrap_or(0) + 1);

        let list = bytes
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<List>(bytes).ok());
        let is_damaged = list.is_none();
        let list = match list {
            Some(list) => list,
            None => {
                if bytes.is_some() {
                    let aside = free_name(&path);
                    fs::rename(&path, &aside).map_err(|error| cannot("move", &path, &error))?;
                    notices.push(format!(
                        "The list of your open tabs was damaged. Timora kept it as {} and opened \
                         every text it found.",
                        aside.display()
                    ));
                }
                from_texts(&mut texts)
            }
        };

        let mut names = HashMap::new();
        let mut tabs = Vec::new();
        for Entry { about, text } in list.tabs {
            let content = match &text {
                Some(name) => fs::read(folder.join(name))
                    .map_err(|error| error.to_string())
                    .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string())),
                None => Ok(String::new()),
            };
            let content = match content {
                Ok(content) => content,
                Err(error) => {
                    let name = text.unwrap_or_default();
                    let aside = folder.join(format!("{name}.damaged"));
                    // Missing, or still there under its old name.
                    let _ = fs::rename(folder.join(&name), &aside);
                    notices.push(format!(
                        "The text of “{} {}” could not be read: {error}. What is left of it is in \
                         {}.",
                        about.kind.untitled(),
                        about.named.unwrap_or(about.number),
                        folder.display()
                    ));
                    continue;
                }
            };
            if let Some(name) = text {
                texts.retain(|text| text.name != name);
                names.insert(about.id, (0, name));
            }
            tabs.push(KeptTab {
                about,
                text: Rope::from(content),
                revision: 0,
            });
        }
        if !is_damaged {
            // Left by a crash between two steps, so they are older or newer
            // copies of what is in the list, or belong to a closed tab.
            for text in texts {
                let _ = fs::remove_file(folder.join(text.name));
            }
        }
        let active = list.active;
        Ok((Tabs { tabs, active }, names))
    }

    /// Writes what changed. An older state than the last one is ignored.
    pub fn save(&mut self, state: u64, tabs: &Tabs) -> Result<(), String> {
        if state <= self.saved {
            return Ok(());
        }
        let root = self
            .root
            .clone()
            .ok_or("Timora could not find your data folder.")?;
        let error = |error: io::Error| cannot("write to", &root, &error);
        if self.own.is_none() {
            create_folder(&root).map_err(error)?;
            let _only_one = lock_root(&root).map_err(error)?;
            let path = root.join(Uuid::new_v4().to_string());
            create_folder(&path).map_err(error)?;
            self.own = claim(path).map_err(error)?;
        }
        let Some(own) = &self.own else {
            return Err("The folder for open tabs is in use.".into());
        };
        let path = own.path.clone();
        create_folder(&path).map_err(error)?;

        let mut entries = Vec::new();
        for tab in &tabs.tabs {
            let id = tab.about.id;
            let text = match self.written.get(&id) {
                _ if tab.text.len() == 0 => None,
                Some((revision, name)) if *revision == tab.revision => Some(name.clone()),
                _ => {
                    let name = format!("{id}-{}.txt", self.next_name);
                    self.next_name += 1;
                    write(&path.join(&name), tab.text.chunks()).map_err(error)?;
                    Some(name)
                }
            };
            entries.push((
                tab.revision,
                Entry {
                    about: tab.about.clone(),
                    text,
                },
            ));
        }
        let names = entries.iter().filter_map(|(revision, entry)| {
            let name = entry.text.clone()?;
            Some((entry.about.id, (*revision, name)))
        });
        let names: HashMap<_, _> = names.collect();
        let list = List {
            version: VERSION,
            active: tabs.active,
            tabs: entries.into_iter().map(|(_, entry)| entry).collect(),
        };
        let list = serde_json::to_string_pretty(&list).map_err(|failed| error(failed.into()))?;
        write(&path.join(LIST), std::iter::once(list.as_str())).map_err(error)?;

        // Only now is nothing left that needs the old ones.
        let old = std::mem::replace(&mut self.written, names);
        for (id, (_, name)) in old {
            let still_used = |(_, new): &(u64, String)| *new == name;
            if !self.written.get(&id).is_some_and(still_used) {
                let _ = fs::remove_file(path.join(name));
            }
        }
        if !self.absorbed.is_empty() {
            let _only_one = lock_root(&root).map_err(error)?;
            for folder in self.absorbed.drain(..) {
                remove_tabs(&folder.path);
            }
        }
        self.saved = state;
        Ok(())
    }
}

/// Removes a folder whose tabs are safe elsewhere. Damaged files in it stay.
fn remove_tabs(folder: &Path) {
    for text in text_files(folder).unwrap_or_default() {
        let _ = fs::remove_file(folder.join(text.name));
    }
    let _ = fs::remove_file(folder.join(LIST));
    let _ = fs::remove_file(folder.join(LOCK));
    // Fails if something else is in it.
    let _ = fs::remove_dir(folder);
}

struct TextFile {
    name: String,
    tab: Uuid,
    number: u64,
}

fn text_files(folder: &Path) -> io::Result<Vec<TextFile>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        let parts = name
            .strip_suffix(".txt")
            .and_then(|name| name.rsplit_once('-'));
        if let Some((tab, number)) = parts
            && let (Ok(tab), Ok(number)) = (tab.parse(), number.parse())
        {
            found.push(TextFile { name, tab, number });
        }
    }
    Ok(found)
}

/// A list of the newest text of every tab, when there is no other.
fn from_texts(texts: &mut [TextFile]) -> List {
    texts.sort_by_key(|text| std::cmp::Reverse(text.number));
    let mut tabs: Vec<Entry> = Vec::new();
    for text in texts {
        if tabs.iter().any(|tab| tab.about.id == text.tab) {
            continue;
        }
        tabs.push(Entry {
            about: About {
                id: text.tab,
                number: tabs.len() + 1,
                named: None,
                kind: Kind::Sql,
                decided: Decided::Content,
                file: None,
                connection: None,
                database: None,
            },
            text: Some(text.name.clone()),
        });
    }
    List {
        version: VERSION,
        active: 0,
        tabs,
    }
}

/// Lets only one Timora at a time take over or remove folders.
fn lock_root(root: &Path) -> io::Result<fs::File> {
    let lock = open_lock(&root.join(LOCK))?;
    lock.lock()?;
    Ok(lock)
}

/// `None` if a running Timora uses it.
fn claim(path: PathBuf) -> io::Result<Option<Claimed>> {
    let lock = open_lock(&path.join(LOCK))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(Claimed { path, _lock: lock })),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

fn open_lock(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    options.open(path)
}

/// Only for this user, because a script can contain secrets.
fn create_folder(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Replaces the file in one step. A temporary file is only for this user.
fn write<'a>(path: &Path, chunks: impl Iterator<Item = &'a str>) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut file = io::BufWriter::new(tempfile::NamedTempFile::new_in(folder)?);
    for chunk in chunks {
        file.write_all(chunk.as_bytes())?;
    }
    let file = file.into_inner().map_err(io::IntoInnerError::into_error)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn free_name(path: &Path) -> PathBuf {
    let mut candidate = path.with_extension("damaged.json");
    let mut number = 2;
    while candidate.exists() {
        candidate = path.with_extension(format!("damaged-{number}.json"));
        number += 1;
    }
    candidate
}

fn cannot(what: &str, path: &Path, error: &io::Error) -> String {
    format!("Couldn’t {what} {}: {error}.", path.display())
}

/// Writes the tabs shortly after they change, away from the UI thread.
pub struct Keeper {
    folder: Arc<Mutex<TabFolder>>,
    tabs: Tabs,
    /// Goes up with every change of `tabs`.
    state: u64,
    saved: u64,
    problem: Option<SharedString>,
    saving: Option<Task<()>>,
    _quit: Subscription,
}

impl Keeper {
    pub fn new(folder: TabFolder, cx: &mut Context<Self>) -> Self {
        Self {
            folder: Arc::new(Mutex::new(folder)),
            tabs: Tabs::default(),
            state: 0,
            saved: 0,
            problem: None,
            saving: None,
            // Also when the system ends the app, which does not close the window.
            _quit: cx.on_app_quit(|this, cx| {
                let save = this.save_now(cx);
                async move {
                    let _ = save.await;
                }
            }),
        }
    }

    /// Why the last attempt to write failed.
    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    pub fn keep(&mut self, tabs: Tabs, cx: &mut Context<Self>) {
        if self.tabs == tabs {
            return;
        }
        self.tabs = tabs;
        self.state += 1;
        if self.saving.is_some() {
            return;
        }
        self.saving = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DELAY).await;
                let Ok(save) = this.update(cx, |this, cx| this.save_now(cx)) else {
                    return;
                };
                let _ = save.await;
                let done = this.update(cx, |this, _| {
                    let done = this.saved == this.state || this.problem.is_some();
                    if done {
                        this.saving = None;
                    }
                    done
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    /// Whether everything is on disk.
    pub fn is_saved(&self) -> bool {
        self.saved == self.state
    }

    pub fn save_now(&mut self, cx: &mut Context<Self>) -> Task<Result<(), SharedString>> {
        if self.is_saved() {
            return Task::ready(Ok(()));
        }
        let (folder, tabs, state) = (Arc::clone(&self.folder), self.tabs.clone(), self.state);
        let write = cx.background_spawn(async move {
            let mut folder = folder.lock().unwrap_or_else(PoisonError::into_inner);
            folder.save(state, &tabs)
        });
        cx.spawn(async move |this, cx| {
            let result = write.await.map_err(SharedString::from);
            let _ = this.update(cx, |this, cx| {
                if result.is_ok() {
                    this.saved = this.saved.max(state);
                }
                let problem = result.clone().err();
                if this.problem != problem {
                    this.problem = problem;
                    cx.notify();
                }
            });
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(number: usize, text: &str) -> KeptTab {
        KeptTab {
            about: About {
                id: Uuid::new_v4(),
                number,
                named: None,
                kind: Kind::Sql,
                decided: Decided::Content,
                file: None,
                connection: None,
                database: None,
            },
            text: Rope::from(text),
            revision: 1,
        }
    }

    fn tabs(texts: &[&str]) -> Tabs {
        let texts = texts.iter().zip(1..);
        Tabs {
            tabs: texts.map(|(text, number)| tab(number, text)).collect(),
            active: 0,
        }
    }

    fn open(root: &Path) -> (TabFolder, Restored) {
        TabFolder::open(Some(root.to_owned()))
    }

    fn texts(restored: &Restored) -> Vec<String> {
        let tabs = restored.tabs.tabs.iter();
        tabs.map(|tab| tab.text.to_string()).collect()
    }

    /// The files of the only window.
    fn files(root: &Path) -> Vec<PathBuf> {
        let folders = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path());
        let [folder] = &folders.filter(|path| path.is_dir()).collect::<Vec<_>>()[..] else {
            panic!("expected one folder");
        };
        let files = fs::read_dir(folder).unwrap();
        files.map(|entry| entry.unwrap().path()).collect()
    }

    fn texts_on_disk(root: &Path) -> usize {
        let files = files(root);
        let is_text = |path: &&PathBuf| path.extension().is_some_and(|found| found == "txt");
        files.iter().filter(is_text).count()
    }

    #[test]
    fn nothing_is_created_before_there_is_something_to_keep() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("timora").join("tabs");
        let (_folder, restored) = open(&root);
        assert!(restored.tabs.tabs.is_empty() && restored.notice.is_none());
        assert!(!root.exists());
    }

    #[test]
    fn tabs_come_back_and_closed_ones_do_not() {
        let root = tempfile::tempdir().unwrap();
        let mut tabs = tabs(&["SELECT 'ş'\r\n", "", "two"]);
        tabs.active = 2;
        let (mut folder, _) = open(root.path());
        folder.save(1, &tabs).unwrap();
        tabs.tabs[2].text = Rope::from("changed");
        tabs.tabs[2].revision = 2;
        folder.save(2, &tabs).unwrap();
        assert_eq!(texts_on_disk(root.path()), 2, "old and empty ones are gone");
        drop(folder);

        let (mut folder, restored) = open(root.path());
        assert_eq!(texts(&restored), ["SELECT 'ş'\r\n", "", "changed"]);
        assert_eq!(restored.tabs.active, 2);
        assert_eq!(restored.tabs.tabs[2].about, tabs.tabs[2].about);

        let mut left = restored.tabs;
        left.tabs.remove(0);
        folder.save(1, &left).unwrap();
        assert_eq!(texts_on_disk(root.path()), 1);
        drop(folder);
        assert_eq!(texts(&open(root.path()).1), ["", "changed"]);
    }

    #[test]
    fn an_older_state_does_not_replace_a_newer_one() {
        let root = tempfile::tempdir().unwrap();
        let (mut folder, _) = open(root.path());
        folder.save(2, &tabs(&["new"])).unwrap();
        folder.save(1, &tabs(&["old"])).unwrap();
        drop(folder);
        assert_eq!(texts(&open(root.path()).1), ["new"]);
    }

    #[test]
    fn two_running_copies_do_not_touch_each_others_tabs() {
        let root = tempfile::tempdir().unwrap();
        let (mut one, _) = open(root.path());
        one.save(1, &tabs(&["one"])).unwrap();
        let (mut other, restored) = open(root.path());
        assert!(restored.tabs.tabs.is_empty() && restored.notice.is_none());
        other.save(1, &tabs(&["other", ""])).unwrap();
        one.save(2, &tabs(&["one again"])).unwrap();
        drop((one, other));

        // One window takes over the tabs of both.
        let (mut next, restored) = open(root.path());
        let mut found = texts(&restored);
        found.sort();
        found.retain(|text| !text.is_empty());
        assert_eq!(found, ["one again", "other"]);
        // A crash now must not lose or repeat anything.
        drop(next);
        (next, _) = open(root.path());
        next.save(1, &restored.tabs).unwrap();
        assert_eq!(texts_on_disk(root.path()), 2, "one folder is left");
        drop(next);
        assert_eq!(texts(&open(root.path()).1), texts(&restored));
    }

    #[test]
    fn a_damaged_list_is_kept_and_the_texts_come_back() {
        let root = tempfile::tempdir().unwrap();
        let (mut folder, _) = open(root.path());
        folder.save(1, &tabs(&["one", "two"])).unwrap();
        drop(folder);
        let files = files(root.path());
        let list = files.iter().find(|path| path.ends_with(LIST)).unwrap();
        fs::write(list, "{ \"version\": 1, \"ta").unwrap();

        let (mut folder, restored) = open(root.path());
        let mut found = texts(&restored);
        found.sort();
        assert_eq!(found, ["one", "two"]);
        let aside = list.with_extension("damaged.json");
        let notice = restored.notice.unwrap();
        assert!(notice.contains(&aside.display().to_string()), "{notice}");
        assert!(aside.exists());
        folder.save(1, &restored.tabs).unwrap();
        drop(folder);
        assert!(open(root.path()).1.notice.is_none(), "it says so once");
    }

    #[test]
    fn a_damaged_text_does_not_take_the_others_with_it() {
        let root = tempfile::tempdir().unwrap();
        let (mut folder, _) = open(root.path());
        let saved = tabs(&["one", "two"]);
        folder.save(1, &saved).unwrap();
        drop(folder);
        let id = saved.tabs[0].about.id.to_string();
        let files = files(root.path());
        let text = files
            .iter()
            .find(|path| path.display().to_string().contains(&id));
        fs::write(text.unwrap(), b"\xff\xfe\xfd").unwrap();

        let (_folder, restored) = open(root.path());
        assert_eq!(texts(&restored), ["two"]);
        assert!(restored.notice.unwrap().contains("“Query 1”"));
    }

    #[test]
    fn tabs_of_a_newer_version_are_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let newer = root.path().join("some-window");
        fs::create_dir(&newer).unwrap();
        fs::write(newer.join(LIST), r#"{ "version": 4 }"#).unwrap();

        let (mut folder, restored) = open(root.path());
        assert!(restored.notice.unwrap().contains("newer version"));
        folder.save(1, &tabs(&["mine"])).unwrap();
        let list = fs::read_to_string(newer.join(LIST)).unwrap();
        assert_eq!(list, r#"{ "version": 4 }"#);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_them() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("timora").join("tabs");
        let (mut folder, _) = open(&root);
        folder.save(1, &tabs(&["secret"])).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o700);
        for file in files(&root) {
            assert_eq!(mode(file.parent().unwrap()), 0o700);
            if !file.ends_with(LOCK) {
                assert_eq!(mode(&file), 0o600, "{}", file.display());
            }
        }
    }

    /// Also shows what the list looks like, so a change to it is deliberate.
    #[test]
    fn reads_the_first_format() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("7d444840-9dc0-41d1-b245-5ffdce74fad2");
        fs::create_dir(&folder).unwrap();
        let text = "67e55044-10b1-426f-9247-bb680e5fe0c8-3.txt";
        fs::write(folder.join(text), "[1]").unwrap();
        fs::write(
            folder.join(LIST),
            r#"{
              "version": 1,
              "active": 1,
              "tabs": [
                { "id": "f9168c5e-ceb2-4faa-b6bf-329bf39fa1e4", "number": 1 },
                {
                  "id": "67e55044-10b1-426f-9247-bb680e5fe0c8",
                  "number": 4,
                  "kind": "json",
                  "decided": "user",
                  "file": {
                    "path": "/tmp/a.json",
                    "stamp": { "size": 3, "modified": 1 },
                    "marked": false,
                    "changed": true
                  },
                  "connection": {
                    "id": "67e55044-10b1-426f-9247-bb680e5fe0c8",
                    "name": "Local",
                    "kind": "sqlserver",
                    "host": "localhost",
                    "port": 1433,
                    "user": "sa"
                  },
                  "database": "shop",
                  "text": "67e55044-10b1-426f-9247-bb680e5fe0c8-3.txt"
                }
              ]
            }"#,
        )
        .unwrap();
        let (_folder, restored) = open(root.path());
        assert_eq!(restored.notice, None);
        assert_eq!(texts(&restored), ["", "[1]"]);
        let about = &restored.tabs.tabs[1].about;
        assert_eq!((about.kind, about.decided), (Kind::Json, Decided::User));
        assert!(about.file.as_ref().unwrap().changed);
        assert_eq!(about.connection.as_ref().unwrap().name, "Local");
    }
}
