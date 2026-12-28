//! What a server can answer that the emulator never does. These need no Docker.

use std::time::{Duration, Instant};

use timora_core::ErrorKind;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

use crate::{Database, container::options};

/// A server that has one answer for everything.
async fn always(status: &'static str, body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0; 8192];
                while client
                    .read(&mut request)
                    .await
                    .is_ok_and(|length| length > 0)
                {
                    let length = body.len();
                    let answer = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: \
                         {length}\r\n\r\n{body}"
                    );
                    if client.write_all(answer.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

async fn error_of(status: &'static str, body: &'static str) -> timora_core::DriverError {
    let port = always(status, body).await;
    let since = Instant::now();
    let result = Database::open(&options("http://127.0.0.1", port)).await;
    assert!(
        since.elapsed() < Duration::from_secs(45),
        "{:?}",
        since.elapsed()
    );
    match result {
        Ok(_) => panic!("it connected"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn a_wrong_key_is_a_problem_with_signing_in() {
    let body = r#"{"code":"Unauthorized","message":"The input authorization token can't serve the request. Server used the following payload to sign: 'get'\r\nActivityId: 0, x"}"#;
    let error = error_of("401 Unauthorized", body).await;
    assert_eq!(error.kind, ErrorKind::Authentication, "{error:?}");
    assert!(!error.message.contains("payload"), "{error:?}");

    let body = r#"{"code":"Unauthorized","message":"Local Authorization is disabled. Use an AAD token to authorize all requests.\r\nActivityId: 0, x"}"#;
    let error = error_of("401 Unauthorized", body).await;
    assert!(error.message.contains("Entra"), "{error:?}");
}

#[tokio::test]
async fn a_firewall_says_so_in_its_own_words() {
    let body = r#"{"code":"Forbidden","message":"Request originated from IP 192.0.2.1 through public internet. This is blocked by your Cosmos DB account firewall settings.\r\nActivityId: 0, x"}"#;
    let error = error_of("403 Forbidden", body).await;
    assert_eq!(error.kind, ErrorKind::Connect, "{error:?}");
    assert!(error.message.ends_with("firewall settings."), "{error:?}");
}

#[tokio::test]
async fn another_server_is_not_an_account() {
    let error = error_of("200 OK", "<html>").await;
    assert_eq!(error.kind, ErrorKind::Connect, "{error:?}");
    assert!(error.message.contains("Something else"), "{error:?}");
}

#[tokio::test]
async fn a_server_that_is_not_there_is_an_error() {
    let error = Database::open(&options("http://127.0.0.1", 1)).await;
    let error = error.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Connect, "{error:?}");
    assert!(error.message.contains("refused"), "{error:?}");

    let mut options = options("localhost", 1);
    options.password = "not a key".to_owned().into();
    let error = Database::open(&options).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Authentication);
    assert!(!error.message.contains("not a key"));
}
