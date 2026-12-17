#!/bin/bash
# Build the unmodified rustbird-gui for aarch64 Debian 13 in Colima; output: web-unkernel/out/rustbird-gui
set -euo pipefail
cd "$(dirname "$0")/.."
B=$(mktemp -d); ln -sf "$(command -v docker)" "$B/docker"
export PATH="$B:/usr/bin:/bin:/usr/sbin:/sbin" DOCKER_CONFIG=$HOME/.docker-agent DOCKER_HOST=unix://$HOME/.colima/default/docker.sock
docker build -t rustbird-linux-arm64 web-unkernel
F="-Zcrate-attr=feature(trim_prefix_suffix,drop_guard)"
docker run --rm -v "$PWD":/src -v rustbird-cargo:/root/.cargo/registry -v rustbird-target:/target \
  -e CARGO_TARGET_DIR=/target -e RUSTFLAGS="$F" \
  -e CARGO_PROFILE_RELEASE_LTO=${LTO:-false} -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS=${CGU:-16} rustbird-linux-arm64 \
  sh -c 'cargo build --release -p rustbird-gui --bin rustbird-gui && mkdir -p web-unkernel/out && cp /target/release/rustbird-gui web-unkernel/out/ && ls -la web-unkernel/out'
