//! Saved connections: the list, its file, the passwords and the form.

mod file;
mod form;
mod passwords;

use std::{rc::Rc, sync::Arc};

use gpui_kit::{AppContext as _, Context, SharedString, Task, actions};
use secrecy::SecretString;
use timora_core::{
    Answer, Capabilities, ConnectionOptions, ConnectionString, DatabaseKind, Driver, DriverError,
    DriverRuntime, ErrorKind, EventKind, Events, Highlighter, RequestHandle, Session,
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
    driver: Arc<dyn Driver>,
}

impl Connections {
    /// Starts reading the file.
    pub fn new(
        file: ConnectionFile,
        passwords: Rc<dyn Passwords>,
        runtime: DriverRuntime,
        driver: Arc<dyn Driver>,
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
            driver,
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

    /// The database a new connection is for.
    pub fn kind(&self) -> DatabaseKind {
        self.driver.kind()
    }

    pub fn capabilities(&self) -> Capabilities {
        self.driver.capabilities()
    }

    /// The name and the port in what the user wrote as the server.
    fn server(&self, text: &str) -> Result<(String, Option<u16>), &'static str> {
        self.driver.server(text)
    }

    /// `None` if the text is not a connection string. An error never repeats it.
    fn connection_string(&self, text: &str) -> Option<Result<ConnectionString, String>> {
        self.driver.connection_string(text)
    }

    /// Starts connecting, to see whether it works.
    pub fn test(&self, options: ConnectionOptions) -> Opened {
        self.runtime.open(Arc::clone(&self.driver), options)
    }

    /// Whether running this query a second time is certain to change nothing.
    pub fn only_reads(&self, query: &str) -> bool {
        self.driver.only_reads(query)
    }

    /// Colours for the text of a query.
    pub fn highlighter(&self) -> Option<&'static dyn Highlighter> {
        self.driver.highlighter()
    }

    /// Reads the password and starts connecting. Dropping the task stops both.
    pub fn open(
        &self,
        connection: &SavedConnection,
        cx: &mut Context<Self>,
    ) -> Task<Result<Opened, Problem>> {
        let load_password = self.passwords.load(connection.id, cx);
        let connection = connection.clone();
        cx.spawn(async move |this, cx| {
            let password = load_password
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
                })?;
            let options = ConnectionOptions {
                host: connection.host,
                port: connection.port,
                database: connection.database,
                user: connection.user,
                password,
                trust_server_certificate: connection.trust_server_certificate,
            };
            this.update(cx, |this, _| this.test(options))
                .map_err(|_| Problem::from(&DriverError::connection_lost()))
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

    /// Saves the password first, so that no connection is listed without one.
    pub fn add(
        &mut self,
        connection: SavedConnection,
        password: &SecretString,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SharedString>> {
        let id = connection.id;
        let save_password = self.passwords.save(id, &connection.user, password, cx);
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
                    // The user already sees why saving failed.
                    let _ = cx.update(|cx| passwords.delete(id, cx)).await;
                    Err(error.into())
                }
            }
        })
    }

    /// Changes a saved connection. Without a password the saved one stays, and is
    /// not read. If the keychain refuses a new one, the old details come back.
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
            let replace = |connection| {
                let file = Arc::clone(&file);
                cx.background_spawn(async move { file.replace(connection) })
            };
            let (mut loaded, before) = replace(connection).await?;
            let mut result = Ok(());
            if let Some(password) = password {
                let save = cx.update(|cx| passwords.save(id, &user, &password, cx));
                if let Err(error) = save.await {
                    let refused = format!("The system keychain did not save the password. {error}");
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
        let delete_password = self.passwords.delete(id, cx);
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
