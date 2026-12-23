#!/usr/bin/env bash
# Prepares an Ubuntu or Debian machine to build and test Timora.
# Used by CI and by cloud agents. Safe to run more than once.
set -euo pipefail
cd "$(dirname "$0")/.."

sudo=""
if [ "$(id -u)" -ne 0 ]; then sudo="sudo"; fi

# From GPUI Kit's own list, without the packages for features we do not use
# (web views, speech, Vulkan validation).
$sudo apt-get update
$sudo apt-get install -y --no-install-recommends \
  build-essential clang cmake pkg-config curl ca-certificates \
  libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev \
  libssl-dev libzstd-dev libvulkan1

if ! command -v rustup >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain none
  # shellcheck source=/dev/null
  . "$HOME/.cargo/env"
fi

# Reads the version and components from rust-toolchain.toml.
rustup show active-toolchain || rustup toolchain install
