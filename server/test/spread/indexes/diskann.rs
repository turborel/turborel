//! A DiskANN index's nearest reads spread, each part walking the graph
//! whole and keeping its share of the candidates by row (RULES.md D1579,
//! D1584), as every method's are compared (`indexes.rs`, `walked.rs`).

/// The index of the cases.
const DISKANN: &str = "CREATE INDEX TV ON T (V) USING diskann WITH (DISKANN.METRIC = EUCLIDEAN, DISKANN.SEARCH_LIST = 40)";

/// Verifies: [EXTENSION] RULES.md D1508, D1519, D1579, D1584. FETCH APPROX
/// of a EUCLIDEAN distance through a DiskANN index, which by default gives
/// its whole list to re-rank, alone, with a condition on another column
/// and within a radius, gives the same rows and distances read on one node
/// and spread over two members, on the primary and on a backup, the
/// members' graphs stamped alike, and EXPLAIN shows its search cut by rows
/// after the whole walk. Members whose fingerprints differ decline their
/// parts, and the reads give the same rows.
#[test]
fn a_diskann_index_spreads_its_nearest_reads_cut_by_rows_after_the_whole_walk() {
    super::walked::checked("spread-diskann", DISKANN, 8);
}

/// Verifies: [EXTENSION] RULES.md D1584, D1608. The same of vectors of 128
/// dimensions, 512 bytes each, which a row keeps out of line, each part
/// re-ranking its share by the vectors it reads so, and the members giving
/// the vectors back to a read that selects them.
#[test]
fn a_diskann_index_spreads_its_nearest_reads_of_long_vectors() {
    super::walked::checked("spread-diskann-long", DISKANN, 128);
}
