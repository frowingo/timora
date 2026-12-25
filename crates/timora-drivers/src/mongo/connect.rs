//! Opens a connection and says why that failed.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use bson::doc;
use mongodb::{
    Client,
    error::{Error, ErrorKind as Reason},
    event::{EventHandler, sdam::SdamEvent},
    options::{AuthMechanism, ClientOptions, ServerAddress, Tls, TlsOptions},
};
use secrecy::ExposeSecret as _;
use timora_core::{ConnectionOptions, DriverError, ErrorKind};
use tokio::{sync::Notify, time::sleep};

use super::address;

/// How long to look for a server that can answer. An option can change it.
const SELECTION_TIMEOUT: Duration = Duration::from_secs(15);

/// How long other servers may take after all known ones have failed.
const GRACE: Duration = Duration::from_millis(500);

/// More than one, because stopping a query needs a second connection while the
/// first is busy.
const POOL_SIZE: u32 = 10;

pub(super) async fn connect(options: &ConnectionOptions) -> Result<Client, DriverError> {
    address::check(&options.mongodb)
        .map_err(|message| DriverError::new(ErrorKind::Connect, message))?;
    let mut settings = ClientOptions::parse(address::uri(options))
        .await
        .map_err(|error| failed(&error, options))?;
    settings.app_name = Some("Timora".into());
    settings.max_pool_size = Some(POOL_SIZE);
    settings
        .server_selection_timeout
        .get_or_insert(SELECTION_TIMEOUT);
    // The checkbox decides, and not what `mongodb+srv` implies.
    settings.tls = Some(match options.mongodb.tls {
        true => {
            let mut tls = TlsOptions::default();
            tls.allow_invalid_certificates = Some(options.trust_server_certificate);
            tls.ca_file_path = address::ca_file(&options.mongodb.options).map(PathBuf::from);
            Tls::Enabled(tls)
        }
        false => Tls::Disabled,
    });
    if let Some(credential) = &mut settings.credential {
        credential.password = Some(options.password.expose_secret().to_owned());
        credential.mechanism = match address::mechanism(&options.mongodb.options) {
            Some(name) if name.eq_ignore_ascii_case("SCRAM-SHA-1") => {
                Some(AuthMechanism::ScramSha1)
            }
            Some(_) => Some(AuthMechanism::ScramSha256),
            None => None,
        };
    }

    let servers = Arc::new(Servers::default());
    let known = settings.hosts.clone();
    let heard = Arc::clone(&servers);
    settings.sdam_event_handler = Some(EventHandler::callback(move |event| heard.hear(event)));

    let client = Client::with_options(settings).map_err(|error| failed(&error, options))?;
    let ping = async {
        let admin = client.database("admin");
        admin.run_command(doc! { "ping": 1 }).await
    };
    let result = tokio::select! {
        result = ping => result.map_err(|error| failed(&error, options)),
        error = servers.all_failed(&known) => Err(failed(&error, options)),
    };
    let Err(error) = result else {
        return Ok(client);
    };
    // What the driver says about all servers together is long and does not say
    // why one of them failed.
    let failures = servers.failures();
    let unknown = failures.iter().find(|(server, _)| !known.contains(server));
    if error.kind == ErrorKind::Connect && servers.any_answered() {
        return Err(DriverError::new(
            ErrorKind::Connect,
            match unknown {
                Some((server, _)) => format!(
                    "The server names {server} as a member of its replica set, which cannot be \
                     reached from here. To use only the server you entered, add the option \
                     directConnection=true."
                ),
                None => "A server answered, but none of them can take queries now. If it is a \
                         replica set, check its name in replicaSet and whether it has a primary."
                    .into(),
            },
        ));
    }
    match failures.into_values().next() {
        Some(failure) if error.kind == ErrorKind::Connect => Err(failed(&failure, options)),
        _ => Err(error),
    }
}

/// What the driver has heard from each server.
#[derive(Default)]
struct Servers {
    state: Mutex<BTreeMap<String, (ServerAddress, Option<Error>)>>,
    changed: Notify,
}

impl Servers {
    fn hear(&self, event: SdamEvent) {
        let (server, failure) = match event {
            SdamEvent::ServerHeartbeatFailed(event) => (event.server_address, Some(event.failure)),
            SdamEvent::ServerHeartbeatSucceeded(event) => (event.server_address, None),
            _ => return,
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.insert(server.to_string(), (server, failure));
        drop(state);
        self.changed.notify_one();
    }

    fn failures(&self) -> std::collections::HashMap<ServerAddress, Error> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let failures = state.values().cloned();
        failures
            .filter_map(|(server, failure)| Some((server, failure?)))
            .collect()
    }

    fn any_answered(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.values().any(|(_, failure)| failure.is_none())
    }

    /// Waits until each of these has failed. The driver would go on trying.
    async fn all_failed(&self, known: &[ServerAddress]) -> Error {
        loop {
            self.changed.notified().await;
            let has_failed = || {
                let failures = self.failures();
                let all = known.iter().all(|server| failures.contains_key(server));
                failures.into_values().next().filter(|_| all)
            };
            if has_failed().is_some() {
                sleep(GRACE).await;
                if let Some(error) = has_failed() {
                    return error;
                }
            }
        }
    }
}

/// An error for the user. The driver's own never contain the password, because
/// the address it got does not have it.
fn failed(error: &Error, options: &ConnectionOptions) -> DriverError {
    let host = &options.host;
    let text = error.to_string();
    match error.kind.as_ref() {
        Reason::Authentication { .. } => DriverError::new(
            ErrorKind::Authentication,
            "The server did not accept the user name or the password. If both are right, the user \
             may be stored in another database: name it with the option authSource.",
        ),
        // Atlas has a number of its own for it.
        Reason::Command(command) if matches!(command.code, 18 | 8000) => DriverError {
            code: u32::try_from(command.code).ok(),
            ..DriverError::new(ErrorKind::Authentication, command.message.clone())
        },
        Reason::Command(command) if command.code == 13 && options.user.is_empty() => {
            DriverError::new(
                ErrorKind::Authentication,
                "The server needs a user name and a password.",
            )
        }
        Reason::DnsResolve { .. } => DriverError::new(
            ErrorKind::Connect,
            format!(
                "No servers were found under the name {host}. Check it for typing errors, and \
                 that your network can look up SRV records."
            ),
        ),
        Reason::InvalidTlsConfig { message, .. } => {
            DriverError::new(ErrorKind::Certificate, message.clone())
        }
        Reason::InvalidArgument { message, .. } => {
            DriverError::new(ErrorKind::Connect, message.clone())
        }
        Reason::Io(error) if text.contains("certificate") && !text.contains("alert") => {
            DriverError::new(ErrorKind::Certificate, error.to_string())
        }
        // Atlas ends the handshake like this for an address it does not allow.
        Reason::Io(_) if options.mongodb.tls && text.contains("alert") => DriverError::new(
            ErrorKind::Connect,
            "The server refused the encrypted connection. MongoDB Atlas does that if your IP \
             address is not on the access list of the project (Network Access in Atlas).",
        ),
        Reason::Io(error) if text.contains("lookup") || text.contains("resolve") => {
            DriverError::new(
                ErrorKind::Connect,
                format!("The server {host} was not found: {error}"),
            )
        }
        Reason::Io(error) if !options.mongodb.tls && is_hang_up(error.kind()) => DriverError::new(
            ErrorKind::Connect,
            "The server ended the connection at once. It may only accept connections with TLS.",
        ),
        Reason::Io(error) => DriverError::new(ErrorKind::Connect, error.to_string()),
        Reason::ServerSelection { .. } => DriverError::new(
            ErrorKind::Connect,
            "No server answered in time. Check the name, the port and your network. On MongoDB \
             Atlas, check that your IP address is on the access list of the project.",
        ),
        _ => DriverError::new(ErrorKind::Connect, text),
    }
}

fn is_hang_up(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    matches!(
        kind,
        BrokenPipe | ConnectionAborted | ConnectionReset | UnexpectedEof
    )
}
