#!/bin/bash
set -eo pipefail
cargo xtask internals 2>&1 | tail -2 && cargo xtask verify 2>&1 | tail -80
