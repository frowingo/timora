//! A server that speaks just enough of the protocol to sign in. It stands in
//! for Azure, which cannot be run here.

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream as Socket},
    sync::{Arc, Mutex},
    thread,
};

use rustls::{ServerConfig, ServerConnection, StreamOwned};
use timora_core::{Driver, Reach, Scope};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::SqlServer;

/// How the server answers a sign-in.
#[derive(Clone)]
enum Answer {
    Redirect(String, u16),
    Error(u32, &'static str),
    /// The current database and the edition.
    Welcome(&'static str, i32),
}

struct FakeServer {
    port: u16,
    /// The names the clients asked a certificate for. An address has none.
    names: Arc<Mutex<Vec<Option<String>>>>,
}

impl FakeServer {
    /// Gives each connection the next answer, and the last one from then on.
    fn start(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let names = Arc::new(Mutex::new(Vec::new()));
        let certificate = rcgen::generate_simple_self_signed(["localhost".into()]).unwrap();
        let key = certificate.signing_key.serialize_der().try_into().unwrap();
        let mut tls = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.cert.der().clone()], key)
        .unwrap();
        tls.send_tls13_tickets = 0;
        let tls = Arc::new(tls);
        thread::spawn({
            let names = Arc::clone(&names);
            move || {
                for (index, socket) in listener.incoming().enumerate() {
                    let answer = &answers[index.min(answers.len() - 1)];
                    // Fails when the client hangs up, as after a redirect.
                    let _ = serve(socket.unwrap(), answer, Arc::clone(&tls), &names);
                }
            }
        });
        Self { port, names }
    }

    fn options(&self) -> ConnectionOptions {
        ConnectionOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            database: None,
            user: "reader".into(),
            password: String::new().into(),
            trust_server_certificate: true,
        }
    }

    fn names(&self) -> Vec<Option<String>> {
        self.names.lock().unwrap().clone()
    }
}

const RESPONSE: u8 = 0x04;
const PRE_LOGIN: u8 = 0x12;

fn read_message(from: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut message = Vec::new();
    loop {
        let mut header = [0; 8];
        from.read_exact(&mut header)?;
        let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let start = message.len();
        message.resize(start + length - header.len(), 0);
        from.read_exact(&mut message[start..])?;
        if header[1] & 1 == 1 {
            return Ok(message);
        }
    }
}

fn write_message(to: &mut impl Write, kind: u8, contents: &[u8]) -> std::io::Result<()> {
    let length = u16::try_from(contents.len() + 8).unwrap().to_be_bytes();
    to.write_all(&[kind, 1, length[0], length[1], 0, 0, 1, 0])?;
    to.write_all(contents)?;
    to.flush()
}

fn serve(
    mut socket: Socket,
    answer: &Answer,
    tls: Arc<ServerConfig>,
    names: &Mutex<Vec<Option<String>>>,
) -> std::io::Result<()> {
    read_message(&mut socket)?;
    // Its version, and that it wants encryption.
    let options = [0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 0xFF, 16, 0, 0, 0, 0, 0, 1];
    write_message(&mut socket, RESPONSE, &options)?;

    let mut tls = ServerConnection::new(tls).unwrap();
    while tls.is_handshaking() {
        let received = read_message(&mut socket)?;
        tls.read_tls(&mut received.as_slice())?;
        tls.process_new_packets().map_err(std::io::Error::other)?;
        let mut reply = Vec::new();
        while tls.wants_write() {
            tls.write_tls(&mut reply)?;
        }
        if !reply.is_empty() {
            write_message(&mut socket, PRE_LOGIN, &reply)?;
        }
    }
    names
        .lock()
        .unwrap()
        .push(tls.server_name().map(str::to_owned));

    let mut stream = StreamOwned::new(tls, socket);
    read_message(&mut stream)?;
    let mut tokens = Vec::new();
    match answer {
        Answer::Redirect(host, port) => {
            let mut route = vec![0];
            route.extend(port.to_le_bytes());
            route.extend(long_text(host, 1));
            let mut change = vec![20];
            change.extend(sized(&route));
            change.extend([0, 0]);
            tokens.push(0xE3);
            tokens.extend(sized(&change));
        }
        Answer::Error(number, message) => {
            let mut error = number.to_le_bytes().to_vec();
            error.extend([1, 14]);
            error.extend(long_text(message, 1));
            error.extend([0, 0, 0, 0, 0, 0]);
            tokens.push(0xAA);
            tokens.extend(sized(&error));
        }
        Answer::Welcome(..) => {}
    }
    tokens.extend(DONE);
    write_message(&mut stream, RESPONSE, &tokens)?;

    let Answer::Welcome(database, edition) = answer else {
        return Ok(());
    };
    loop {
        read_message(&mut stream)?;
        // A text and a number, without names.
        let mut row = vec![0x81, 2, 0];
        row.extend([0, 0, 0, 0, 0, 0, 0xE7, 0, 1, 0, 0, 0, 0, 0, 0]);
        row.extend([0, 0, 0, 0, 0, 0, 0x38, 0]);
        row.push(0xD1);
        row.extend(long_text(database, 2));
        row.extend(edition.to_le_bytes());
        row.extend(DONE);
        write_message(&mut stream, RESPONSE, &row)?;
    }
}

const DONE: [u8; 13] = [0xFD, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

fn sized(contents: &[u8]) -> Vec<u8> {
    let length = u16::try_from(contents.len()).unwrap();
    [&length.to_le_bytes(), contents].concat()
}

/// Its length counts units of `unit` characters or bytes.
fn long_text(text: &str, unit: u16) -> Vec<u8> {
    let characters: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let length = u16::try_from(text.encode_utf16().count()).unwrap() * unit;
    [&length.to_le_bytes(), characters.as_slice()].concat()
}

const SHORT: Duration = Duration::from_millis(5);
const LONG: Duration = Duration::from_secs(20);

#[tokio::test]
async fn a_redirect_is_followed_and_the_certificate_is_for_the_new_name() {
    let database = FakeServer::start(vec![Answer::Welcome("orders", 5)]);
    let gateway = FakeServer::start(vec![Answer::Redirect(
        "localhost\\instance".into(),
        database.port,
    )]);

    let connected = connect(&gateway.options()).await.unwrap();

    assert_eq!(connected.database.as_deref(), Some("orders"));
    assert!(connected.one_database);
    assert_eq!(gateway.names(), [None]);
    assert_eq!(database.names(), [Some("localhost".into())]);
}

#[tokio::test]
async fn a_second_redirect_is_not_followed() {
    let second = FakeServer::start(vec![Answer::Redirect("localhost".into(), 1)]);
    let first = FakeServer::start(vec![Answer::Redirect("localhost".into(), second.port)]);

    let error = connect(&first.options()).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Connect);
    assert!(error.message.contains("sent it on again"), "{error}");
    assert_eq!(second.names().len(), 1);
}

#[tokio::test]
async fn a_redirect_to_an_untrusted_server_fails() {
    let database = FakeServer::start(vec![Answer::Welcome("orders", 5)]);
    let mut options = database.options();
    options.host = "localhost".into();
    options.trust_server_certificate = false;

    let error = connect(&options).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Certificate);
}

const STARTING: &str = "Database 'orders' is not currently available.";

#[tokio::test]
async fn a_paused_database_is_waited_for() {
    let paused = Answer::Error(NOT_AVAILABLE, STARTING);
    let server = FakeServer::start(vec![
        paused.clone(),
        paused.clone(),
        Answer::Welcome("orders", 5),
    ]);
    let connected = connect_within(LONG, SHORT, &server.options()).await;
    assert_eq!(connected.unwrap().database.as_deref(), Some("orders"));
    assert_eq!(server.names().len(), 3);

    let server = FakeServer::start(vec![paused]);
    let limit = Duration::from_millis(500);
    let error = connect_within(limit, SHORT, &server.options()).await;
    let error = error.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Connect);
    assert!(error.message.contains(STARTING), "{error}");
}

#[tokio::test]
async fn another_refusal_is_reported_at_once() {
    let refused = "Cannot open database \"orders\" requested by the login.";
    let server = FakeServer::start(vec![Answer::Error(4060, refused)]);

    let error = connect(&server.options()).await.err().unwrap();

    assert_eq!(error.kind, ErrorKind::Authentication);
    assert_eq!((error.code, error.message.as_str()), (Some(4060), refused));
    assert_eq!(server.names().len(), 1);
}

/// Covers connections that were saved before the form understood this.
#[tokio::test]
async fn a_server_with_a_protocol_and_a_port_works() {
    let server = FakeServer::start(vec![Answer::Welcome("master", 3)]);
    let mut options = server.options();
    options.host = format!("tcp:127.0.0.1,{}", server.port);
    options.port = 1;

    let connected = connect(&options).await.unwrap();

    assert!(!connected.one_database);
}

#[tokio::test]
async fn on_azure_a_connection_stays_in_its_database() {
    let cancel = CancellationToken::new();
    for (database, list_from) in [("orders", Some("master".into())), ("master", None)] {
        let server = FakeServer::start(vec![Answer::Welcome(database, 5)]);
        let mut connection = SqlServer.connect(&server.options()).await.unwrap();
        assert_eq!(connection.reach(), Reach::Database { list_from });
        assert_eq!(connection.use_database(database, &cancel).await, Ok(()));

        let other = Scope {
            database: "archive".into(),
            schema: None,
        };
        for result in [
            connection.use_database("archive", &cancel).await,
            connection.list_tables(&other, &cancel).await.map(|_| ()),
        ] {
            assert_eq!(result.unwrap_err().kind, ErrorKind::Unsupported);
        }
        assert!(connection.is_open());
    }
}

#[test]
fn the_library_sets_no_time_limits() {
    let server = FakeServer::start(vec![Answer::Welcome("master", 3)]);
    let address = Address {
        host: "localhost".into(),
        port: 1433,
    };
    let config = config(&server.options(), &address);
    assert_eq!(config.get_command_timeout(), None);
    assert_eq!(config.get_handshake_timeout(), None);
}
