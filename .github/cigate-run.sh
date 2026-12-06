#!/bin/bash
set -eo pipefail
cargo test -p turboreld --test turboreld --no-run 2>&1 | tail -1; timeout 2400 cargo test -p turboreld --test turboreld 2>&1 | grep -E "running for over|FAILED|test result|panicked" | head -60; echo done
