#!/bin/bash
set -eo pipefail
set +e
rustup target add x86_64-pc-windows-gnu x86_64-apple-darwin >/dev/null 2>&1
echo "== clippy linux"; cargo clippy -q --keep-going --workspace --all-targets --features turborel-test-support/replication -- -D warnings > /tmp/c.log 2>&1; echo "clippy rc=$?"; grep -E '^(error|warning)|-->' /tmp/c.log | head -30
cargo build -q --release -p turboreld > /tmp/b.log 2>&1; echo "release rc=$?"; tail -3 /tmp/b.log
cargo run -q -p xtask -- file-length 2>&1 | tail -3
cargo build -q --workspace --bins --examples 2>&1 | tail -3
cargo test -q -p turborel-cli --test cli -- manual:: 2>&1 | grep -E "^    manual::|test result|left:|right:" | head -10
cargo test -q -p xtask 2>&1 | grep -E "test result|panicked" | head -5
cargo run -q -p xtask -- internals --seal --unaffected 11-server "D3702 now records the eight a processor measured on two processors too; the chapter names no count and its account of the quota still holds" 2>&1 | tail -1
for C in 02-invariants 04-execution 13-plugins; do cargo run -q -p xtask -- internals --seal --unaffected $C "the os crate is a third crate allowed unsafe code; what the chapter says of the core and of unsafe code still holds" 2>&1 | tail -1; done; cargo run -q -p xtask -- internals --seal 2>&1 | tail -3; git diff doc/internals | cat
cargo xtask internals 2>&1 | tail -5
for T in x86_64-pc-windows-gnu x86_64-apple-darwin; do echo "== clippy $T"; cargo clippy -q --keep-going -p turborel-os -p turborel --all-targets --features turborel/test-hooks --target $T -- -D warnings 2>&1 | grep -E '^(error|warning)|-->' | head -30; done
echo "== unit"; cargo test -q -p turborel --lib memory::limit 2>&1 | grep -E "test result|panicked|left|right" | head -10
echo "== server"; cargo test -q -p turborel-server --test server memory_limit 2>&1 | grep -E "test result|panicked|left|right" | head -10
echo "== contained"; cargo test -q -p turboreld --test turboreld contained 2>&1 | grep -E "test result|panicked|left|right|passed by" | head -10
echo "== settings doc"; cargo test -q -p turborel-cli --test cli -- manual::operator 2>&1 | grep -E "^    manual::|test result|left:|right:" | head -10
echo "== rustdoc"; RUSTDOCFLAGS="-D warnings" cargo doc -q --no-deps -p turborel 2>&1 | grep -E "^(error|warning)|-->" | head
