//! A MySQL server in Docker, shared by the tests of one run.

use std::{
    env,
    hash::{BuildHasher, RandomState},
    io::Write,
    process::{self, Child, Command, Stdio},
    time::{Duration, Instant},
};

use timora_core::{ConnectionOptions, Driver};
use timora_drivers::MySql;
use tokio::{sync::OnceCell, time::sleep};

const IMAGE: &str = "mysql:8.4";

/// Includes the time to download the image.
const START_TIMEOUT: Duration = Duration::from_secs(600);

pub struct Container {
    pub options: ConnectionOptions,
    /// The container stops when this process ends, because that closes the
    /// container's standard input. Nothing is left behind, even after a crash.
    _process: Child,
}

/// The shared server, or `None` where Docker is missing. Tests return early
/// then, unless `TIMORA_REQUIRE_DOCKER` is set, as it is in CI.
pub async fn server() -> Option<&'static ConnectionOptions> {
    static SERVER: OnceCell<Result<Option<Container>, String>> = OnceCell::const_new();
    match SERVER.get_or_init(start).await {
        Ok(container) => container.as_ref().map(|container| &container.options),
        Err(reason) => panic!("{reason}"),
    }
}

async fn start() -> Result<Option<Container>, String> {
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
            b"\nSKIPPED: the MySQL tests did not run, because Docker is not running.\n\n",
        );
        return Ok(None);
    }

    let password = format!("Aa1-{:016x}", RandomState::new().hash_one(process::id()));
    let name = format!("timora-test-mysql-{}", process::id());
    let mut process = Command::new("docker")
        .args(["run", "--rm", "--interactive", "--name", &name])
        .args(["--publish", "127.0.0.1::3306"])
        // Without a value here, Docker takes it from the environment below.
        // That keeps it out of the list of processes.
        .args(["--env", "MYSQL_ROOT_PASSWORD"])
        .args(["--entrypoint", "/bin/bash", IMAGE])
        .args([
            "-c",
            "docker-entrypoint.sh mysqld --local-infile=1 & cat > /dev/null",
        ])
        .env("MYSQL_ROOT_PASSWORD", &password)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        // It logs every start there.
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Docker could not be started: {error}"))?;

    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = process.try_wait() {
            return Err(format!("The MySQL container ended with {status}."));
        }
        if let Some(port) = published_port(&name) {
            let options = ConnectionOptions {
                host: "127.0.0.1".into(),
                port,
                database: None,
                user: "root".into(),
                password: password.clone().into(),
                trust_server_certificate: true,
                mongodb: Default::default(),
            };
            match MySql.connect(&options).await {
                Ok(_) => {
                    return Ok(Some(Container {
                        options,
                        _process: process,
                    }));
                }
                Err(error) if started.elapsed() > START_TIMEOUT => {
                    return Err(format!("MySQL did not start: {error}"));
                }
                Err(_) => {}
            }
        } else if started.elapsed() > START_TIMEOUT {
            return Err("The MySQL container did not start.".into());
        }
        sleep(Duration::from_millis(500)).await;
    }
}

fn published_port(name: &str) -> Option<u16> {
    let output = Command::new("docker")
        .args(["port", name, "3306"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let address = String::from_utf8(output.stdout).ok()?;
    address.lines().next()?.rsplit(':').next()?.parse().ok()
}
