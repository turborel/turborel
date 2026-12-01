//! The mutations of the operator's counters (RULES.md D1487, D1488,
//! D1489): the rows and the ends of the sessions' calls, the log's and the
//! archive's bytes, the bytes on disk, the bytes of the connections, and
//! the replicas' lag.

use super::{Mutation, Package};

/// The core's test of the sessions' counts.
const ROWS: &str = "database_counts::a_database_counts_the_rows_of_its_sessions";
/// The core's test of the counts of the files and the archive.
const FILES: &str = "database_counts::a_database_counts_its_files_and_its_archive";
/// The core's test that the bytes on disk shown are the storage limit's.
const ON_DISK: &str = "storage_limit::the_counted_bytes_on_disk_are_what_the_storage_limit_sees";
/// The server's test of the bytes of its connections.
const BYTES: &str = "shown::a_server_counts_the_bytes_of_its_connections";

/// The mutations of the counters, in the order they run.
pub const COUNTERS: [Mutation; 10] = [
    Mutation {
        name: "counters-bytes-on-disk-unknown",
        package: Package::Core,
        breaks: "the bytes on disk are shown as 0, not the storage limit's count",
        file: "src/files/meter.rs",
        original: "        self.meter.rooted().then(|| self.meter.total())\n",
        replacement: "        self.meter.rooted().then(|| 0)\n",
        integration: &[ON_DISK],
        unit: &[],
    },
    Mutation {
        name: "counters-rows-written-uncounted",
        package: Package::Core,
        breaks: "a data change's rows are not counted as written",
        file: "src/db/area.rs",
        original: "        self.stop.activity().wrote(rows);\n",
        replacement: "",
        integration: &[ROWS],
        unit: &[],
    },
    Mutation {
        name: "counters-ended-session-lost",
        package: Package::Core,
        breaks: "the counts of a session ended are dropped, not folded into the sum",
        file: "src/db/database/counts.rs",
        original: "                *ended = ended.plus(c.now());\n",
        replacement: "",
        integration: &[ROWS],
        unit: &[],
    },
    Mutation {
        name: "counters-call-end-unnoted",
        package: Package::Core,
        breaks: "a call's end is not noted, so no last end is shown",
        file: "src/db/running.rs",
        original: "        self.session.stop.activity().ended_at(utc);\n",
        replacement: "",
        integration: &[ROWS],
        unit: &[],
    },
    Mutation {
        name: "counters-log-bytes-unadded",
        package: Package::Core,
        breaks: "the log's bytes read are never added to its count",
        file: "src/db/database/counts.rs",
        original: "            seen.1 = seen.1.saturating_add(more);\n",
        replacement: "",
        integration: &[FILES],
        unit: &[],
    },
    Mutation {
        name: "counters-archive-pending-none",
        package: Package::Core,
        breaks: "the bytes not yet archived are always shown as none",
        file: "src/db/backup/archive.rs",
        original: "Some(next.map_or(0, |from| log.bytes_between(from, end)))",
        replacement: "Some(0)",
        integration: &[FILES],
        unit: &[],
    },
    Mutation {
        name: "counters-sent-uncounted",
        package: Package::Server,
        breaks: "the bytes a connection sends are not counted",
        file: "server/src/native/wire.rs",
        original: "        self.traffic.sent(self.out.len().saturating_sub(queued));\n",
        replacement: "",
        integration: &[BYTES],
        unit: &[],
    },
    Mutation {
        name: "counters-closed-bytes-lost",
        package: Package::Server,
        breaks: "a closed connection's bytes go from SERVER's sums",
        file: "server/src/shown.rs",
        original: "            self.closed_traffic.add(&entry.traffic);\n",
        replacement: "",
        integration: &[BYTES],
        unit: &[],
    },
    Mutation {
        name: "counters-lag-mark-moved-each-tick",
        package: Package::Replication,
        breaks: "a member's lag is measured from a mark moved at every tick, not one it has to reach",
        file: "replication/src/driver/lags.rs",
        original: "            } else if reached {",
        replacement: "            } else if true {",
        integration: &[],
        unit: &["driver::lags::tests::a_members_lag_is_measured_from_a_mark_it_has_to_reach"],
    },
    Mutation {
        name: "counters-backup-shows-lag",
        package: Package::Server,
        breaks: "a backup of VR tells a lag it does not know",
        file: "replication/src/vr/normal.rs",
        original: "        if self.status != Status::Normal || !self.is_primary() {\n            return None;",
        replacement: "        if self.status != Status::Normal {\n            return None;",
        integration: &["replication::nodes_replicate_over_tcp_with_mutual_tls"],
        unit: &[],
    },
];
