//! Saved connections: the list, its file, the passwords and the form.

mod file;
mod form;
mod passwords;

use std::{rc::Rc, sync::Arc};

use gpui_kit::{AppContext as _, Context, SharedString, Task, actions};
use secrecy::SecretString;
use timora_core::{
    ConnectionOptions, DatabaseKind, Driver, DriverRuntime, Events, RequestHandle, Session,
};

pub use file::{ConnectionFile, ConnectionId, SavedConnection};
pub use form::open_form;
pub use passwords::{Keychain, Passwords};

use file::Loaded;

actions!(connections, [AddConnection]);

/// The saved connections, and what is needed to test and change them.
pub struct Connections {
    /// `None` until the file has been read.
    list: Option<Vec<SavedConnection>>,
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
                    this.notice = Some(error.into());
                    cx.notify();
                }
            });
        })
        .detach();
        Self {
            list: None,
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

    /// Starts connecting, to see whether it works.
    pub fn test(&self, options: ConnectionOptions) -> (Session, RequestHandle, Events) {
        self.runtime.open(Arc::clone(&self.driver), options)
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
        }
        cx.notify();
    }
}

#[cfg(test)]
pub mod tests;
