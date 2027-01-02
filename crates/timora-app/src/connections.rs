//! Saved connections: the list, its file, the passwords and the form.

mod file;
mod form;
mod passwords;

use std::{rc::Rc, sync::Arc};

use gpui_kit::{AppContext as _, Context, SharedString, Task, actions};
use secrecy::SecretString;
use timora_core::{
    Answer, Capabilities, ConnectionOptions, ConnectionString, DatabaseKind, Driver, DriverError,
    DriverRuntime, ErrorKind, EventKind, Events, Folder, FolderParent, Highlighter,
    MongoDbSettings, QueryLanguage, RequestHandle, Session, Table, Unconditional,
};

pub use file::{ConnectionFile, ConnectionId, SavedConnection};
pub use form::open_form;
pub use passwords::{Keychain, Passwords};

use file::Loaded;

actions!(connections, [AddConnection]);

/// What went wrong, in a few words and in full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub title: &'static str,
    pub message: SharedString,
}

impl Problem {
    pub fn unexpected_answer() -> Self {
        Self {
            title: "Unexpected answer",
            message: "The database driver answered something else than it was asked.".into(),
        }
    }

    fn password(message: String) -> Self {
        Self {
            title: "No password",
            message: message.into(),
        }
    }
}

impl From<&DriverError> for Problem {
    fn from(error: &DriverError) -> Self {
        let title = match error.kind {
            ErrorKind::Connect => "Couldn’t reach the server",
            ErrorKind::File => "Couldn’t open the file",
            ErrorKind::Certificate => "The server’s certificate is not trusted",
            ErrorKind::Authentication => "Sign-in failed",
            ErrorKind::ConnectionLost => "Connection lost",
            ErrorKind::Cancelled => "Cancelled",
            ErrorKind::Server | ErrorKind::Unsupported | ErrorKind::Internal => "Couldn’t load",
        };
        let end = match error.message.ends_with('.') {
            true => "",
            false => ".",
        };
        Self {
            title,
            message: format!("{}{end}", error.message).into(),
        }
    }
}

const UNSUPPORTED: &str = "This version of Timora cannot connect to this kind of database.";

/// A session, its connection attempt and what it reports.
pub type Opened = (Session, RequestHandle, Events);

/// The saved connections, and what is needed to test and change them.
pub struct Connections {
    /// `None` until the file has been read.
    list: Option<Vec<SavedConnection>>,
    /// The file could not be read, so `list` says nothing about it.
    unreadable: bool,
    /// Which state of the file `list` shows.
    revision: u64,
    /// Something about the file the user has to know.
    notice: Option<SharedString>,
    file: Arc<ConnectionFile>,
    passwords: Rc<dyn Passwords>,
    runtime: DriverRuntime,
    /// One for each kind of database, in the order the form offers them.
    drivers: Vec<Arc<dyn Driver>>,
}

impl Connections {
    /// Starts reading the file.
    pub fn new(
        file: ConnectionFile,
        passwords: Rc<dyn Passwords>,
        runtime: DriverRuntime,
        drivers: Vec<Arc<dyn Driver>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let file = Arc::new(file);
        let load = cx.background_spawn({
            let file = Arc::clone(&file);
            async move { file.load() }
        });
        cx.spawn(async move |this, cx| {
            let loaded = load.await;
            // Fails only when the app is closing.
            let _ = this.update(cx, |this, cx| match loaded {
                Ok(loaded) => this.show(loaded, cx),
                Err(error) => {
                    this.list.get_or_insert_default();
                    this.unreadable = true;
                    this.notice = Some(error.into());
                    cx.notify();
                }
            });
        })
        .detach();
        Self {
            list: None,
            unreadable: false,
            revision: 0,
            notice: None,
            file,
            passwords,
            runtime,
            drivers,
        }
    }

    pub fn list(&self) -> Option<&[SavedConnection]> {
        self.list.as_deref()
    }

    /// Whether a connection that is not in the list may still exist.
    pub fn is_unreadable(&self) -> bool {
        self.unreadable
    }

    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    pub fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    /// The databases a new connection can be for.
    fn kinds(&self) -> impl Iterator<Item = DatabaseKind> {
        self.drivers.iter().map(|driver| driver.kind())
    }

    /// `None` for a database that only another version of Timora supports.
    fn driver(&self, kind: DatabaseKind) -> Option<&Arc<dyn Driver>> {
        self.drivers.iter().find(|driver| driver.kind() == kind)
    }

    pub fn capabilities(&self, kind: DatabaseKind) -> Option<Capabilities> {
        self.driver(kind).map(|driver| driver.capabilities())
    }

    /// The name and the port in what the user wrote as the server.
    fn server(
        &self,
        kind: DatabaseKind,
        text: &str,
    ) -> Result<(String, Option<u16>), &'static str> {
        match self.driver(kind) {
            Some(driver) => driver.server(text),
            None => Err(UNSUPPORTED),
        }
    }

    fn check_settings(&self, kind: DatabaseKind, settings: &MongoDbSettings) -> Result<(), String> {
        match self.driver(kind) {
            Some(driver) => driver.check_settings(settings),
            None => Err(UNSUPPORTED.into()),
        }
    }

    /// What a connection string says and which database it is for. `None` if the
    /// text is something else. An error never repeats it.
    fn connection_string(
        &self,
        text: &str,
    ) -> Option<(DatabaseKind, Result<ConnectionString, String>)> {
        let mut drivers = self.drivers.iter();
        drivers.find_map(|driver| Some((driver.kind(), driver.connection_string(text)?)))
    }

    /// Starts connecting, to see whether it works.
    pub fn test(&self, kind: DatabaseKind, options: ConnectionOptions) -> Result<Opened, Problem> {
        let driver = self.driver(kind).ok_or_else(|| Problem {
            title: "Database not supported",
            message: UNSUPPORTED.into(),
        })?;
        Ok(self.runtime.open(Arc::clone(driver), options))
    }

    /// Whether running this query a second time is certain to change nothing.
    pub fn only_reads(&self, kind: DatabaseKind, query: &str) -> bool {
        self.driver(kind)
            .is_some_and(|driver| driver.only_reads(query))
    }

    /// The statements of a query that change or delete rows without a condition.
    pub fn unconditional(&self, kind: DatabaseKind, query: &str) -> Vec<Unconditional> {
        self.driver(kind)
            .map(|driver| driver.unconditional(query))
            .unwrap_or_default()
    }

    /// The folders at a place of such a database.
    pub fn folders(&self, kind: DatabaseKind, parent: FolderParent) -> &'static [Folder] {
        self.driver(kind)
            .map_or(&[], |driver| driver.folders(parent))
    }

    /// A query that shows what is in a table, if the interface should offer it.
    pub fn browse(&self, kind: DatabaseKind, table: &Table) -> Option<String> {
        self.driver(kind)?.browse(table)
    }

    /// What knows the text of a query. Without a connection it is the first database
    /// that has this language.
    pub fn language(
        &self,
        kind: Option<DatabaseKind>,
        language: QueryLanguage,
    ) -> Option<&Arc<dyn Driver>> {
        let mut drivers = self.drivers.iter();
        match kind {
            Some(kind) => self.driver(kind),
            None => drivers.find(|driver| driver.capabilities().query_language == language),
        }
    }

    /// Colours for the text of a query.
    pub fn highlighter(
        &self,
        kind: Option<DatabaseKind>,
        language: QueryLanguage,
    ) -> Option<&'static dyn Highlighter> {
        self.language(kind, language)?.highlighter()
    }

    /// Reads the password and starts connecting. Dropping the task stops both.
    pub fn open(
        &self,
        connection: &SavedConnection,
        cx: &mut Context<Self>,
    ) -> Task<Result<Opened, Problem>> {
        // Without a user there is no password, and nothing to ask the keychain.
        let load_password = connection
            .has_password()
            .then(|| self.passwords.load(connection.id, cx));
        let connection = connection.clone();
        cx.spawn(async move |this, cx| {
            let password = match load_password {
                Some(load) => load
                    .await
                    .map_err(|error| {
                        Problem::password(format!(
                            "The system keychain did not give the password. {error}"
                        ))
                    })?
                    .ok_or_else(|| {
                        Problem::password(
                            "The system keychain has no password for this connection. Edit the \
                             connection and enter it again."
                                .into(),
                        )
                    })?,
                None => SecretString::default(),
            };
            let (kind, options) = (connection.kind, connection.options(password));
            this.update(cx, |this, _| this.test(kind, options))
                .map_err(|_| Problem::from(&DriverError::connection_lost()))?
        })
    }

    /// Lists the databases on a connection to `database` that is closed after it.
    /// For servers where the open connection sees only its own database.
    pub fn list_from(
        &self,
        connection: &SavedConnection,
        database: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<String>, Problem>> {
        let mut connection = connection.clone();
        connection.database = Some(database);
        let opening = self.open(&connection, cx);
        cx.spawn(async move |_, _| {
            let (session, connecting, mut events) = opening.await?;
            let listing = session.list_databases();
            loop {
                let event = events.recv().await.ok_or_else(DriverError::connection_lost);
                let event = event.map_err(|error| Problem::from(&error))?;
                let EventKind::Finished(result) = event.kind else {
                    continue;
                };
                // The first failure is the reason for any later one.
                let answer = result.map_err(|error| Problem::from(&error))?;
                if event.request == listing.id() {
                    drop(connecting);
                    return match answer {
                        Answer::Databases(names) => Ok(names),
                        _ => Err(Problem::unexpected_answer()),
                    };
                }
            }
        })
    }

    /// Saves the password first, so that no connection is listed without the one
    /// it needs.
    pub fn add(
        &mut self,
        connection: SavedConnection,
        password: Option<&SecretString>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SharedString>> {
        let id = connection.id;
        let save_password = password.map_or_else(
            || Task::ready(Ok(())),
            |password| self.passwords.save(id, &connection.user, password, cx),
        );
        let has_password = password.is_some();
        let passwords = Rc::clone(&self.passwords);
        let file = Arc::clone(&self.file);
        cx.spawn(async move |this, cx| {
            save_password.await.map_err(|error| {
                format!("The system keychain did not save the password. {error}")
            })?;
            let changed = cx
                .background_spawn(async move { file.change(|list| list.push(connection)) })
                .await;
            match changed {
                Ok(loaded) => {
                    let _ = this.update(cx, |this, cx| this.show(loaded, cx));
                    Ok(())
                }
                Err(error) => {
                    if has_password {
                        // The user already sees why saving failed.
                        let _ = cx.update(|cx| passwords.delete(id, cx)).await;
                    }
                    Err(error.into())
                }
            }
        })
    }

    /// Changes a saved connection. Without a password the saved one stays, and is
    /// not read, unless the connection no longer has a user. Then it is deleted.
    /// If the keychain refuses, the old details come back.
    ///
    /// The file comes first, because it can be put back without knowing a
    /// secret. The old password would have to be read for that.
    pub fn change(
        &mut self,
        connection: SavedConnection,
        password: Option<SecretString>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SharedString>> {
        let passwords = Rc::clone(&self.passwords);
        let file = Arc::clone(&self.file);
        cx.spawn(async move |this, cx| {
            let (id, user) = (connection.id, connection.user.clone());
            let has_password = connection.has_password();
            let replace = |connection| {
                let file = Arc::clone(&file);
                cx.background_spawn(async move { file.replace(connection) })
            };
            let (mut loaded, before) = replace(connection).await?;
            let mut result = Ok(());
            let (what, keychain) = match password {
                Some(password) => {
                    let save = cx.update(|cx| passwords.save(id, &user, &password, cx));
                    ("save", Some(save))
                }
                None if before.has_password() && !has_password => {
                    ("delete", Some(cx.update(|cx| passwords.delete(id, cx))))
                }
                None => ("", None),
            };
            if let Some(keychain) = keychain
                && let Err(error) = keychain.await
            {
                let refused = format!("The system keychain did not {what} the password. {error}");
                result = Err(match replace(before).await {
                    Ok((restored, _)) => {
                        loaded = restored;
                        refused
                    }
                    Err(error) => format!(
                        "{refused} The other changes were saved and could not be undone. {error}"
                    ),
                });
            }
            let _ = this.update(cx, |this, cx| this.show(loaded, cx));
            result.map_err(SharedString::from)
        })
    }

    /// Deletes the password first. If that fails the connection stays, so the
    /// user can try again and no password is left behind unseen.
    pub fn delete(
        &mut self,
        id: ConnectionId,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SharedString>> {
        // One that is not in the list may have a password as well.
        let mut saved = self.list.iter().flatten();
        let saved = saved.find(|connection| connection.id == id);
        let delete_password = match saved.is_none_or(SavedConnection::has_password) {
            true => self.passwords.delete(id, cx),
            false => Task::ready(Ok(())),
        };
        let file = Arc::clone(&self.file);
        cx.spawn(async move |this, cx| {
            delete_password.await.map_err(|error| {
                format!("The system keychain did not delete the password. {error}")
            })?;
            let loaded = cx
                .background_spawn(async move {
                    file.change(|list| list.retain(|connection| connection.id != id))
                })
                .await?;
            let _ = this.update(cx, |this, cx| this.show(loaded, cx));
            Ok(())
        })
    }

    fn show(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        if let Some(path) = loaded.set_aside {
            self.notice = Some(
                format!(
                    "The file with your connections was damaged. Timora kept it as {} and \
                     started a new list.",
                    path.display()
                )
                .into(),
            );
        }
        // Two changes can finish in one order and arrive here in the other.
        if loaded.revision >= self.revision {
            self.revision = loaded.revision;
            self.list = Some(loaded.connections);
            self.unreadable = false;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
