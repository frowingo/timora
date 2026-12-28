//! Stops queries, and loses the server.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use timora_core::{ConnectionOptions, ErrorKind, EventKind, QueryEvent, QueryRequest};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::sleep,
};

use crate::{Database, create, insert, on_orders, server};

/// Stands between the driver and the server, and counts what the driver sends.
struct Counter {
    options: ConnectionOptions,
    sent: Arc<AtomicUsize>,
    is_down: Arc<AtomicBool>,
}

impl Counter {
    async fn new(server: &ConnectionOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut options = server.clone();
        options.port = listener.local_addr().unwrap().port();
        let (sent, is_down) = (Arc::<AtomicUsize>::default(), Arc::<AtomicBool>::default());
        let counter = Self {
            options,
            sent: Arc::clone(&sent),
            is_down: Arc::clone(&is_down),
        };
        let port = server.port;
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (sent, is_down) = (Arc::clone(&sent), Arc::clone(&is_down));
                tokio::spawn(async move {
                    let server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                    let (mut client, mut server) = (client, server);
                    let (mut up, mut down) = (vec![0; 65536], vec![0; 65536]);
                    while !is_down.load(Ordering::SeqCst) {
                        tokio::select! {
                            Ok(length) = client.read(&mut up) => {
                                sent.fetch_add(length, Ordering::SeqCst);
                                if length == 0 || server.write_all(&up[..length]).await.is_err() {
                                    return;
                                }
                            }
                            Ok(length) = server.read(&mut down) => {
                                if length == 0 || client.write_all(&down[..length]).await.is_err() {
                                    return;
                                }
                            }
                            () = sleep(Duration::from_millis(20)) => {}
                        }
                    }
                });
            }
        });
        counter
    }
}

/// The server has no way to stop a query. It works only while it is asked for a page, so
/// what counts is that nobody asks for the next one.
#[tokio::test]
async fn after_cancelling_no_more_pages_are_asked_for() {
    let Some(server) = server().await else { return };
    // Half a megabyte in each page.
    insert(&create(server, "cancelled").await, 4_000, 500).await;
    let counter = Counter::new(server).await;
    let mut database = Database::on(&counter.options, "cancelled").await;

    let query = QueryRequest::complete("SELECT * FROM c", 0, None);
    let request = database.session.run_query(on_orders(query.clone()));
    loop {
        let event = database.next().await;
        if matches!(event.kind, EventKind::Query(QueryEvent::Documents(_))) {
            break;
        }
    }
    let since = Instant::now();
    request.cancel();
    let outcome = database.finish(&request).await;
    assert!(since.elapsed() < Duration::from_secs(1));
    let documents = outcome.documents().len();
    assert_eq!(outcome.error().kind, ErrorKind::Cancelled);
    assert!(documents < 3_800, "{documents}");

    // What was on its way may still arrive.
    sleep(Duration::from_millis(300)).await;
    let sent = counter.sent.load(Ordering::SeqCst);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(counter.sent.load(Ordering::SeqCst), sent);

    // The session goes on.
    let request = database.session.run_query(on_orders(query));
    let outcome = database.finish(&request).await;
    assert_eq!(outcome.documents().len(), 4_000);
    assert!(counter.sent.load(Ordering::SeqCst) > sent);
}

#[tokio::test]
async fn the_same_session_works_again_after_a_problem_with_the_network() {
    let Some(server) = server().await else { return };
    insert(&create(server, "dropped").await, 3, 1).await;
    let counter = Counter::new(server).await;
    let mut database = Database::on(&counter.options, "dropped").await;
    assert_eq!(database.json("SELECT * FROM c").await.len(), 3);

    counter.is_down.store(true, Ordering::SeqCst);
    let since = Instant::now();
    let error = database.run("SELECT * FROM c").await.error();
    assert_eq!(error.kind, ErrorKind::Connect, "{error:?}");
    assert!(
        since.elapsed() < Duration::from_secs(45),
        "{:?}",
        since.elapsed()
    );

    counter.is_down.store(false, Ordering::SeqCst);
    assert_eq!(database.json("SELECT * FROM c").await.len(), 3);
}
