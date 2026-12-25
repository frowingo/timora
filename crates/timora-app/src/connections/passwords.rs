use gpui_kit::{App, Task};
use secrecy::{ExposeSecret as _, SecretString};

use super::ConnectionId;

/// Where passwords are kept: the system keychain in the app, memory in tests.
///
/// Errors are shown to the user and must never contain the password.
pub trait Passwords {
    /// Saves a password, replacing an earlier one.
    fn save(
        &self,
        id: ConnectionId,
        user: &str,
        password: &SecretString,
        cx: &App,
    ) -> Task<Result<(), String>>;

    /// Reads a password, or `None` when there is none. Call it only when the
    /// password is needed, because the system may ask the user.
    fn load(&self, id: ConnectionId, cx: &App) -> Task<Result<Option<SecretString>, String>>;

    /// Deletes a password. Succeeds when there is none.
    fn delete(&self, id: ConnectionId, cx: &App) -> Task<Result<(), String>>;
}

/// The keychain of macOS, the credential manager of Windows, or the secret
/// service of a Linux desktop.
pub struct Keychain;

impl Passwords for Keychain {
    fn save(
        &self,
        id: ConnectionId,
        user: &str,
        password: &SecretString,
        cx: &App,
    ) -> Task<Result<(), String>> {
        let save = cx.write_credentials(&address(id), user, password.expose_secret().as_bytes());
        cx.spawn(async move |_| save.await.map_err(|error| error.to_string()))
    }

    fn load(&self, id: ConnectionId, cx: &App) -> Task<Result<Option<SecretString>, String>> {
        let load = cx.read_credentials(&address(id));
        cx.spawn(async move |_| match load.await {
            Ok(Some((_, password))) => String::from_utf8(password)
                .map(|password| Some(SecretString::from(password)))
                // The error itself would contain the password.
                .map_err(|_| "It is not text.".to_owned()),
            Ok(None) => Ok(None),
            Err(error) => Err(error.to_string()),
        })
    }

    fn delete(&self, id: ConnectionId, cx: &App) -> Task<Result<(), String>> {
        let address = address(id);
        let delete = cx.delete_credentials(&address);
        cx.spawn(async move |cx| {
            let Err(error) = delete.await else {
                return Ok(());
            };
            // macOS also fails when there is nothing to delete. Ask only then,
            // because reading a password can make the system ask the user.
            match cx.update(|cx| cx.read_credentials(&address)).await {
                Ok(None) => Ok(()),
                _ => Err(error.to_string()),
            }
        })
    }
}

/// The name of an entry. Changing it loses every saved password.
fn address(id: ConnectionId) -> String {
    format!("timora://connections/{id}")
}
