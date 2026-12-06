#!/bin/bash
set -eo pipefail
rustup target add x86_64-pc-windows-gnu x86_64-apple-darwin; cargo fmt --all --check && cargo test -q -p xtask && cargo clippy -q --workspace --all-targets --all-features -- -D warnings && cargo clippy -q -p turborel --lib --tests --all-features --target x86_64-pc-windows-gnu -- -D warnings && cargo clippy -q -p turborel --lib --tests --all-features --target x86_64-apple-darwin -- -D warnings && cargo xtask internals && cargo xtask verify
