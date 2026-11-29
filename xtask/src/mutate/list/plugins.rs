//! The mutations of external plug-ins (RULES.md R-TEST-9, D167 to D173)
//! cover a program's errors, the directories and the owner that bound what
//! runs, batching, determinism, the limit on a message, EXPLAIN's plug-in
//! calls and DROP RESTRICT, then the packages' versions, digests,
//! signatures, resolution and lock. The plug-in kinds, the SDK, and the
//! package files, starter and licenses of `turborel extension` have files
//! of their own.

use super::{Mutation, Package};

pub(super) mod files;
pub(super) mod hosted;
pub(super) mod kinds;
pub(super) mod planner;
pub(super) mod replication;
pub(super) mod sdk;
pub(super) mod settings;

/// The mutations of extensions and their processes.
pub const PLUGINS: [Mutation; 10] = [
    Mutation {
        name: "plugin-error-class-dropped",
        package: Package::Core,
        breaks: "a program's ERROR of a class a routine may raise is 38000, its state lost",
        file: "src/plugin/errors.rs",
        original: "let kept = SqlState::parse(state).filter(|s| KEPT_CLASSES.contains(&s.class()));",
        replacement: "let kept = SqlState::parse(state).filter(|s| s.class().is_empty());",
        integration: &["plugin_failures::errors_and_crashes_are_mapped_and_restarted", "plugins::procedures_run_sql_in_the_transaction"],
        unit: &[],
    },
    Mutation {
        name: "plugin-directory-unchecked",
        package: Package::Core,
        breaks: "a directory under none of PLUGINS.DIRECTORIES is loaded",
        file: "src/plugin/limits.rs",
        original: "        if held {\n",
        replacement: "        if true {\n",
        integration: &["plugin_failures::who_loads_what_from_where"],
        unit: &[],
    },
    Mutation {
        name: "plugin-owner-unchecked",
        package: Package::Core,
        breaks: "a user who is not the database's owner loads an extension",
        file: "src/db/extensions/session.rs",
        original: ".filter(|o| *o != *self.auth())",
        replacement: ".filter(|o| o.is_empty())",
        integration: &["plugin_failures::who_loads_what_from_where"],
        unit: &[],
    },
    Mutation {
        name: "plugin-batch-of-one",
        package: Package::Core,
        breaks: "a scalar function's rows are sent one a call, not BATCH at a time",
        file: "src/plugin/bridge/scalar.rs",
        original: "for chunk in rows.chunks(self.batch.max(1)) {",
        replacement: "for chunk in rows.chunks(1) {",
        integration: &["plugins::scalar_functions_are_called_in_batches"],
        unit: &[],
    },
    Mutation {
        name: "plugin-determinism-trusted",
        package: Package::Core,
        breaks: "a function its manifest leaves NOT DETERMINISTIC may generate a column",
        file: "src/plugin/bridge/scalar.rs",
        original: "        self.deterministic\n",
        replacement: "        self.deterministic || true\n",
        integration: &["plugin_failures::determinism_is_the_manifests"],
        unit: &[],
    },
    Mutation {
        name: "plugin-message-limit-ignored",
        package: Package::Core,
        breaks: "a message longer than PLUGINS.MAX_MESSAGE_BYTES is read",
        file: "src/plugin/wire.rs",
        original: "    if u64::from(length) > max {\n",
        replacement: "    if u64::from(length) > u64::MAX {\n",
        integration: &["plugin_failures::timeouts_cancels_and_limits"],
        unit: &[],
    },
    Mutation {
        name: "plugin-calls-unexplained",
        package: Package::Core,
        breaks: "EXPLAIN names no plug-in call",
        file: "src/db/explain.rs",
        original: "    if calls.is_empty() {\n",
        replacement: "    if true {\n",
        integration: &["plugins::drop_restrict_and_cascade"],
        unit: &[],
    },
    Mutation {
        name: "plugin-restrict-ignored",
        package: Package::Core,
        breaks: "DROP EXTENSION RESTRICT drops it while a view calls its function",
        file: "src/db/extensions.rs",
        original: "if !cascade && !abandoned.is_empty() {",
        replacement: "if false && !abandoned.is_empty() {",
        integration: &["plugins::drop_restrict_and_cascade"],
        unit: &[],
    },
    Mutation {
        name: "plugin-start-bound-call",
        package: Package::Core,
        breaks: "a program starting is given no more time than a call",
        file: "src/plugin/limits.rs",
        original: "        self.timeout().map(|t| t.max(Duration::from_millis(LEAST_START_MS)))",
        replacement: "        self.timeout()",
        integration: &[],
        unit: &["plugin::limits::tests::the_limits_are_the_settings_told"],
    },
    Mutation {
        name: "plugin-type-process-wide",
        package: Package::Core,
        breaks: "an extension's type is one for every database in the process, its values made by another database's processes",
        file: "src/plugin/bridge/types.rs",
        original: "    let key = (owner, extension.to_owned(), name.to_owned(), ordered);",
        replacement: "    let key = (0, extension.to_owned(), name.to_owned(), ordered);",
        integration: &["plugin_kinds::each_database_makes_its_types_values_itself"],
        unit: &[],
    },
];

/// The mutations of packages, their resolution and lock.
pub const PACKAGES: [Mutation; 9] = [
    Mutation {
        name: "semver-caret-ceiling",
        package: Package::Core,
        breaks: "a caret range takes the next major version",
        file: "src/plugin/package/semver.rs",
        original: "(Some(m), _, _) => m.checked_add(1).map(|m| Version::new(m, 0, 0)),",
        replacement: "(Some(m), _, _) => m.checked_add(2).map(|m| Version::new(m, 0, 0)),",
        integration: &[],
        unit: &["plugin::package::semver::tests::ranges_are_npm_style"],
    },
    Mutation {
        name: "semver-prerelease-unasked",
        package: Package::Core,
        breaks: "a range takes a prerelease it does not name",
        file: "src/plugin/package/semver.rs",
        original: "let asked = !v.is_prerelease() ||",
        replacement: "let asked = v.release() == v.release() ||",
        integration: &[],
        unit: &["plugin::package::semver::tests::prereleases_come_only_when_asked"],
    },
    Mutation {
        name: "semver-prerelease-after-release",
        package: Package::Core,
        breaks: "a prerelease orders after its release",
        file: "src/plugin/package/semver.rs",
        original: "(true, false) => Ordering::Greater,",
        replacement: "(true, false) => Ordering::Less,",
        integration: &[],
        unit: &["plugin::package::semver::tests::versions_parse_and_order_as_semantic_versions"],
    },
    Mutation {
        name: "archive-digest-unchecked",
        package: Package::Core,
        breaks: "a package entry whose digest is not its content's is read",
        file: "src/plugin/package/archive.rs",
        original: "if crypto.sha256(&content) != digest {",
        replacement: "if false && crypto.sha256(&content) != digest {",
        integration: &[],
        unit: &["plugin::package::tests::a_package_packs_writes_and_reads_back"],
    },
    Mutation {
        name: "installed-digest-unchecked",
        package: Package::Core,
        breaks: "an installed file changed since it was installed is loaded",
        file: "src/plugin/package/install.rs",
        original: "if crypto.sha256(&content) != *digest {",
        replacement: "if false && crypto.sha256(&content) != *digest {",
        integration: &[],
        unit: &["plugin::package::tests::installing_checks_digests_and_signatures"],
    },
    Mutation {
        name: "trust-untrusted-key-accepted",
        package: Package::Core,
        breaks: "a package signed by a key not trusted is installed though a signature is required",
        file: "src/plugin/package/trust.rs",
        original: "        if self.require_signed {\n            return Err(untrusted(&format!(\"{what} is signed by",
        replacement: "        if false {\n            return Err(untrusted(&format!(\"{what} is signed by",
        integration: &[],
        unit: &["plugin::package::tests::installing_checks_digests_and_signatures"],
    },
    Mutation {
        name: "resolve-no-backtracking",
        package: Package::Core,
        breaks: "resolution gives up at its first failed choice",
        file: "src/plugin/package/resolve.rs",
        original: "            chosen.pop();\n",
        replacement: "            chosen.pop();\n            return Ok(false);\n",
        integration: &[],
        unit: &["plugin::package::tests::resolution_picks_the_newest_compatible_set"],
    },
    Mutation {
        name: "resolve-pin-ignored",
        package: Package::Core,
        breaks: "a version pinned is not the one chosen",
        file: "src/plugin/package/resolve.rs",
        original: ".filter(|c| pinned.is_none_or(|p| *p == c.version))",
        replacement: ".filter(|c| pinned.is_none_or(|p| *p == c.version || p != &c.version))",
        integration: &[],
        unit: &["plugin::package::tests::resolution_picks_the_newest_compatible_set"],
    },
    Mutation {
        name: "lock-range-lost",
        package: Package::Core,
        breaks: "a lock forgets the range an explicit package was asked by",
        file: "src/plugin/package/lock.rs",
        original: "|r| format!(\"{EXPLICIT} {r}\")",
        replacement: "|_| format!(\"{EXPLICIT} *\")",
        integration: &[],
        unit: &["plugin::package::tests::a_lock_round_trips"],
    },
];
