#!/bin/bash
set -eo pipefail
set +e; rc=0
F="--features turborel-test-support/replication"
cargo test -q -p turborel $F --test integration storage_bounds 2>&1 | grep -E "test result|panicked|FAILED|^error" ; [ ${PIPESTATUS[0]} = 0 ] || rc=1
f=src/db/checkpoint.rs
python3 -c "import sys;p='$f';a='let owed = current.files.checkpoint_owed(logged);';b='let owed = current.files.checkpoint_owed(u64::MIN) && logged == u64::MAX;';s=open(p).read();assert s.count(a)==1;open(p,'w').write(s.replace(a,b))"
cargo build -q -p turborel $F --tests 2>&1 | grep -E "^error" && rc=1
if cargo test -q -p turborel $F --test integration storage_bounds::a_checkpoint_comes_due >/dev/null 2>&1; then echo "MUTANT SURVIVED checkpoint never owed"; rc=1; else echo "MUTANT CAUGHT checkpoint never owed"; fi
git checkout -q -- $f
exit $rc
