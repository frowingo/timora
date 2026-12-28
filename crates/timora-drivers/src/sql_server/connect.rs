//! Opening a connection: the address, a redirect to another server, and
//! waiting for a database that has to start first.

use std::time::Duration;

use secrecy::ExposeSecret;
use socket2::{SockRef, TcpKeepalive};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel, error::Error};
use timora_core::{ConnectionOptions, DriverError, ErrorKind};
use tokio::{
    net::TcpStream,
    time::{sleep, timeout},
};
use tokio_util::compat::TokioAsyncWriteCompatExt;

use super::{SqlClient, address, catalog, messages, text, text_of};

/// Long enough for a paused database on Azure to start. The user can stop
/// waiting at any time.
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// How long to wait before asking again for a database that is starting.
const PAUSE: Duration = Duration::from_secs(2);

/// When to ask a silent server whether it is still there, how often, and how many
/// times. A network that went away says nothing, and a query would wait for ever. The
/// system of the server answers, so a query that takes long does not matter.
const QUIET: Duration = Duration::from_secs(30);
const ASK_AGAIN: Duration = Duration::from_secs(10);
const ASK_TIMES: u32 = 3;

/// "Database is not currently available". The first sign-in to a paused
/// database gets this at once and makes it start.
const NOT_AVAILABLE: u32 = 40613;

/// The value of `EngineEdition` for Azure SQL Database. The address does not
/// tell, because a server can have a name of its own.
const AZURE_SQL_DATABASE: i32 = 5;

pub(super) struct Connected {
    pub client: SqlClient,
    /// The database the server chose.
    pub database: Option<String>,
    /// The server refuses to look into another database from this one.
    pub one_database: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Address {
    host: String,
    port: u16,
}

pub(super) async fn connect(options: &ConnectionOptions) -> Result<Connected, DriverError> {
    connect_within(TIME_LIMIT, PAUSE, options).await
}

async fn connect_within(
    limit: Duration,
    pause: Duration,
    options: &ConnectionOptions,
) -> Result<Connected, DriverError> {
    let (host, port) = address::server(&options.host)
        .map_err(|problem| DriverError::new(ErrorKind::Connect, problem))?;
    let start = Address {
        host,
        port: port.unwrap_or(options.port),
    };
    let mut current = start.clone();
    let mut not_available = None;
    let attempts = async {
        loop {
            current.clone_from(&start);
            match follow(options, &mut current).await {
                Err(error) if error.code() == Some(NOT_AVAILABLE) => {
                    not_available = Some(text_of(&error));
                    sleep(pause).await;
                }
                result => return result,
            }
        }
    };
    let result = timeout(limit, attempts).await;
    let seconds = limit.as_secs();
    match result {
        Ok(result) => result.map_err(|error| describe(&error, &current, options)),
        Err(_) => Err(DriverError::new(
            ErrorKind::Connect,
            match not_available {
                Some(reason) => {
                    format!("The database did not start within {seconds} seconds. {reason}")
                }
                None => format!(
                    "{}:{} did not answer within {seconds} seconds.",
                    current.host, current.port
                ),
            },
        )),
    }
}

/// Connects and follows one redirect. Azure sends a client on to the machine
/// that has the database. `address` is then the new one, and it is also the
/// name that the certificate has to be for.
async fn follow(options: &ConnectionOptions, address: &mut Address) -> tiberius::Result<Connected> {
    match open(options, address).await {
        Err(Error::Routing { host, port }) => {
            // The name can be followed by the name of an instance. The port
            // already leads there.
            let host = host.split('\\').next().unwrap_or_default().to_owned();
            *address = Address { host, port };
            open(options, address).await
        }
        result => result,
    }
}

async fn open(options: &ConnectionOptions, address: &Address) -> tiberius::Result<Connected> {
    messages::keep_listening();
    let tcp = TcpStream::connect((address.host.as_str(), address.port)).await?;
    tcp.set_nodelay(true)?;
    keep_alive(&tcp)?;
    let mut client = Client::connect(config(options, address), tcp.compat_write()).await?;
    let answer = client.simple_query(catalog::ABOUT_CONNECTION).await?;
    let row = answer.into_row().await?;
    let database = row.as_ref().and_then(|row| text(row, 0));
    let edition = row.and_then(|row| row.try_get::<i32, _>(1).ok().flatten());
    Ok(Connected {
        client,
        database,
        one_database: edition == Some(AZURE_SQL_DATABASE),
    })
}

fn keep_alive(tcp: &TcpStream) -> std::io::Result<()> {
    let ask = TcpKeepalive::new()
        .with_time(QUIET)
        .with_interval(ASK_AGAIN)
        .with_retries(ASK_TIMES);
    SockRef::from(tcp).set_tcp_keepalive(&ask)
}

fn config(options: &ConnectionOptions, address: &Address) -> Config {
    let mut config = Config::new();
    config.host(&address.host);
    config.port(address.port);
    if let Some(database) = &options.database {
        config.database(database);
    }
    config.application_name("Timora");
    config.authentication(AuthMethod::sql_server(
        &options.user,
        options.password.expose_secret(),
    ));
    config.encryption(EncryptionLevel::Required);
    if options.trust_server_certificate {
        config.trust_cert();
    }
    // The library has limits of its own. The one for connecting is above, and
    // for a query the user decides how long to wait.
    config.handshake_timeout(None);
    config.command_timeout(None);
    config
}

fn describe(error: &Error, address: &Address, options: &ConnectionOptions) -> DriverError {
    let place = format!("{}:{}", address.host, address.port);
    match error {
        Error::Tls(text) if !options.trust_server_certificate && text.contains("certificate") => {
            return DriverError::new(ErrorKind::Certificate, certificate_message(text));
        }
        Error::Io { message, .. } => {
            return DriverError::new(ErrorKind::Connect, format!("{place}: {message}"));
        }
        Error::Routing { .. } => {
            return DriverError::new(
                ErrorKind::Connect,
                format!("The server sent Timora on to {place}, which sent it on again."),
            );
        }
        _ => {}
    }
    let kind = match error.code() {
        // Login failed; untrusted domain; locked out; password expired; password
        // must be changed; no access to this database.
        Some(18456 | 18452 | 18486 | 18487 | 18488 | 4060 | 916) => ErrorKind::Authentication,
        _ => ErrorKind::Connect,
    };
    DriverError {
        code: error.code(),
        ..DriverError::new(kind, text_of(error))
    }
}

/// Keeps the reason from `tiberius` and leaves out its advice, which is about
/// calling its functions.
fn certificate_message(text: &str) -> String {
    let reason = text
        .split_once("handshake: ")
        .and_then(|(_, rest)| rest.split_once(" To connect anyway"))
        .map(|(reason, _)| reason.trim_end_matches('.'));
    match reason {
        Some(reason) => format!("The server's certificate could not be verified: {reason}."),
        None => "The server's certificate could not be verified.".into(),
    }
}

#[cfg(test)]
mod tests;
