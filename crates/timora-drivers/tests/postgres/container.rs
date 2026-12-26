//! PostgreSQL servers in Docker, shared by the tests of one run.

use std::{
    env,
    hash::{BuildHasher, RandomState},
    io::Write,
    process::{self, Child, Command, Stdio},
    time::{Duration, Instant},
};

use timora_core::{ConnectionOptions, Driver, DriverError, ErrorKind};
use timora_drivers::PostgreSql;
use tokio::{sync::OnceCell, time::sleep};

const IMAGE: &str = "postgres:18-alpine";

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

/// A server without encryption, or `None` where Docker is missing. Tests return early
/// then, unless `TIMORA_REQUIRE_DOCKER` is set, as it is in CI.
pub async fn server() -> Option<&'static ConnectionOptions> {
    static SERVER: OnceCell<Started> = OnceCell::const_new();
    let start = || async {
        let command = "docker-entrypoint.sh postgres & cat > /dev/null";
        start("plain", command, &[], false).await
    };
    shared(SERVER.get_or_init(start).await)
}

/// A server that only accepts encrypted connections, with this certificate, which
/// nobody has signed.
#[allow(dead_code)] // The tests of the app do not need it.
pub async fn encrypted_server(certificate: &str, key: &str) -> Option<&'static ConnectionOptions> {
    static SERVER: OnceCell<Started> = OnceCell::const_new();
    let start = || async {
        let command = "echo \"$CERTIFICATE\" > /tmp/server.crt; echo \"$KEY\" > /tmp/server.key; \
             echo 'local all all trust' > /tmp/hba.conf; \
             echo 'hostssl all all all scram-sha-256' >> /tmp/hba.conf; \
             chmod 600 /tmp/server.key; chown postgres /tmp/server.* /tmp/hba.conf; \
             docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tmp/server.crt \
             -c ssl_key_file=/tmp/server.key -c hba_file=/tmp/hba.conf & cat > /dev/null";
        let environment = [("CERTIFICATE", certificate), ("KEY", key)];
        start("tls", command, &environment, true).await
    };
    shared(SERVER.get_or_init(start).await)
}

fn shared(started: &'static Started) -> Option<&'static ConnectionOptions> {
    match started {
        Ok(container) => container.as_ref().map(|container| &container.options),
        Err(reason) => panic!("{reason}"),
    }
}

async fn start(
    name: &str,
    command: &str,
    environment: &[(&str, &str)],
    trust_server_certificate: bool,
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
            b"\nSKIPPED: the PostgreSQL tests did not run, because Docker is not running.\n\n",
        );
        return Ok(None);
    }

    let password = format!("p@ss/w:rd%{:016x}", RandomState::new().hash_one(0));
    let mut options = ConnectionOptions {
        host: "127.0.0.1".into(),
        port: 0,
        database: None,
        user: "postgres".into(),
        password: password.clone().into(),
        trust_server_certificate,
        mongodb: Default::default(),
    };
    let name = format!("timora-test-postgres-{name}-{}", process::id());
    let mut docker = Command::new("docker");
    docker
        .args(["run", "--rm", "--interactive", "--name", &name])
        .args(["--publish", "127.0.0.1::5432"])
        .args(["--entrypoint", "/bin/sh"]);
    for (key, value) in [("POSTGRES_PASSWORD", &*password)]
        .iter()
        .chain(environment)
    {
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
            return Err(format!("The PostgreSQL container ended with {status}."));
        }
        let mut problem = DriverError::new(ErrorKind::Connect, "It has no port yet.");
        if let Some(port) = published_port(&name) {
            if !is_running {
                is_running = true;
                end = Instant::now() + START_TIMEOUT;
            }
            options.port = port;
            match PostgreSql.connect(&options).await {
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
            return Err(format!("The PostgreSQL container did not start: {problem}"));
        }
        sleep(Duration::from_millis(500)).await;
    }
}

fn published_port(name: &str) -> Option<u16> {
    let output = Command::new("docker")
        .args(["port", name, "5432"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let address = String::from_utf8(output.stdout).ok()?;
    address.lines().next()?.rsplit(':').next()?.parse().ok()
}
