//! Opening connections, and what happens when they end.

use rcgen::{CertifiedKey, generate_simple_self_signed};
use timora_core::{Answer, ErrorKind, QueryRequest, Reach};

use super::{
    Database,
    container::{encrypted_server, server},
};

#[tokio::test]
async fn refused_sign_ins_say_why_without_the_password() {
    let Some(server) = server().await else { return };
    let mut options = server.clone();
    options.password = "Wrong-password-1".into();
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Authentication);
    assert!(error.message.contains("password authentication failed"));
    assert!(!format!("{error:?}").contains("Wrong-password-1"));

    let mut options = server.clone();
    options.database = Some("missing".into());
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Authentication);
    assert!(error.message.contains("\"missing\" does not exist"));
}

/// Needs no server.
#[tokio::test]
async fn a_closed_port_is_a_connect_error() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let options = timora_core::ConnectionOptions {
        host: "127.0.0.1".into(),
        port,
        database: None,
        user: "nobody".into(),
        password: String::new().into(),
        trust_server_certificate: false,
        mongodb: Default::default(),
    };
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Connect);
    assert!(error.message.contains(&format!("127.0.0.1:{port}")));
}

#[tokio::test]
async fn an_unverified_certificate_is_refused_unless_trusted() {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(["db.example.com".to_owned()]).unwrap();
    let Some(server) = encrypted_server(&cert.pem(), &signing_key.serialize_pem()).await else {
        return;
    };
    let mut database = Database::open(server).await.unwrap();
    let encrypted = "SELECT count(*) FROM pg_stat_ssl WHERE pid = pg_backend_pid() AND ssl";
    assert_eq!(database.number(encrypted).await, 1);
    // The signal goes over a connection of its own, which is encrypted too.
    let request = database
        .session
        .run_query(QueryRequest::new("SELECT pg_sleep(60)"));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    request.cancel();
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    assert_eq!(database.number("SELECT 1").await, 1);

    let mut options = server.clone();
    options.trust_server_certificate = false;
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Certificate);
    let start = "The server's certificate could not be verified: ";
    assert!(error.message.starts_with(start), "{error}");
}

#[tokio::test]
async fn each_database_needs_its_own_connection() {
    let Some(server) = server().await else { return };
    let mut database = Database::open(server).await.unwrap();
    database.rows("CREATE DATABASE \"odd\"\"na'me\"").await;
    let mut options = server.clone();
    options.database = Some("odd\"na'me".into());

    let runtime = timora_core::DriverRuntime::new().unwrap();
    let driver = std::sync::Arc::new(timora_drivers::PostgreSql);
    let (_session, connecting, mut events) = runtime.open(driver, options);
    let mut found = Vec::new();
    while let Some(event) = events.recv().await {
        assert_eq!(event.request, connecting.id());
        let is_end = matches!(event.kind, timora_core::EventKind::Finished(_));
        found.push(event.kind);
        if is_end {
            break;
        }
    }
    let reach = Reach::Database { list_from: None };
    assert_eq!(
        found,
        [
            timora_core::EventKind::DatabaseChanged("odd\"na'me".into()),
            timora_core::EventKind::Finished(Ok(Answer::Connected(reach))),
        ]
    );

    let request = database.session.use_database("odd\"na'me");
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.error().kind, ErrorKind::Unsupported);
    let request = database.session.list_databases();
    let Ok(Answer::Databases(names)) = database.finish(&request).await.result else {
        panic!("no databases")
    };
    assert!(names.contains(&"postgres".into()) && names.contains(&"odd\"na'me".into()));
    assert!(!names.contains(&"template1".into()));
}

#[tokio::test]
async fn a_connection_that_the_server_ends_is_lost_with_the_reason() {
    let Some(server) = server().await else { return };
    let mut watcher = Database::open(server).await.unwrap();
    let mut database = Database::open(server).await.unwrap();
    let id = database.number("SELECT pg_backend_pid()").await;
    let request = database
        .session
        .run_query(QueryRequest::new("SELECT pg_sleep(60)"));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    watcher
        .rows(&format!("SELECT pg_terminate_backend({id})"))
        .await;
    let outcome = database.finish(&request).await;
    let error = outcome.error();
    assert_eq!(error.kind, ErrorKind::ConnectionLost);
    assert!(error.message.contains("terminating connection"), "{error}");
    assert!(database.next().await.is_none());
}
