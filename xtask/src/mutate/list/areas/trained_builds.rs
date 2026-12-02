//! The mutations of a vector index trained as it is built (RULES.md
//! R-TEST-9, D1569): a quantizer's training in pieces on a fill's workers,
//! an HNSW graph that keeps codes linked in pieces once trained, and a
//! DiskANN load's codes made in pieces, each by its own node's vector.

use super::super::{Mutation, Package};

/// Mechanisms of a vector index trained in a build whose removal must fail
/// its tests.
pub const TRAINED_BUILDS: [Mutation; 3] = [
    Mutation {
        name: "parallel-builds-hnsw-quantized-spread",
        package: Package::Core,
        breaks: "an HNSW whole load that trains a quantizer is no spread load, so it trains and links on the one thread filling it (D1569)",
        file: "src/index/hnsw.rs",
        original: "kind == LoadKind::Whole && self.hnsw.has_quantizer()",
        replacement: "false",
        integration: &[],
        unit: &["index::vector::tests::a_quantized_hnsw_whole_load_runs_on_a_fills_workers"],
    },
    Mutation {
        name: "parallel-builds-pq-spread",
        package: Package::Core,
        breaks: "PQ trained for a spread load measures its k-means on the calling thread alone (D1569)",
        file: "src/vector/pq.rs",
        original: "trained(sample, dims, (code_bytes, seed), spread)",
        replacement: "trained(sample, dims, (code_bytes, seed), &Alone)",
        integration: &[],
        unit: &["vector::tests::quantizers::quantizers_train_alike_at_any_degree"],
    },
    Mutation {
        name: "parallel-builds-diskann-code-order",
        package: Package::Core,
        breaks: "the pieces of a DiskANN load's encoding are joined last first, so a node keeps another's code (D1569)",
        file: "src/engine/diskann/codes.rs",
        original: "Ok(made.concat())",
        replacement: "Ok(made.into_iter().rev().flatten().collect())",
        integration: &[],
        unit: &["engine::diskann::tests::a_load_codes_each_node_by_its_own_vector_at_any_degree"],
    },
];
