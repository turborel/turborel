//! The mutations of what each statement spent and when the statistics
//! views' counts began (RULES.md D2540 to D2547, D2550, D2892, D4220): the
//! thread's meter, the waits by kind, the CPU clock's sampling and estimate, the
//! latency's buckets, the plan identifier, and the times the counts began.

use super::{Mutation, Package};

/// The core's test of a statement's pages and bytes.
const PAGES: &str = "statement_metering::a_statement_counts_its_pages_and_bytes";
/// The core's test of a wait for a lock.
const LOCK: &str = "statement_metering::a_wait_for_a_lock_is_counted_as_one";
/// The core's test of a wait for a worker.
const WORKER: &str = "statement_metering::a_wait_for_a_worker_is_the_next_statements";
/// The core's test of the plan identifier.
const PLAN: &str = "statement_metering::the_same_plan_has_the_same_identifier";
/// The core's test of the CPU clock's sampling.
const CPU: &str = "statement_metering::the_cpu_clock_is_read_of_few_statements";
/// The core's test of the CPU estimate.
const ESTIMATE: &str = "statement_metering::the_cpu_estimate_tracks_the_threads_cpu";
/// The unit test of a new session's first countdown.
const LEARNT: &str = "txn::stop::activity::sampling::tests::a_new_session_draws_from_the_mean_the_database_learnt";
/// The core's test of when the counts began.
const SINCE: &str = "statement_metering::the_views_tell_when_their_counts_began";

/// The mutations of the statements' metering, in the order they run.
pub const METERING: [Mutation; 17] = [
    Mutation {
        name: "metering-pool-hit-unmetered",
        package: Package::Core,
        breaks: "a page found in the pool is not counted on the thread's meter",
        file: "src/disk/buffer/hits.rs",
        original: "        crate::threads::meter::hit();\n",
        replacement: "",
        integration: &[PAGES],
        unit: &[],
    },
    Mutation {
        name: "metering-bytes-written-unmetered",
        package: Package::Core,
        breaks: "the bytes written to a file are not counted on the thread's meter",
        file: "src/files.rs",
        original: "        crate::threads::meter::wrote(data.len());\n",
        replacement: "",
        integration: &[PAGES],
        unit: &[],
    },
    Mutation {
        name: "metering-lock-wait-as-io",
        package: Package::Core,
        breaks: "a wait for a lock is counted as one for I/O",
        file: "src/txn/stop/activity.rs",
        original: "            WAITING_LOCK => 0,\n",
        replacement: "            WAITING_LOCK => 1,\n",
        integration: &[LOCK],
        unit: &[],
    },
    Mutation {
        name: "metering-worker-waits-summed",
        package: Package::Core,
        breaks: "a wait for a worker told again is added to the one before, not put in its place",
        file: "src/txn/stop/activity.rs",
        original: "        self.worker.store(nanos, Ordering::Relaxed);\n",
        replacement: "        self.worker.fetch_add(nanos, Ordering::Relaxed);\n",
        integration: &[WORKER],
        unit: &[],
    },
    Mutation {
        name: "metering-cpu-always-read",
        package: Package::Core,
        breaks: "every statement reads the CPU clock, not about one in each interval",
        file: "src/txn/stop/activity/sampling.rs",
        original: "        let read = left <= 1;\n",
        replacement: "        let read = true;\n",
        integration: &[CPU],
        unit: &["txn::stop::activity::sampling::tests::a_session_reads_about_one_statement_each_interval"],
    },
    Mutation {
        name: "metering-session-mean-unlearnt",
        package: Package::Core,
        breaks: "a new session reads its first statement whatever mean the database learnt",
        file: "src/txn/stop/activity/sampling.rs",
        original: "            self.countdown(learnt.min(MOST_MEAN));\n",
        replacement: "",
        integration: &[],
        unit: &[LEARNT],
    },
    Mutation {
        name: "metering-slow-session-unread",
        package: Package::Core,
        breaks: "a session slower than the mean it drew from is not drawn again from its own rate",
        file: "src/txn/stop/activity/sampling.rs",
        original: "        self.countdown(u64::try_from(own).unwrap_or(u64::MAX).clamp(1, MOST_MEAN));\n",
        replacement: "",
        integration: &[],
        unit: &[LEARNT],
    },
    Mutation {
        name: "metering-cpu-read-eagerly",
        package: Package::Core,
        breaks: "a run not sampled reads the CPU clock as each part of its work pauses",
        file: "src/db/slow.rs",
        original: "        self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|now| c.wrapping_add(now).wrapping_sub(cost)));\n",
        replacement: "        self.cpu = self.cpu.zip(meter::cpu_nanos()).map(|(c, now)| c.wrapping_add(now).wrapping_sub(cost));\n",
        integration: &[],
        unit: &["db::slow::tests::a_run_not_sampled_reads_no_clock"],
    },
    Mutation {
        name: "metering-cpu-read-cost-counted",
        package: Package::Core,
        breaks: "a span read counts half of what a read of the CPU clock costs beside its work",
        file: "src/db/slow.rs",
        original: "            self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|now| c.wrapping_add(now).wrapping_sub(cost)));\n",
        replacement: "            self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|now| c.wrapping_add(now).wrapping_sub(cost / 2)));\n",
        integration: &[],
        unit: &["db::slow::tests::a_span_leaves_out_what_its_reads_of_the_clock_cost"],
    },
    Mutation {
        name: "metering-rate-unaveraged",
        package: Package::Core,
        breaks: "the countdown's mean follows the rate since the last read alone, so an idle spell drops it",
        file: "src/txn/stop/activity/sampling.rs",
        original: "        let weight = took.min(window);\n",
        replacement: "        let weight = window;\n",
        integration: &[],
        unit: &["txn::stop::activity::sampling::tests::an_idle_spell_moves_the_countdown_little"],
    },
    Mutation {
        name: "metering-cpu-unscaled",
        package: Package::Core,
        breaks: "CPU_MICROS is the time of the calls read alone, not scaled to every call",
        file: "src/system/statements.rs",
        original: "i128::from(cpu).saturating_mul(i128::from(t.calls))",
        replacement: "i128::from(cpu).saturating_mul(i128::from(t.cpu_calls))",
        integration: &[ESTIMATE],
        unit: &["system::statements::tests::a_row_shows_what_its_calls_spent"],
    },
    Mutation {
        name: "metering-bucket-one-low",
        package: Package::Core,
        breaks: "a call is counted in the bucket below its own",
        file: "src/txn/stop/activity/tallies.rs",
        original: "    let bits = u64::BITS.saturating_sub(micros.leading_zeros());\n",
        replacement: "    let bits = u64::BITS.saturating_sub(micros.leading_zeros()).saturating_sub(1);\n",
        integration: &[],
        unit: &["txn::stop::activity::tallies::tests::a_call_falls_in_the_bucket_of_its_bounds"],
    },
    Mutation {
        name: "metering-plan-inputs-unhashed",
        package: Package::Core,
        breaks: "a plan's identifier is of its top operator alone, so two plans share it",
        file: "src/physical/fingerprint.rs",
        original: "        let inputs = pushed(node, &mut stack, ());\n",
        replacement: "        let inputs = pushed(node, &mut Vec::new(), ());\n",
        integration: &[PLAN],
        unit: &[],
    },
    Mutation {
        name: "metering-plan-table-undotted",
        package: Package::Core,
        breaks: "a plan's identifier hashes a table's name apart from how its text reads, so identifiers shown before change",
        file: "src/physical/fingerprint.rs",
        original: "(\".\", &table.ident)",
        replacement: "(\"\", &table.ident)",
        integration: &[],
        unit: &["physical::fingerprint::tests::the_streamed_form_hashes_as_the_form_built_whole"],
    },
    Mutation {
        name: "metering-tallies-reset-unstamped",
        package: Package::Core,
        breaks: "the statements' tallies reset keep the time they first began",
        file: "src/system/statements.rs",
        original: "        if (kept == 0) != (before == 0) {\n            self.begin();\n",
        replacement: "        if (kept == 0) != (before == 0) {\n",
        integration: &[SINCE],
        unit: &[],
    },
    Mutation {
        name: "metering-database-since-unclocked",
        package: Package::Core,
        breaks: "the database's counts keep the system's time they began, not its clock's",
        file: "src/db/clock.rs",
        original: "            st.ran.counts_since.set(now);\n",
        replacement: "",
        integration: &[SINCE],
        unit: &[],
    },
    Mutation {
        name: "metering-index-since-unstamped",
        package: Package::Core,
        breaks: "an index made later shows its counts begun in 1970",
        file: "src/db/state/uses.rs",
        original: "                self.index_uses.insert(name.clone(), Arc::new(Uses::begun(at)));\n",
        replacement: "                self.index_uses.insert(name.clone(), Arc::new(Uses::begun(0)));\n",
        integration: &[SINCE],
        unit: &[],
    },
];
