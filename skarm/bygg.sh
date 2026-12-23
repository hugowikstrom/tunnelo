#!/usr/bin/env bash
# Bygger agenten och WASM-klienten. Klienten läggs i server/static/skarm och
# checkas in, så att portalen går att köra utan Rust-verktyg.
set -euo pipefail
cd "$(dirname "$0")"
cargo test --release -q --workspace --exclude skarm-klient
cargo build --release -p tunnelo-skarm
cargo build --release -p skarm-klient --target wasm32-unknown-unknown
ut=../server/static/skarm
mkdir -p "$ut"
wasm-bindgen --target web --no-typescript --out-dir "$ut" --out-name skarm \
  target/wasm32-unknown-unknown/release/skarm_klient.wasm
wasm-opt -O3 --all-features -o "$ut/skarm_bg.wasm" "$ut/skarm_bg.wasm"
ls -l "$ut"
