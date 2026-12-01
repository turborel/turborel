//! A DiskANN index's nearest reads spread, each part walking the graph
//! whole and keeping its share of the candidates by row (RULES.md D1579,
//! D1584), as every method's are compared (`indexes.rs`, `walked.rs`).

/// Verifies: [EXTENSION] RULES.md D1508, D1519, D1579, D1584. FETCH APPROX
/// of a EUCLIDEAN distance through a DiskANN index, which by default gives
/// its whole list to re-rank, alone, with a condition on another column
/// and within a radius, gives the same rows and distances read on one node
/// and spread over two members, on the primary and on a backup, the
/// members giving parts only while their graphs are stamped as the
/// primary's, and EXPLAIN shows its search cut by rows after the whole
/// walk. A copy may link its DiskANN graph on its own, so the members'
/// graphs may differ, and members whose fingerprints differ decline their
/// parts, the reads giving the same rows.
#[test]
fn a_diskann_index_spreads_its_nearest_reads_cut_by_rows_after_the_whole_walk() {
    super::walked::checked(
        "spread-diskann",
        "CREATE INDEX TV ON T (V) USING diskann WITH (DISKANN.METRIC = EUCLIDEAN, DISKANN.SEARCH_LIST = 40)",
        true,
    );
}
