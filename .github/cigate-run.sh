#!/bin/bash
set -eo pipefail
timeout 1500 cargo test --features turborel-test-support/replication --test integration -- replicated_state:: --skip outlasts_a_crash --test-threads 4 2>&1 | grep -E "DIAG|panicked|FAILED|test result|left:|right:|Err value" | head -120
