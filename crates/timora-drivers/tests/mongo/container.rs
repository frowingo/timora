//! MongoDB servers in Docker, shared by the tests of one run.

use std::{
    env,
    hash::{BuildHasher, RandomState},
    io::Write,
    process::{self, Child, Command, Stdio},
    time::{Duration, Instant},
};

use timora_core::{ConnectionOptions, Driver, DriverError, ErrorKind, MongoDbSettings};
use timora_drivers::MongoDb;
use tokio::{sync::OnceCell, time::sleep};

const IMAGE: &str = "mongo:8";

/// Includes the time to download the image.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

const START_TIMEOUT: Duration = Duration::from_secs(120);

pub struct Container {
    pub options: ConnectionOptions,
    /// The container stops when this process ends, because that closes the
    /// container's standard input. Nothing is left behind, even after a crash.
    _process: Child,
}

type Started = Result<Option<Container>, String>;

/// A server with sign-in, or `None` where Docker is missing. Tests return early
/// then, unless `TIMORA_REQUIRE_DOCKER` is set, as it is in CI.
pub async fn server() -> Option<&'static ConnectionOptions> {
    static SERVER: OnceCell<Started> = OnceCell::const_new();
    let start = || async {
        let password = format!("p@ss/w:rd%{:016x}", RandomState::new().hash_one(0));
        let command = "docker-entrypoint.sh mongod --bind_ip_all & cat > /dev/null";
        let secrets = [
            ("MONGO_INITDB_ROOT_USERNAME", "root"),
            ("MONGO_INITDB_ROOT_PASSWORD", &password),
        ];
        let options = options("root", &password, MongoDbSettings::default());
        start("login", command, &secrets, options).await
    };
    shared(SERVER.get_or_init(start).await)
}

/// A replica set that has not been set up, and only accepts TLS with this
/// certificate, which nobody has signed. It has no sign-in.
#[allow(dead_code)] // The tests of the app do not need it.
pub async fn encrypted_server(certificate: &str) -> Option<&'static ConnectionOptions> {
    static SERVER: OnceCell<Started> = OnceCell::const_new();
    let start = || async {
        let command = "echo \"$CERTIFICATE\" > /tmp/server.pem; \
             mongod --bind_ip_all --replSet shop --tlsMode requireTLS \
             --tlsCertificateKeyFile /tmp/server.pem --tlsCAFile /tmp/server.pem \
             --tlsAllowConnectionsWithoutCertificates & cat > /dev/null";
        let settings = MongoDbSettings {
            srv: false,
            tls: true,
            options: "directConnection=true".into(),
        };
        let options = options("", "", settings);
        start("tls", command, &[("CERTIFICATE", certificate)], options).await
    };
    shared(SERVER.get_or_init(start).await)
}

fn shared(started: &'static Started) -> Option<&'static ConnectionOptions> {
    match started {
        Ok(container) => container.as_ref().map(|container| &container.options),
        Err(reason) => panic!("{reason}"),
    }
}

fn options(user: &str, password: &str, mongodb: MongoDbSettings) -> ConnectionOptions {
    ConnectionOptions {
        host: "127.0.0.1".into(),
        port: 0,
        database: None,
        user: user.into(),
        password: password.to_owned().into(),
        trust_server_certificate: true,
        mongodb,
    }
}

async fn start(
    name: &str,
    command: &str,
    environment: &[(&str, &str)],
    mut options: ConnectionOptions,
) -> Started {
    let docker = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !docker.is_ok_and(|status| status.success()) {
        if env::var_os("TIMORA_REQUIRE_DOCKER").is_some() {
            return Err("TIMORA_REQUIRE_DOCKER is set, but Docker is not running.".into());
        }
        // Written directly, because the test runner hides `eprintln!` output of
        // tests that pass.
        let _ = std::io::stderr().write_all(
            b"\nSKIPPED: the MongoDB tests did not run, because Docker is not running.\n\n",
        );
        return Ok(None);
    }

    let name = format!("timora-test-mongo-{name}-{}", process::id());
    let mut docker = Command::new("docker");
    docker
        .args(["run", "--rm", "--interactive", "--name", &name])
        .args(["--publish", "127.0.0.1::27017"])
        .args(["--entrypoint", "/bin/bash"]);
    for (key, value) in environment {
        // Without a value here, Docker takes it from the environment. That
        // keeps it out of the list of processes.
        docker.args(["--env", key]).env(key, value);
    }
    let mut process = docker
        .args([IMAGE, "-c", command])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("Docker could not be started: {error}"))?;

    let mut end = Instant::now() + DOWNLOAD_TIMEOUT;
    let mut is_running = false;
    loop {
        if let Ok(Some(status)) = process.try_wait() {
            return Err(format!("The MongoDB container ended with {status}."));
        }
        let mut problem = DriverError::new(ErrorKind::Connect, "It has no port yet.");
        if let Some(port) = published_port(&name) {
            if !is_running {
                is_running = true;
                end = Instant::now() + START_TIMEOUT;
            }
            options.port = port;
            match MongoDb.connect(&options).await {
                Ok(_) => {
                    return Ok(Some(Container {
                        options,
                        _process: process,
                    }));
                }
                Err(error) => problem = error,
            }
        }
        if Instant::now() > end {
            return Err(format!("The MongoDB container did not start: {problem}"));
        }
        sleep(Duration::from_millis(500)).await;
    }
}

fn published_port(name: &str) -> Option<u16> {
    let output = Command::new("docker")
        .args(["port", name, "27017"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let address = String::from_utf8(output.stdout).ok()?;
    address.lines().next()?.rsplit(':').next()?.parse().ok()
}
