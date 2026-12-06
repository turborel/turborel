#!/bin/bash
set -eo pipefail
cargo xtask internals && cargo xtask verify && echo VERIFY-GREEN && LIST=xtask/src/mutate/list/count.rs python3 - summarized-shadowed-whole summarized-least <<'PYEOF'
#!/usr/bin/env python3
# Hand-check of the summed-groups mutations: apply each, run its own tests, revert. Run in a gate lane's tree.
import re, subprocess, sys

import os
LIST = os.environ.get('LIST', 'xtask/src/mutate/list/areas/summed_groups.rs')
src = open(LIST).read()
consts = dict(re.findall(r'const (\w+): &str = "([^"]+)";', src))
pat = re.compile(r'name: "([^"]+)",.*?file: (\w+|"[^"]+"),\n\s+original: "((?:[^"\\]|\\.)*)",\n\s+replacement: "((?:[^"\\]|\\.)*)",\n\s+integration: &\[([^\]]*)\],\n\s+unit: &\[([^\]]*)\]', re.S)
only = set(sys.argv[1:])
bad = 0
for m in pat.finditer(src):
    name, f, orig, repl, integ, unit = m.groups()
    if only and name not in only:
        continue
    f = consts.get(f, f.strip('"'))
    orig = orig.encode().decode('unicode_escape')
    repl = repl.encode().decode('unicode_escape')
    names = lambda s: [consts.get(x.strip(), x.strip().strip('"')) for x in s.split(',') if x.strip()]
    text = open(f).read()
    assert text.count(orig) == 1, (name, 'snippet not once')
    open(f, 'w').write(text.replace(orig, repl))
    try:
        killed = True
        for kind, tests in (('--lib', names(unit)), ('--test integration', names(integ))):
            for t in tests:
                r = subprocess.run(f'cargo test -q --features turborel-test-support/replication -p turborel {kind} -- {t} --exact', shell=True, capture_output=True, text=True)
                ok = r.returncode == 0 and ' 1 passed' in r.stdout
                broken = 'error[E' in r.stderr or 'could not compile' in r.stderr
                ran = ' 1 failed' in r.stdout or 'panicked' in r.stdout + r.stderr
                verdict = 'COMPILE ERROR' if broken else ('PASSED (survived)' if ok else ('failed (killed)' if ran else 'NOT RUN'))
                print(f'{name}: {t}: {verdict}', flush=True)
                if broken or not ran:
                    print(r.stderr[-1500:], flush=True)
                killed = killed and ran and not broken
        if not killed:
            bad += 1
    finally:
        open(f, 'w').write(text)
print('MUTATIONS-ALL-KILLED' if bad == 0 else f'MUTATIONS-SURVIVED {bad}')
sys.exit(1 if bad else 0)
PYEOF
LIST=xtask/src/mutate/list/areas/group_tables.rs python3 - group-table-layout-bit-unset group-table-layout-unknown-bit-passed <<'PYEOF'
#!/usr/bin/env python3
# Hand-check of the summed-groups mutations: apply each, run its own tests, revert. Run in a gate lane's tree.
import re, subprocess, sys

import os
LIST = os.environ.get('LIST', 'xtask/src/mutate/list/areas/summed_groups.rs')
src = open(LIST).read()
consts = dict(re.findall(r'const (\w+): &str = "([^"]+)";', src))
pat = re.compile(r'name: "([^"]+)",.*?file: (\w+|"[^"]+"),\n\s+original: "((?:[^"\\]|\\.)*)",\n\s+replacement: "((?:[^"\\]|\\.)*)",\n\s+integration: &\[([^\]]*)\],\n\s+unit: &\[([^\]]*)\]', re.S)
only = set(sys.argv[1:])
bad = 0
for m in pat.finditer(src):
    name, f, orig, repl, integ, unit = m.groups()
    if only and name not in only:
        continue
    f = consts.get(f, f.strip('"'))
    orig = orig.encode().decode('unicode_escape')
    repl = repl.encode().decode('unicode_escape')
    names = lambda s: [consts.get(x.strip(), x.strip().strip('"')) for x in s.split(',') if x.strip()]
    text = open(f).read()
    assert text.count(orig) == 1, (name, 'snippet not once')
    open(f, 'w').write(text.replace(orig, repl))
    try:
        killed = True
        for kind, tests in (('--lib', names(unit)), ('--test integration', names(integ))):
            for t in tests:
                r = subprocess.run(f'cargo test -q --features turborel-test-support/replication -p turborel {kind} -- {t} --exact', shell=True, capture_output=True, text=True)
                ok = r.returncode == 0 and ' 1 passed' in r.stdout
                broken = 'error[E' in r.stderr or 'could not compile' in r.stderr
                ran = ' 1 failed' in r.stdout or 'panicked' in r.stdout + r.stderr
                verdict = 'COMPILE ERROR' if broken else ('PASSED (survived)' if ok else ('failed (killed)' if ran else 'NOT RUN'))
                print(f'{name}: {t}: {verdict}', flush=True)
                if broken or not ran:
                    print(r.stderr[-1500:], flush=True)
                killed = killed and ran and not broken
        if not killed:
            bad += 1
    finally:
        open(f, 'w').write(text)
print('MUTATIONS-ALL-KILLED' if bad == 0 else f'MUTATIONS-SURVIVED {bad}')
sys.exit(1 if bad else 0)
PYEOF
