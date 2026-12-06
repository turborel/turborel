#!/bin/bash
set -eo pipefail
cargo fmt --all --check && cargo clippy -q --workspace --all-targets --all-features -- -D warnings && cargo test -q -p turborel-server --lib -- cluster::roles cluster::tests::derived cluster::tests::copied cluster::tests::closed cluster::tests::emptied cluster::tests::ranges cluster::tests::roled 2>&1 | tail -25 && cargo xtask internals --seal && git diff doc/internals/map.tsv
D=cluster::roles::tests::closed_a_copy_is_taken_of_a_certificate_binding_the_range_copied
C=cluster::tests::derived::closed_a_writer_bound_to_its_range_alone_copies_it_as_a_range
R=cluster::tests::derived::a_copy_that_loses_its_range_to_another_leaves_the_others
cargo test -q -p turborel-server --lib --no-run
m() {
  python3 -c 'import sys;p,o,r=sys.argv[1:4];s=open(p).read();assert s.count(o)==1,o;open(p,"w").write(s.replace(o,r))' "$2" "$3" "$4"
  shift 4
  if cargo test -q -p turborel-server --lib -- "$@" > /tmp/m.log 2>&1; then echo "MUTANT-SURVIVED $NAME"; tail -5 /tmp/m.log; else echo "MUTANT-CAUGHT $NAME"; grep -E 'test result|FAILED|failed' /tmp/m.log | head -4; fi
  git checkout -- server/src
}
NAME=derived-copies-open; m x server/src/cluster/roles.rs '        self.closed.then_some((*group, *to))' '        Some((*group, *to))' $D
NAME=derived-copies-never; m x server/src/cluster/roles.rs '        self.closed.then_some((*group, *to))' '        self.closed.then_some((*group, *to)).filter(|_| false)' $D $C
NAME=derived-copies-source-unbound; m x server/src/cluster/roles.rs '            return self.refused((what, askers), source).or_else(' '            return self.role_refused(what, askers).or_else(' $D $C
NAME=derived-copies-own-unbound; m x server/src/cluster/roles.rs '.or_else(|| self.bindings.own_refused(made));' '.or_else(|| self.bindings.own_refused(source));' $D
NAME=derived-copies-named-taken; m x server/src/cluster/pages/copied.rs '        if named.contains(&to) {' '        if named.contains(&to) && to == 0 {' $R
NAME=derived-copies-group-raced; m x server/src/cluster/pages/copied.rs '        if client.statuses().values().any(|s| s.as_ref().is_ok_and(|s| s.known)) {' '        if client.statuses().values().any(|s| s.as_ref().is_ok_and(|s| s.known)) && to == 0 {' $R
NAME=derived-copies-loser-drops; m x server/src/cluster/pages/copied.rs '                let _ = if first.get() {' '                let _ = if first.get() || to > 0 {' $R
echo MUTATIONS-DONE
