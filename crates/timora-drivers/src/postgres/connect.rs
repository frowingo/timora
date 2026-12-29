//! Opens a connection and says why that failed.

use std::{error::Error as _, fmt::Display, io, net::IpAddr, time::Duration};

use secrecy::ExposeSecret as _;
use timora_core::{ConnectionOptions, DriverError, ErrorKind};
use tokio::{net::lookup_host, time::timeout};
use tokio_postgres::{
    Config, Error,
    config::SslMode,
    error::{DbError, SqlState},
};

use super::{
    address,
    link::{Link, text_of},
    signal::Server,
    tls::Tls,
};

const TIME_LIMIT: Duration = Duration::from_secs(15);

/// The database that nearly every server has.
const USUAL_DATABASE: &str = "postgres";

pub(super) async fn connect(options: &ConnectionOptions) -> Result<Link, DriverError> {
    let encryption = match options.trust_server_certificate || is_this_machine(options) {
        true => SslMode::Prefer,
        false => SslMode::Require,
    };
    connect_with(encryption, options).await
}

/// Both modes ask for encryption. They differ if the server has none.
async fn connect_with(
    encryption: SslMode,
    options: &ConnectionOptions,
) -> Result<Link, DriverError> {
    let (host, port) = address::server(&options.host)
        .map_err(|problem| DriverError::new(ErrorKind::Connect, problem))?;
    let port = port.unwrap_or(options.port);
    let tls = Tls::new(options.trust_server_certificate)
        .map_err(|error| DriverError::new(ErrorKind::Internal, error.to_string()))?;

    let mut config = Config::new();
    config
        .host(&host)
        .port(port)
        .user(&options.user)
        .password(options.password.expose_secret())
        .application_name("Timora")
        .ssl_mode(encryption);
    if let Some(database) = &options.database {
        config.dbname(database);
    }

    let place = format!("{host}:{port}");
    let failed =
        |reason: &dyn Display| DriverError::new(ErrorKind::Connect, format!("{place}: {reason}"));
    let connecting = async {
        let addresses = lookup_host((host.as_str(), port)).await;
        let servers = addresses
            .map_err(|error| failed(&error))?
            .map(|address| Server {
                address,
                host: host.clone(),
                tls: tls.clone(),
            });
        let servers: Vec<_> = servers.collect();
        let servers = servers
            .split_first()
            .ok_or_else(|| failed(&"The server has no address."))?;
        let result = match open(&config, servers).await {
            // Without a name the server takes the one of the user, and often there is
            // no such database.
            Err(error)
                if options.database.is_none()
                    && error.code() == Some(&SqlState::INVALID_CATALOG_NAME) =>
            {
                config.dbname(USUAL_DATABASE);
                open(&config, servers).await
            }
            result => result,
        };
        result.map_err(|error| describe(&error, &place))
    };
    match timeout(TIME_LIMIT, connecting).await {
        Ok(result) => result,
        Err(_) => Err(DriverError::new(
            ErrorKind::Connect,
            format!(
                "{place} did not answer within {} seconds.",
                TIME_LIMIT.as_secs()
            ),
        )),
    }
}

/// Tries the servers one after another. The library would do the same, but not say which
/// one it was.
async fn open(config: &Config, (first, others): (&Server, &[Server])) -> Result<Link, Error> {
    let mut result = open_one(config, first).await;
    for server in others {
        if result.is_ok() {
            break;
        }
        result = open_one(config, server).await;
    }
    result
}

async fn open_one(config: &Config, server: &Server) -> Result<Link, Error> {
    let mut config = config.clone();
    config.hostaddr(server.address.ip());
    let (client, connection) = config.connect(server.tls.clone()).await?;
    Link::start(client, connection, server.clone()).await
}

/// Nobody can listen between Timora and a server on the same machine.
fn is_this_machine(options: &ConnectionOptions) -> bool {
    address::server(&options.host).is_ok_and(|(host, _)| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse()
                .is_ok_and(|address: IpAddr| address.is_loopback())
    })
}

fn describe(error: &Error, place: &str) -> DriverError {
    if let Some(refusal) = error.as_db_error() {
        return refused(refusal);
    }
    let cause = error.source();
    let io = cause.and_then(|cause| cause.downcast_ref::<io::Error>());
    let tls = io
        .and_then(io::Error::get_ref)
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    if let Some(rustls::Error::InvalidCertificate(reason)) = tls {
        return DriverError::new(
            ErrorKind::Certificate,
            format!("The server's certificate could not be verified: {reason}."),
        );
    }
    let reason = cause.map(ToString::to_string);
    // The library has no other way to tell. A test notices if the text changes.
    if reason.as_deref() == Some("server does not support TLS") {
        return DriverError::new(
            ErrorKind::Certificate,
            "The server does not encrypt connections, so others on the network could read \
             everything.",
        );
    }
    let reason = reason.unwrap_or_else(|| error.to_string());
    DriverError::new(ErrorKind::Connect, format!("{place}: {reason}"))
}

fn refused(refusal: &DbError) -> DriverError {
    let code = refusal.code();
    let is_about_the_user = [
        SqlState::INVALID_PASSWORD,
        SqlState::INVALID_AUTHORIZATION_SPECIFICATION,
        SqlState::INVALID_CATALOG_NAME,
        SqlState::INSUFFICIENT_PRIVILEGE,
    ]
    .contains(code);
    let kind = match is_about_the_user {
        true => ErrorKind::Authentication,
        false => ErrorKind::Connect,
    };
    DriverError::new(kind, text_of(refusal))
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };

    use super::*;

    fn options(host: &str, port: u16) -> ConnectionOptions {
        ConnectionOptions {
            host: host.into(),
            port,
            database: None,
            user: "reader".into(),
            password: "not-a-real-one".into(),
            trust_server_certificate: false,
            mongodb: Default::default(),
        }
    }

    #[test]
    fn only_this_machine_can_do_without_encryption() {
        for host in ["localhost", "127.0.0.1", "::1", "[::1]:5432"] {
            assert!(is_this_machine(&options(host, 5432)), "{host}");
        }
        for host in ["db.example.com", "192.168.1.5", "localhost.example.com", ""] {
            assert!(!is_this_machine(&options(host, 5432)), "{host}");
        }
    }

    #[tokio::test]
    async fn nothing_is_sent_to_a_server_without_encryption() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut question = [0; 8];
            client.read_exact(&mut question).await.unwrap();
            client.write_all(b"N").await.unwrap();
            let mut rest = Vec::new();
            client.read_to_end(&mut rest).await.unwrap();
            rest
        });

        let result = connect_with(SslMode::Require, &options("127.0.0.1", port)).await;

        let error = result.err().unwrap();
        assert_eq!(error.kind, ErrorKind::Certificate);
        assert!(error.message.contains("does not encrypt"), "{error}");
        assert!(server.await.unwrap().is_empty());
    }
}
