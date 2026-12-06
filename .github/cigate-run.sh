#!/bin/bash
set -eo pipefail
cargo xtask internals && cargo xtask verify
