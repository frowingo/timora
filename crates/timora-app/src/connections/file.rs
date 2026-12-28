//! The file with everything about a connection that is not secret.

use std::{
    fmt, fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use timora_core::{ConnectionOptions, DatabaseKind, MongoDbSettings};
use uuid::Uuid;

/// Raise this when an older Timora could no longer read the file, or would lose
/// something by writing it.
///
/// 2 added the settings of MongoDB.
const VERSION: u32 = 2;

/// Never changes or repeats, because the password is stored under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConnectionId(Uuid);

impl ConnectionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl fmt::Display for ConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A connection without its password, which is in the system keychain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedConnection {
    pub id: ConnectionId,
    pub name: String,
    pub kind: DatabaseKind,
    /// The path, for a database that is a file.
    pub host: String,
    /// 0 for a database that is a file.
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    /// Empty without sign-in: for a file, and for some servers of MongoDB.
    pub user: String,
    #[serde(default)]
    pub trust_server_certificate: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub mongodb: MongoDbSettings,
}

fn is_default(settings: &MongoDbSettings) -> bool {
    *settings == MongoDbSettings::default()
}

impl SavedConnection {
    /// Whether a session opened with one is what the other would open. If not,
    /// a session that stays open after a change is somewhere else than the
    /// connection now says. The database only matters for new sessions.
    pub fn leads_to_same_place(&self, other: &Self) -> bool {
        let place = |one: &Self| {
            let Self {
                kind,
                host,
                port,
                user,
                mongodb,
                ..
            } = one.clone();
            (kind, host, port, user, mongodb)
        };
        place(self) == place(other)
    }

    /// Whether there is a password for it in the keychain.
    pub fn has_password(&self) -> bool {
        self.kind.has_account_key() || !self.user.is_empty()
    }

    pub fn options(self, password: SecretString) -> ConnectionOptions {
        ConnectionOptions {
            host: self.host,
            port: self.port,
            database: self.database,
            user: self.user,
            password,
            trust_server_certificate: self.trust_server_certificate,
            mongodb: self.mongodb,
        }
    }

    /// Where it leads, for a sentence: `localhost:1433 as sa`, or the path of a file.
    pub fn place(&self) -> String {
        let Self {
            host, port, user, ..
        } = self;
        // The servers of a replica set have their own ports, and DNS knows
        // those behind a `mongodb+srv` name.
        let has_no_port = self.kind.is_file() || self.mongodb.srv || host.contains(',');
        let mut place = match has_no_port {
            true => host.clone(),
            false => format!("{host}:{port}"),
        };
        if !user.is_empty() {
            place.push_str(&format!(" as {user}"));
        }
        place
    }
}

#[derive(Deserialize)]
struct Header {
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct Contents {
    version: u32,
    connections: Vec<SavedConnection>,
}

/// Reads and writes the file. The methods wait for the disk, so they must not
/// run on the UI thread. Errors are meant for the user.
pub struct ConnectionFile {
    path: Option<PathBuf>,
    /// Counts reads and changes, and lets only one happen at a time.
    revision: Mutex<u64>,
}

/// The state of the file after reading or changing it.
#[derive(Debug)]
pub struct Loaded {
    pub connections: Vec<SavedConnection>,
    pub revision: u64,
    /// Where the previous file is now, if it could not be understood.
    pub set_aside: Option<PathBuf>,
}

impl ConnectionFile {
    /// The file in the user's configuration folder.
    pub fn in_config_folder() -> Self {
        let folder = if cfg!(target_os = "linux") {
            "timora"
        } else {
            "Timora"
        };
        Self {
            path: dirs::config_dir().map(|config| config.join(folder).join("connections.json")),
            revision: Mutex::new(0),
        }
    }

    #[cfg(test)]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            revision: Mutex::new(0),
        }
    }

    pub fn load(&self) -> Result<Loaded, String> {
        self.access(|_| false)
    }

    /// Reads the file again, changes the list and writes it. Reading again
    /// keeps what another window of Timora has saved in the meantime.
    pub fn change(&self, change: impl FnOnce(&mut Vec<SavedConnection>)) -> Result<Loaded, String> {
        self.access(|connections| {
            change(connections);
            true
        })
    }

    /// Replaces the connection with the same identity, and returns the old one.
    pub fn replace(&self, changed: SavedConnection) -> Result<(Loaded, SavedConnection), String> {
        let mut before = None;
        let loaded = self.access(|connections| {
            let mut saved = connections.iter_mut();
            before = saved
                .find(|saved| saved.id == changed.id)
                .map(|saved| std::mem::replace(saved, changed));
            before.is_some()
        })?;
        let before = before.ok_or("This connection was deleted in the meantime.")?;
        Ok((loaded, before))
    }

    /// `change` says whether to write the list.
    fn access(
        &self,
        change: impl FnOnce(&mut Vec<SavedConnection>) -> bool,
    ) -> Result<Loaded, String> {
        let mut revision = self.revision.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self
            .path
            .as_deref()
            .ok_or("Timora could not find your configuration folder.")?;

        let (mut connections, set_aside) = read(path)?;
        if change(&mut connections) {
            write(path, &connections)
                .map_err(|error| format!("Couldn’t write {}: {error}", path.display()))?;
        }
        *revision += 1;
        Ok(Loaded {
            connections,
            revision: *revision,
            set_aside,
        })
    }
}

/// Moves a damaged file out of the way instead of overwriting it later. A file
/// that may be fine, but cannot be read now, stays and is an error.
fn read(path: &Path) -> Result<(Vec<SavedConnection>, Option<PathBuf>), String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), None)),
        Err(error) => return Err(format!("Couldn’t read {}: {error}", path.display())),
    };
    if serde_json::from_slice::<Header>(&bytes).is_ok_and(|header| header.version > VERSION) {
        return Err(format!(
            "{} was written by a newer version of Timora. Update Timora to use it.",
            path.display()
        ));
    }
    if let Ok(contents) = serde_json::from_slice::<Contents>(&bytes) {
        return Ok((contents.connections, None));
    }
    let set_aside = free_name(path);
    fs::rename(path, &set_aside).map_err(|error| {
        format!(
            "{} is damaged and could not be moved: {error}",
            path.display()
        )
    })?;
    Ok((Vec::new(), Some(set_aside)))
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

/// Replaces the file in one step, so a crash leaves the old or the new one.
fn write(path: &Path, connections: &[SavedConnection]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let contents = serde_json::to_vec_pretty(&Contents {
        version: VERSION,
        connections: connections.to_vec(),
    })?;
    let temporary = path.with_extension("json.new");
    let mut file = fs::File::create(&temporary)?;
    file.write_all(&contents)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(name: &str) -> SavedConnection {
        SavedConnection {
            id: ConnectionId::new(),
            name: name.into(),
            kind: DatabaseKind::SqlServer,
            host: "db.example.com".into(),
            port: 1433,
            database: Some("sales".into()),
            user: "reader".into(),
            trust_server_certificate: false,
            mongodb: MongoDbSettings::default(),
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_list_and_is_not_created() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("timora").join("connections.json");

        let loaded = ConnectionFile::at(&path).load().unwrap();

        assert!(loaded.connections.is_empty());
        assert!(loaded.set_aside.is_none());
        assert!(!path.exists());
    }

    #[test]
    fn changes_survive_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("timora").join("connections.json");
        let (first, second) = (connection("first"), connection("second"));

        let file = ConnectionFile::at(&path);
        file.change(|list| list.push(first.clone())).unwrap();
        file.change(|list| list.push(second.clone())).unwrap();
        let loaded = ConnectionFile::at(&path).load().unwrap();
        assert_eq!(loaded.connections, [first.clone(), second.clone()]);

        file.change(|list| list.retain(|saved| saved.id != first.id))
            .unwrap();
        let loaded = ConnectionFile::at(&path).load().unwrap();
        assert_eq!(loaded.connections, [second]);
    }

    #[test]
    fn two_windows_keep_each_others_connections() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("connections.json");
        let (one, other) = (ConnectionFile::at(&path), ConnectionFile::at(&path));
        one.load().unwrap();

        other.change(|list| list.push(connection("a"))).unwrap();
        let loaded = one.change(|list| list.push(connection("b"))).unwrap();

        assert_eq!(loaded.connections.len(), 2);
    }

    #[test]
    fn every_damaged_file_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("connections.json");
        let file = ConnectionFile::at(&path);

        for damaged in ["{ \"version\": 1, \"connections\": [", "", "[]"] {
            fs::write(&path, damaged).unwrap();
            let loaded = file.load().unwrap();
            assert!(loaded.connections.is_empty());
            let kept = loaded.set_aside.unwrap();
            assert_eq!(fs::read_to_string(kept).unwrap(), damaged);
        }

        file.change(|list| list.push(connection("new"))).unwrap();
        // The three damaged files and the new one.
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 4);
    }

    #[test]
    fn a_file_from_a_newer_version_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("connections.json");
        let newer = r#"{ "version": 3, "folders": [] }"#;
        fs::write(&path, newer).unwrap();
        let file = ConnectionFile::at(&path);

        assert!(file.load().unwrap_err().contains("newer version"));
        assert!(file.change(|list| list.clear()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);
    }

    /// Also shows what the file looks like, so a change to it is deliberate.
    #[test]
    fn reads_the_first_format() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("connections.json");
        fs::write(
            &path,
            r#"{
              "version": 1,
              "connections": [{
                "id": "67e55044-10b1-426f-9247-bb680e5fe0c8",
                "name": "Local",
                "kind": "sqlserver",
                "host": "localhost",
                "port": 1433,
                "user": "sa"
              }]
            }"#,
        )
        .unwrap();

        let loaded = ConnectionFile::at(&path).load().unwrap();

        let [connection] = loaded.connections.as_slice() else {
            panic!("expected one connection, got {loaded:?}");
        };
        assert_eq!(connection.kind, DatabaseKind::SqlServer);
        assert_eq!(connection.database, None);
        assert!(!connection.trust_server_certificate);
    }
}
