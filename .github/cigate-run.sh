#!/bin/bash
set -eo pipefail
cargo fmt --all --check && cargo clippy -q --workspace --all-targets --all-features -- -D warnings
