# Development

## Setup

Install [rustup](https://rustup.rs); it picks the toolchain from
`rust-toolchain.toml`. The first build compiles GPUI and takes several minutes.

- **macOS:** the Xcode command line tools.
- **Ubuntu or Debian:** run `scripts/setup-linux.sh`, which also installs rustup.
- **Windows:** see the
  [GPUI Kit installation guide](https://gpui-kit.com/docs/installation).

A machine without a display can build Timora and run every test, but cannot open
the window.

## SQL Server tests

`cargo test -p timora-drivers` starts SQL Server 2022 in a container and removes
it at the end. The first run downloads the image. Each run has its own
container, port and random password, so runs do not disturb each other.

Without Docker these tests print `SKIPPED` and pass. Set
`TIMORA_REQUIRE_DOCKER=1` to make that a failure, as CI does on Linux. A cloud
agent may have Docker installed but not running; start it with `dockerd &`.

There is no ARM image. On Apple Silicon Docker has to translate it, which has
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

Prefer a UI test for behaviour that must keep working. See
`crates/timora-app/src/query/tests.rs` for the pattern.
