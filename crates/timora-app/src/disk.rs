//! Files in which Timora keeps what the user should find again.
//!
//! All functions here wait for the disk, so they must not run on the UI thread,
//! except those of [`Stored`]. Errors are meant for the user.

use std::{
    fs,
    io::{self, Write as _},
    mem,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use gpui_kit::{AppContext as _, Context, SharedString, Subscription};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The user's own data folder. Not the one for configuration, which people copy
/// between computers.
pub fn data_folder() -> Option<PathBuf> {
    let folder = match cfg!(target_os = "linux") {
        true => "timora",
        false => "Timora",
    };
    dirs::data_local_dir().map(|data| data.join(folder))
}

/// Only for this user, because a script can contain secrets.
pub fn create_folder(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Replaces the file in one step. A temporary file is only for this user.
pub fn write<'a>(path: &Path, chunks: impl Iterator<Item = &'a str>) -> io::Result<()> {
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

pub fn open_lock(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    options.open(path)
}

/// A name for a damaged file, next to where it was.
pub fn free_name(path: &Path) -> PathBuf {
    let mut candidate = path.with_extension("damaged.json");
    let mut number = 2;
    while candidate.exists() {
        candidate = path.with_extension(format!("damaged-{number}.json"));
        number += 1;
    }
    candidate
}

pub fn cannot(what: &str, path: &Path, error: &io::Error) -> String {
    format!("Couldn’t {what} {}: {error}.", path.display())
}

/// Raise this when an older Timora would misread one of these files.
const VERSION: u32 = 1;

#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct Contents<T> {
    version: u32,
    #[serde(flatten)]
    value: T,
}

type Step<T> = Box<dyn FnOnce(&mut T) + Send>;

/// A file that is changed in steps. Each step is applied to what is in the file at
/// that moment, so that two running Timoras do not undo each other's changes.
struct StepFile<T> {
    /// `None` keeps nothing.
    path: Option<PathBuf>,
    waiting: Mutex<Vec<Step<T>>>,
    /// Steps are written in the order in which they were made.
    turn: Mutex<()>,
}

impl<T: Default + Serialize + DeserializeOwned> StepFile<T> {
    /// Writes the steps that wait, and returns what the file holds then.
    fn flush(&self) -> Result<Option<T>, String> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let steps = mem::take(&mut *waiting);
        drop(waiting);
        let Some(path) = &self.path else {
            return Ok(None);
        };
        if steps.is_empty() {
            return self.read(path).map(Some);
        }
        let error = |error: io::Error| cannot("write to", path, &error);
        if let Some(folder) = path.parent() {
            create_folder(folder).map_err(error)?;
        }
        let lock = open_lock(&path.with_extension("lock")).map_err(error)?;
        lock.lock().map_err(error)?;
        let mut value = self.read(path)?;
        for step in steps {
            step(&mut value);
        }
        let contents = Contents {
            version: VERSION,
            value,
        };
        let json = serde_json::to_string(&contents).map_err(|failed| error(failed.into()))?;
        write(path, std::iter::once(json.as_str())).map_err(error)?;
        Ok(Some(contents.value))
    }

    /// A damaged file is moved away, so that nothing overwrites it.
    fn read(&self, path: &Path) -> Result<T, String> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(error) => return Err(cannot("read", path, &error)),
        };
        if serde_json::from_slice::<Header>(&bytes).is_ok_and(|header| header.version > VERSION) {
            return Err(format!(
                "{} was written by a newer version of Timora. Update Timora to use it.",
                path.display()
            ));
        }
        match serde_json::from_slice::<Contents<T>>(&bytes) {
            Ok(contents) => Ok(contents.value),
            Err(_) => {
                fs::rename(path, free_name(path)).map_err(|error| cannot("move", path, &error))?;
                Ok(T::default())
            }
        }
    }
}

/// A value that is the same at the next start. It is there at once, and what the
/// file holds follows a moment later.
pub struct Stored<T> {
    value: T,
    file: Arc<StepFile<T>>,
    /// How many times the file was asked for.
    asked: usize,
    problem: Option<SharedString>,
    _quit: Subscription,
}

impl<T: Default + Serialize + DeserializeOwned + Send + 'static> Stored<T> {
    pub fn new(path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut stored = Self {
            value: T::default(),
            file: Arc::new(StepFile {
                path,
                waiting: Mutex::default(),
                turn: Mutex::default(),
            }),
            asked: 0,
            problem: None,
            _quit: cx.on_app_quit(|this, cx| {
                let file = Arc::clone(&this.file);
                let flush = cx.background_spawn(async move { file.flush() });
                async move {
                    let _ = flush.await;
                }
            }),
        };
        stored.flush(cx);
        stored
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    /// Why it will not be there at the next start.
    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    /// Makes a change here and in the file.
    pub fn change(&mut self, step: impl Fn(&mut T) + Send + 'static, cx: &mut Context<Self>) {
        step(&mut self.value);
        let mut waiting = self
            .file
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        waiting.push(Box::new(step));
        drop(waiting);
        self.flush(cx);
        cx.notify();
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        self.asked += 1;
        let (asked, file) = (self.asked, Arc::clone(&self.file));
        let flush = cx.background_spawn(async move { file.flush() });
        cx.spawn(async move |this, cx| {
            let result = flush.await;
            let _ = this.update(cx, |this, cx| {
                // Another change was made meanwhile, and its answer will follow.
                if this.asked != asked {
                    return;
                }
                match result {
                    Ok(value) => {
                        this.problem = None;
                        if let Some(value) = value {
                            this.value = value;
                        }
                    }
                    Err(error) => this.problem = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Numbers {
        numbers: Vec<u32>,
    }

    fn file(path: &Path) -> StepFile<Numbers> {
        StepFile {
            path: Some(path.to_owned()),
            waiting: Mutex::default(),
            turn: Mutex::default(),
        }
    }

    fn add(file: &StepFile<Numbers>, number: u32) {
        let step: Step<Numbers> = Box::new(move |all| all.numbers.push(number));
        file.waiting.lock().unwrap().push(step);
    }

    #[test]
    fn two_windows_keep_the_changes_of_each_other() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new/numbers.json");
        let (one, other) = (file(&path), file(&path));
        assert_eq!(one.flush().unwrap(), Some(Numbers::default()));
        assert!(!path.exists(), "nothing to write yet");
        add(&one, 1);
        add(&other, 2);
        add(&one, 3);
        one.flush().unwrap();
        let all = other.flush().unwrap().unwrap();
        assert_eq!(all.numbers, [1, 3, 2]);
        assert_eq!(one.flush().unwrap(), Some(all));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_overwritten() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("numbers.json");
        fs::write(&path, r#"{"version": 99, "other": 1}"#).unwrap();
        let newer = file(&path);
        add(&newer, 1);
        assert!(newer.flush().unwrap_err().contains("newer version"));
        assert!(fs::read_to_string(&path).unwrap().contains("99"));

        fs::write(&path, "{").unwrap();
        let damaged = file(&path);
        add(&damaged, 1);
        assert_eq!(damaged.flush().unwrap().unwrap().numbers, [1]);
        let aside = folder.path().join("numbers.damaged.json");
        assert_eq!(fs::read_to_string(aside).unwrap(), "{");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("numbers.json");
        let file = file(&path);
        add(&file, 1);
        file.flush().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }
}
