#!/bin/bash
set -eo pipefail
cargo xtask verify 2>&1 | tail -60
