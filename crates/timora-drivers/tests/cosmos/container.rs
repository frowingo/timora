//! The emulator of Azure Cosmos DB in Docker, shared by the tests of one run.

use std::{
    env,
    hash::{BuildHasher, RandomState},
    io::Write,
    process::{self, Child, Command, Stdio},
    time::{Duration, Instant},
};

use azure_data_cosmos::{
    AccountReference, CosmosClient, CosmosRuntime, RoutingStrategy,
    options::{BinaryEncodingOptions, ConnectionPoolOptions},
};
use secrecy::ExposeSecret as _;
use timora_core::{ConnectionOptions, Driver, DriverError, ErrorKind, MongoDbSettings};
use timora_drivers::CosmosDb;
use tokio::{sync::OnceCell, time::sleep};

/// The one for Linux. It has no other tag for a version that is not a date.
/// `vnext-preview` of December 2026. It has no numbered versions, so this names one.
const IMAGE: &str = "mcr.microsoft.com/cosmosdb/linux/azure-cosmos-emulator@sha256:84c17aaea89478e4bad9a6136ef3980952c4e19d482d82306c8d756127082c37";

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

/// An account, or `None` where Docker is missing. Tests return early then, unless
/// `TIMORA_REQUIRE_DOCKER` is set, as it is in CI.
pub async fn server() -> Option<&'static ConnectionOptions> {
    static SERVER: OnceCell<Started> = OnceCell::const_new();
    match SERVER.get_or_init(start).await {
        Ok(container) => container.as_ref().map(|container| &container.options),
        Err(reason) => panic!("{reason}"),
    }
}

pub fn options(host: &str, port: u16) -> ConnectionOptions {
    // The emulator accepts every key. These are 16 digits, which is also Base64.
    let key = format!("{:016x}", RandomState::new().hash_one(0));
    ConnectionOptions {
        host: host.into(),
        port,
        database: None,
        user: String::new(),
        password: key.into(),
        trust_server_certificate: false,
        mongodb: MongoDbSettings::default(),
    }
}

/// A client to create data with. It speaks HTTP/1.1 for the same reason as the driver.
pub async fn client(server: &ConnectionOptions) -> CosmosClient {
    let pool = ConnectionPoolOptions::builder().with_is_http2_allowed(false);
    let runtime = CosmosRuntime::builder().with_connection_pool(pool.build().unwrap());
    let account = AccountReference::with_authentication_key(
        format!("{}:{}/", server.host, server.port).parse().unwrap(),
        server.password.expose_secret().to_owned(),
    );
    CosmosClient::builder()
        .with_runtime(runtime.build().await.unwrap())
        .with_binary_encoding_options(BinaryEncodingOptions::new().with_enabled(false))
        .build(account, RoutingStrategy::PreferredRegions(Vec::new()))
        .await
        .unwrap()
}

async fn start() -> Started {
    let mut options = options("http://127.0.0.1", 0);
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
            b"\nSKIPPED: the Cosmos DB tests did not run, because Docker is not running.\n\n",
        );
        return Ok(None);
    }

    let name = format!("timora-test-cosmos-{}", process::id());
    let mut process = Command::new("docker")
        .args(["run", "--rm", "--interactive", "--name", &name])
        .args(["--publish", "127.0.0.1::8081"])
        .args(["--entrypoint", "/bin/bash"])
        .args([IMAGE, "-c"])
        .arg(
            "/home/cosmosdev/docker_entrypoint.sh --protocol http --enable-explorer false \
             --enable-telemetry false \
             --log-level error & cat > /dev/null",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("Docker could not be started: {error}"))?;

    let mut end = Instant::now() + DOWNLOAD_TIMEOUT;
    let mut is_running = false;
    loop {
        if let Ok(Some(status)) = process.try_wait() {
            return Err(format!("The Cosmos DB emulator ended with {status}."));
        }
        let mut problem = DriverError::new(ErrorKind::Connect, "It has no port yet.");
        if let Some(port) = published_port(&name) {
            if !is_running {
                is_running = true;
                end = Instant::now() + START_TIMEOUT;
            }
            options.port = port;
            match CosmosDb.connect(&options).await {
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
            return Err(format!("The Cosmos DB emulator did not start: {problem}"));
        }
        sleep(Duration::from_millis(500)).await;
    }
}

fn published_port(name: &str) -> Option<u16> {
    let output = Command::new("docker")
        .args(["port", name, "8081"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let address = String::from_utf8(output.stdout).ok()?;
    address.lines().next()?.rsplit(':').next()?.parse().ok()
}
