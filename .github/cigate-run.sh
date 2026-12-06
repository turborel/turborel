#!/bin/bash
set -eo pipefail
cargo xtask internals --seal; cargo xtask verify
