//! Opens a connection and says why that failed.

use std::time::Duration;

use mysql_async::{
    Conn, DriverError as ClientError, Error, IoError, Opts, OptsBuilder, SslOpts,
    prelude::Queryable,
};
use rustls::RootCertStore;
use secrecy::ExposeSecret as _;
use timora_core::{ConnectionOptions, DriverError, ErrorKind};
use tokio::{task::spawn_blocking, time::timeout};

use super::address;

const TIME_LIMIT: Duration = Duration::from_secs(15);

/// How long a connection may be quiet before the system asks whether the server is still there.
const QUIET_TIME: Duration = Duration::from_secs(30);

/// Without this, MySQL 8 shows row counts that are up to a day old. Others skip the comment.
const SETUP: &str = "SET /*!80000 SESSION information_schema_stats_expiry = 0, */ NAMES utf8mb4";

const ABOUT_CONNECTION: &str =
    "SELECT CONNECTION_ID(), CONCAT(@@hostname, ':', @@port), DATABASE()";

pub(super) struct Connected {
    pub conn: Conn,
    pub database: Option<String>,
    pub place: Place,
}

/// What is needed to stop a query of a connection from another one.
#[derive(Clone)]
pub(super) struct Place {
    pub opts: Opts,
    /// The server's number of the connection.
    pub id: u64,
    /// The server that gave the number.
    pub server: String,
}

pub(super) async fn connect(options: &ConnectionOptions) -> Result<Connected, DriverError> {
    let (host, port) = address::server(&options.host)
        .map_err(|problem| DriverError::new(ErrorKind::Connect, problem))?;
    let port = port.unwrap_or(options.port);
    let place = format!("{host}:{port}");
    let opts = Opts::from(
        OptsBuilder::default()
            // The library wants an IPv6 address without the brackets.
            .ip_or_hostname(host.trim_matches(['[', ']']))
            .tcp_port(port)
            .user(Some(&options.user))
            .pass(Some(options.password.expose_secret()))
            .db_name(options.database.as_deref())
            .ssl_opts(tls(options.trust_server_certificate).await)
            // It would leave the encrypted connection to a local server for a file.
            .prefer_socket(false)
            .tcp_keepalive(Some(QUIET_TIME))
            // An update that changes a row to what it was has still found it.
            .client_found_rows(true)
            .stmt_cache_size(0),
    );
    let opening = async {
        let mut conn = Conn::new(opts.clone()).await?;
        conn.query_drop(SETUP).await?;
        let about = conn.query_first(ABOUT_CONNECTION).await?;
        Ok((conn, about))
    };
    match timeout(TIME_LIMIT, opening).await {
        Ok(Ok((conn, Some((id, server, database))))) => Ok(Connected {
            conn,
            database,
            place: Place { opts, id, server },
        }),
        Ok(Ok((_, None))) => Err(super::catalog::unexpected()),
        Ok(Err(error)) => Err(describe(&error, &place)),
        Err(_) => Err(DriverError::new(
            ErrorKind::Connect,
            format!(
                "{place} did not answer within {} seconds.",
                TIME_LIMIT.as_secs()
            ),
        )),
    }
}

/// The connection is always encrypted. The certificate is checked with those that the
/// system trusts, as for SQL Server.
async fn tls(trust: bool) -> SslOpts {
    if trust {
        return SslOpts::default().with_danger_accept_invalid_certs(true);
    }
    // Reads files, or asks the keychain.
    let known = spawn_blocking(|| {
        let known = rustls_native_certs::load_native_certs().certs.into_iter();
        // One that cannot be read would be an error for the library.
        let known = known.filter(|known| RootCertStore::empty().add(known.clone()).is_ok());
        known.map(|known| known.to_vec().into()).collect::<Vec<_>>()
    });
    let known = known.await.unwrap_or_default();
    // Without any it is left with a list of its own.
    SslOpts::default()
        .with_disable_built_in_roots(!known.is_empty())
        .with_root_certs(known)
}

fn describe(error: &Error, place: &str) -> DriverError {
    match error {
        Error::Server(server) => {
            let kind = match server.code {
                // No access to the database; wrong password, twice; password must be
                // changed; password expired; locked.
                1044 | 1045 | 1698 | 1820 | 1862 | 3118 => ErrorKind::Authentication,
                _ => ErrorKind::Connect,
            };
            DriverError {
                code: Some(server.code.into()),
                ..DriverError::new(kind, server.message.clone())
            }
        }
        Error::Driver(ClientError::NoClientSslFlagFromServer) => DriverError::new(
            ErrorKind::Connect,
            "The server does not offer encrypted connections, and Timora would not send a \
             password without one. Turn on TLS on the server.",
        ),
        Error::Io(IoError::Io(error)) if !error.to_string().contains("certificate") => {
            DriverError::new(ErrorKind::Connect, format!("{place}: {error}"))
        }
        Error::Io(error) => {
            let text = match error {
                IoError::Io(error) => error.to_string(),
                IoError::Tls(error) => error.to_string(),
            };
            match text.contains("certificate") {
                true => {
                    let reason = text.trim_start_matches("invalid peer certificate: ");
                    let text = format!("The server's certificate could not be verified: {reason}.");
                    DriverError::new(ErrorKind::Certificate, text)
                }
                false => DriverError::new(ErrorKind::Connect, format!("{place}: {text}")),
            }
        }
        other => DriverError::new(ErrorKind::Connect, other.to_string()),
    }
}
