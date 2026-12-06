#!/bin/bash
set -eo pipefail
set +e; rc=0
cargo xtask internals --seal 2>&1 | tail -3; git diff doc/internals/map.tsv
cargo fmt --all -- --check || rc=1
cargo clippy -q --workspace --all-targets --features turborel-test-support/replication -- -D warnings || rc=1
rustup target add x86_64-pc-windows-gnu x86_64-apple-darwin >/dev/null 2>&1
cargo clippy -q -p turborel --lib --tests --all-features --target x86_64-pc-windows-gnu -- -D warnings || rc=1
cargo clippy -q -p turborel --lib --tests --all-features --target x86_64-apple-darwin -- -D warnings || rc=1
cargo xtask internals || rc=1
cargo test -q -p turborel --lib -- engine::rows 2>&1 | tail -15 || rc=1
for i in $(seq 30); do cargo test -q -p turborel --lib -- engine::rows::frozen::compact > /tmp/l.log 2>&1 || { echo "LOOP-FAIL $i"; tail -20 /tmp/l.log; rc=1; break; }; done; echo LOOP-DONE
exit $rc
