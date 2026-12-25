//! Connecting, with and without success.

use std::{io::Write as _, time::Instant};

use mongodb::{Client, options::ClientOptions};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

use super::*;
use crate::container::encrypted_server;

fn plain(host: &str, port: u16) -> ConnectionOptions {
    ConnectionOptions {
        host: host.into(),
        port,
        database: None,
        user: String::new(),
        password: String::new().into(),
        trust_server_certificate: false,
        mongodb: Default::default(),
    }
}

async fn error(options: &ConnectionOptions) -> DriverError {
    Database::open(options).await.err().expect("it connected")
}

#[tokio::test]
async fn a_wrong_password_is_an_authentication_error_without_the_password() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.password = "Wrong-password-1".into();

    let started = Instant::now();
    let error = error(&options).await;

    assert_eq!(error.kind, ErrorKind::Authentication);
    assert!(!format!("{error:?}").contains("Wrong-password-1"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn a_server_with_sign_in_asks_for_a_user() {
    let Some(server) = server().await else { return };
    // The server lets everyone in, and only then refuses their requests.
    let mut database = Database::open(&plain(&server.host, server.port))
        .await
        .unwrap();
    let request = database.session.list_databases();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().code, Some(13));
}

/// Needs no server.
#[tokio::test]
async fn a_server_that_is_not_there_fails_soon() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let started = Instant::now();
    for host in ["127.0.0.1".to_owned(), format!("127.0.0.1:{port},[::1]")] {
        let error = error(&plain(&host, port)).await;
        assert_eq!(error.kind, ErrorKind::Connect, "{error}");
    }
    let error = error(&plain("missing.invalid", 1)).await;
    assert_eq!(error.kind, ErrorKind::Connect);
    assert!(error.message.contains("missing.invalid"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// Atlas ends the handshake with this alert if it does not allow the address.
/// There is no Atlas cluster to test with, so this plays its part.
#[tokio::test]
async fn a_refused_address_is_explained() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut hello = [0; 512];
            let _ = stream.read(&mut hello).await;
            // Fatal, internal error.
            let _ = stream.write_all(&[21, 3, 3, 0, 2, 2, 80]).await;
        }
    });
    let mut options = plain("127.0.0.1", port);
    options.mongodb.tls = true;

    let error = error(&options).await;

    assert_eq!(error.kind, ErrorKind::Connect);
    assert!(error.message.contains("access list"), "{error}");
}

#[tokio::test]
async fn tls_and_replica_sets() {
    let key = rcgen::generate_simple_self_signed(["shop.example".into(), "127.0.0.1".into()]);
    let key = key.unwrap();
    let certificate = key.cert.pem();
    let both = format!("{certificate}{}", key.signing_key.serialize_pem());
    let Some(server) = encrypted_server(&both).await else {
        return;
    };

    // Nobody has signed the certificate.
    let mut options = server.clone();
    options.trust_server_certificate = false;
    assert_eq!(error(&options).await.kind, ErrorKind::Certificate);
    // Unless the user names it.
    let path = std::env::temp_dir().join(format!("timora-test-{}.pem", std::process::id()));
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(certificate.as_bytes()).unwrap();
    options.mongodb.options = format!("directConnection=true&tlsCAFile={}", path.display());
    let opened = Database::open(&options).await;
    std::fs::remove_file(&path).unwrap();
    assert!(opened.is_ok(), "{:?}", opened.err());

    options.mongodb.tls = false;
    let without = error(&options).await;
    assert!(without.message.contains("TLS"), "{without}");

    // A member that is only known by a name which means nothing here.
    let address = format!(
        "mongodb://127.0.0.1:{}/?directConnection=true&tls=true&tlsInsecure=true",
        server.port
    );
    let client = Client::with_options(ClientOptions::parse(address).await.unwrap()).unwrap();
    let members = [doc! { "_id": 0, "host": "localhost:27017" }];
    client
        .database("admin")
        .run_command(doc! { "replSetInitiate": { "_id": "shop", "members": members } })
        .await
        .unwrap();
    let mut options = server.clone();
    options.mongodb.options = "replicaSet=shop&serverSelectionTimeoutMS=3000".into();
    let unreachable = error(&options).await;
    assert!(
        unreachable.message.contains("directConnection=true"),
        "{unreachable}"
    );

    let mut database = Database::on(server, "inside").await;
    assert_eq!(database.json("db.a.find()").await, [""; 0]);
}
