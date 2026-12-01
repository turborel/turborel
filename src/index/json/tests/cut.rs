//! A json index's searches cut into parts (RULES.md D1574), against its
//! search alone and against a copy filled in another order, which another
//! member of a replica group may hold, cut where the first was.

use super::*;
use crate::index::cut_check::{alike, covering};

/// Documents of rows 0 to 2,999, varied by their row, every 101st one not
/// JSON, which every call finds.
fn many() -> Vec<(Key, RowId)> {
    (0..3_000_u64)
        .map(|n| {
            if n % 101 == 0 {
                return (doc("not json"), n);
            }
            let text = format!(r#"{{"id":{n},"kind":"k{}","tags":["t{}","t{}"]}}"#, n % 7, n % 3, n % 5);
            (doc(&text), n)
        })
        .collect()
}

/// Two indexes holding `many`'s documents, the second written in the
/// reverse order with documents written and taken back between, so its
/// tree's shape differs.
fn copies() -> (Arc<dyn Index>, Arc<dyn Index>) {
    let (first, second) = (index(), index());
    let documents = many();
    for (key, row) in &documents {
        first.insert(key.clone(), *row).unwrap();
    }
    for (at, (key, row)) in documents.iter().enumerate().rev() {
        second.insert(key.clone(), *row).unwrap();
        if at % 9 == 0 {
            second.insert(doc(r#"{"kind":"k3","gone":1}"#), 50_000).unwrap();
            second.remove(&doc(r#"{"kind":"k3","gone":1}"#), 50_000).unwrap();
        }
    }
    let (first, second): (Arc<dyn Index>, Arc<dyn Index>) = (first, second);
    (first, second)
}

/// Verifies: [EXTENSION] RULES.md D1574, D1508. Every entry, a call of one
/// term, a call of several and one finding none, each cut into up to 1, 4
/// and 16 parts, give their search's entries each once, the documents it
/// cannot read among them, and a copy filled in the reverse order cut
/// where the first was gives the same entries part by part. Both a read
/// of every entry and a call are cut into several parts.
#[test]
fn a_json_search_is_cut_into_the_same_parts_on_either_copy() {
    let (first, second) = copies();
    let probes = [Probe::All, contains(r#"{"kind":"k3"}"#), contains(r#"{"kind":"k3","tags":["t1"]}"#), contains(r#"{"absent":true}"#)];
    for probe in &probes {
        for most in [1, 4, 16] {
            alike(&first, &second, probe, most);
        }
    }
    assert!(alike(&first, &second, &probes[0], 16) > 4, "every entry in many parts");
    assert!(alike(&first, &second, &probes[1], 16) > 4, "a call in many parts");
}

/// Verifies: [EXTENSION] RULES.md D1574. An empty index is one empty part
/// of every entry and of a call; cuts not ascending are refused; a probe
/// it does not answer is not cut.
#[test]
fn a_json_index_cuts_its_boundaries() {
    let empty: Arc<dyn Index> = index();
    for probe in [Probe::All, contains(r#"{"kind":"k3"}"#)] {
        let (cuts, parts) = covering(&empty, &probe, 4);
        assert!(cuts.is_empty() && parts == vec![Vec::new()], "{cuts:?}");
        assert!(Arc::clone(&empty).ranges_at(&probe, &[vec![2_u8], vec![1_u8]]).is_none());
    }
    assert!(empty.cuts(&Probe::Columns(Vec::new()), 4).is_none());
}
