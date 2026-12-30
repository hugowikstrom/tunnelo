#!/usr/bin/env bash
# Bygger agenten och WASM-klienten. Klienten läggs i server/static/skarm och
# checkas in, så att portalen går att köra utan Rust-verktyg.
set -euo pipefail
cd "$(dirname "$0")"

# Utan det här hamnar sökvägar från den egna hemkatalogen i filerna.
fore="--remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$PWD=/skarm"
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="--cfg=web_sys_unstable_apis $fore"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="$fore"

cargo test --release -q --workspace --exclude skarm-klient
cargo build --release -p tunnelo-skarm
cargo build --release -p skarm-klient --target wasm32-unknown-unknown
ut=../server/static/skarm
mkdir -p "$ut"
wasm-bindgen --target web --no-typescript --out-dir "$ut" --out-name skarm \
  "${CARGO_TARGET_DIR:-target}"/wasm32-unknown-unknown/release/skarm_klient.wasm
wasm-opt -O3 --all-features -o "$ut/skarm_bg.wasm" "$ut/skarm_bg.wasm"
ls -l "$ut"
