# 6. Where saved connections and passwords live

Date: 2026-12-24. Status: accepted.

**Decision.** Connections are saved in `connections.json`, a versioned JSON file
in the user's configuration folder:

| System | Folder |
| --- | --- |
| macOS | `~/Library/Application Support/Timora` |
| Linux | `$XDG_CONFIG_HOME/timora`, usually `~/.config/timora` |
| Windows | `%APPDATA%\Timora` |

Passwords go to the system keychain through GPUI's own credential functions,
under `timora://connections/<id>`. The identity is random and never changes, so
renaming a connection or its server keeps the password.

**Why.** A small list does not need a database, and a text file can be read and
repaired by hand. GPUI already contains the keychain code for all three systems,
so another library would only add a dependency.

**Costly to change.** The names in the file, including those of `DatabaseKind`,
and the keychain address. Raise `VERSION` in `connections/file.rs` when an older
Timora could no longer read the file, and keep reading the old one.

**Limits.** GPUI does not report why the keychain failed in a form the code can
use, only as text. On macOS, deleting a missing password is an error, so the app
then checks whether there is one. A Linux desktop without a secret service cannot
save connections; there is no fallback to a file on purpose. On Linux GPUI labels
every entry `zed-github-account`, which looks odd in a keyring viewer.

**Revisit if** GPUI drops these functions, or we need entries that sync between
machines. The `keyring` crate is the usual alternative.
