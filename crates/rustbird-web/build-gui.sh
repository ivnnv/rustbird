#!/bin/bash
# Build rustbird-gui for the browser into crates/rustbird-web/www/gui/ (served by serve.ts at /gui/).
set -euo pipefail
cd "$(dirname "$0")/../.."
TC=${TOOLCHAIN:-$HOME/.rustup/toolchains/nightly-2026-05-06-aarch64-apple-darwin/bin}
F="-Zcrate-attr=feature(trim_prefix_suffix,drop_guard)"
export CARGO_PROFILE_RELEASE_LTO=${LTO:-false} CARGO_PROFILE_RELEASE_CODEGEN_UNITS=${CGU:-16}
RUSTFLAGS="$F" CARGO_HOST_RUSTFLAGS="$F" RUSTC=$TC/rustc $TC/cargo -Zhost-config -Ztarget-applies-to-host \
  build --release -p rustbird-gui --bin rustbird-gui --target wasm32-unknown-unknown
OUT=crates/rustbird-web/www/gui
wasm-bindgen --target web --no-typescript --out-dir $OUT/pkg target/wasm32-unknown-unknown/release/rustbird-gui.wasm
ICONS=$(dirname "$($TC/cargo metadata --format-version 1 | python3 -c 'import json,sys; print(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"]=="gpui-kit-assets"))')")/assets/icons
mkdir -p $OUT/assets && rsync -a --delete "$ICONS/" $OUT/assets/icons/
W=$OUT/pkg/rustbird-gui_bg.wasm
echo "wasm raw $(stat -f%z $W) bytes, gzip $(gzip -9c $W | wc -c) bytes"
