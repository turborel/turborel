#!/bin/bash
set -eo pipefail
cargo fmt --all -- --check && cargo clippy -q --workspace --all-targets --features turborel-test-support/replication -- -D warnings && cargo xtask internals && echo QUICK-GREEN
