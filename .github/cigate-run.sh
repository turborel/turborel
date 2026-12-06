#!/bin/bash
set -eo pipefail
cargo xtask internals && cargo xtask verify 2>&1 | tee /tmp/v.log | tail -40; echo "result lines: $(grep -c "^test result" /tmp/v.log)"; echo "failed lines: $(grep "^test result" /tmp/v.log | grep -vc " 0 failed")"
