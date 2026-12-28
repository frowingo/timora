# Development

## Setup

Install [rustup](https://rustup.rs); it picks the toolchain from
`rust-toolchain.toml`. The first build compiles GPUI and takes several minutes.

- **macOS:** the Xcode command line tools.
- **Ubuntu or Debian:** run `scripts/setup-linux.sh`, which also installs rustup.
- **Windows:** see the
  [GPUI Kit installation guide](https://gpui-kit.com/docs/installation).

A machine without a display can build Timora and run every test. To open the
window there, see [below](#without-a-display).

## Tests with real servers

`cargo test -p timora-drivers` starts SQL Server 2022, MongoDB 8, PostgreSQL 18, MySQL 8.4 and
the emulator of Azure Cosmos DB in containers and removes them at the end. The tests of SQLite need no server. `timora-app` does the same for its tests of the connection form,
the explorer and queries. The first run downloads the image. Each run has its
own container, port and random password, so runs do not disturb each other.

Without Docker these tests print `SKIPPED` and pass. Set
`TIMORA_REQUIRE_DOCKER=1` to make that a failure, as CI does on Linux. A cloud
agent may have Docker installed but not running; start it with `dockerd &`.

There is no ARM image of SQL Server. On Apple Silicon Docker has to translate it, which has
not been tried yet.

## Seeing the app from a script

The `driver` feature controls the real app without moving the pointer. It works
in debug builds only.

```sh
printf 'type SELECT 1\nscreenshot /tmp/timora.png\n' \
  | GPUI_KIT_DRIVER=stdin cargo run --features driver
```

Useful commands: `click label:Run`, `key secondary-t`, `find role:tab`,
`resize 900 600`, `appearance dark`. The full list is in
[Driving an app](https://gpui-kit.com/docs/driver).

An icon missing from a screenshot is usually not in the kit's bundled set: check
`default-icons.txt` in the `gpui-kit-assets` source.

The app uses your real connections and keychain. On Linux, set `XDG_CONFIG_HOME`
to an empty folder to start without them.

### Without a display

On Ubuntu, install `xvfb`, `mesa-vulkan-drivers` and `imagemagick`. The
`screenshot` command does not work there, so capture the virtual screen. Commands
sent before the window is open fail, hence the pauses.

```sh
cargo build --features driver
Xvfb :9 -screen 0 1100x700x24 &
(sleep 4; echo 'click id:add-connection'; sleep 1
 DISPLAY=:9 import -window root /tmp/timora.png) \
  | DISPLAY=:9 XDG_CONFIG_HOME=$(mktemp -d) GPUI_KIT_DRIVER=stdin \
    GPUI_KIT_DRIVER_SIZE=1100x700 target/debug/timora
```

Saving a connection fails without a keyring, which is a good way to see the
error. With `gnome-keyring` running inside `dbus-run-session` it works.

Prefer a UI test for behaviour that must keep working. See
`crates/timora-app/src/query/tests.rs` for the pattern, and
`crates/timora-app/src/connections/tests.rs` for one that waits for a driver.
