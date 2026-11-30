//! Unit tests of the operations each kind answers. An operation a kind
//! does not have is refused by name, never answered as another one. They
//! also cover what a call asks of an index's statistics (RULES.md
//! R-TEST-1, R-TEST-7).

use turborel::bytes::Put;
use turborel::catalog::PartitionBound;
use turborel::fulltext::rank::{Corpus, InDocument, TermStats};
use turborel::plugin::bridge::partition::put_bound;
use turborel::plugin::manifest::{LANGUAGE_CODE, ObjectKind};
use turborel::plugin::payload::statistics::{Asked, put_index};
use turborel::plugin::payload::{self as p, language, ranking, types};
use turborel::plugin::values::put_values;
use turborel::plugin::wire::{Call, Hello, Message, read_frame, write_message};
use turborel::value::Value;

use super::super::*;

/// An operation no kind has.
const UNKNOWN: u8 = 99;

/// An aggregate of the tests that keeps its state as it is.
struct Kept;

impl Aggregate for Kept {
    fn step(&mut self, _state: &mut Vec<u8>, _value: &Value) -> Answer<()> {
        Ok(())
    }
    fn merge(&mut self, _state: &mut Vec<u8>, _other: &[u8]) -> Answer<()> {
        Ok(())
    }
    fn finish(&mut self, _state: &[u8]) -> Answer<Value> {
        Ok(Value::Null)
    }
}

/// A table function of the tests with no rows.
struct NoRows;

impl TableFunction for NoRows {
    fn rows(&mut self, _cx: &mut Cx<'_>, _args: &[Value], _read: &[Vec<Vec<Value>>]) -> Answer<Vec<Vec<Value>>> {
        Ok(Vec::new())
    }
}

/// A partitioning strategy of the tests that holds every key.
struct Everything;

impl PartitionStrategy for Everything {
    fn check_key(&mut self, _types: &[String]) -> Answer<()> {
        Ok(())
    }
    fn bound(&mut self, _types: &[String], bound: PartitionBound) -> Answer<PartitionBound> {
        Ok(bound)
    }
    fn overlaps(&mut self, _a: &PartitionBound, _b: &PartitionBound) -> Answer<bool> {
        Ok(true)
    }
    fn contains(&mut self, _bound: &PartitionBound, _key: &[Value]) -> Answer<bool> {
        Ok(true)
    }
}

/// An exchange of the tests that accepts at once.
struct AcceptAll;

impl Exchange for AcceptAll {
    fn step(&mut self, _bytes: &[u8]) -> Answer<Step> {
        Ok(Step::Accept)
    }
}

/// An authenticator of the tests whose exchanges accept at once.
struct Open;

impl Authenticator for Open {
    fn begin(&mut self, _who: &Who) -> Answer<Box<dyn Exchange>> {
        Ok(Box::new(AcceptAll))
    }
}

/// A ranking of the tests that weighs every term 1.
struct Flat;

impl Ranking for Flat {
    fn weight(&mut self, _corpus: &Corpus, _term: &TermStats, _in_doc: &InDocument) -> f64 {
        1.0
    }
    fn bound(&mut self, _corpus: &Corpus, _term: &TermStats) -> f64 {
        1.0
    }
}

/// A language of the tests with the defaults.
struct Plain;

impl Language for Plain {}

/// A type of the tests whose values are their bytes.
struct Bytes;

impl Type for Bytes {
    fn input(&mut self, text: &str) -> Answer<Made> {
        Ok(Made { key: text.as_bytes().to_vec(), binary: text.as_bytes().to_vec(), text: text.to_owned() })
    }
    fn receive(&mut self, bytes: &[u8]) -> Answer<Made> {
        Ok(Made { key: bytes.to_vec(), binary: bytes.to_vec(), text: String::new() })
    }
}

/// The plug-in of these tests, one object of each kind named "O".
fn plugin() -> Plugin {
    Plugin::new("1.0.0")
        .aggregate("O", Kept)
        .table_function("O", NoRows)
        .partition_strategy("O", Everything)
        .authenticator("O", Open)
        .ranking("O", Flat)
        .language("O", Plain)
        .data_type("O", Bytes)
}

/// That `answer` is the refusal of an operation the kind has not.
fn refused(answer: Answer<Vec<u8>>) {
    let e = answer.expect_err("an unknown operation is refused");
    assert!(e.message.contains("has no operation 99"), "{}", e.message);
}

/// Verifies: [EXTENSION] RULES.md D167. Each kind refuses an operation it
/// does not have with "has no operation", given a payload that another of
/// its operations would take. This is a regression test. An aggregate
/// once read such a call as FINISH, a table function as ROWS, a
/// partitioning strategy as ADMITS, an authenticator as STEP, a ranking as
/// WEIGHTS, a language as SEGMENT and a type as INPUT.
#[test]
fn an_operation_a_kind_has_not_is_refused() {
    let mut h = Harness::new(plugin());
    let mut state = Vec::new();
    state.put_bytes(b"s");
    refused(h.call(ObjectKind::Aggregate.code(), UNKNOWN, "O", state));
    let mut no_rows = Vec::new();
    put_values(&mut no_rows, &[]).unwrap();
    no_rows.put_u32(0);
    refused(h.call(ObjectKind::Table.code(), UNKNOWN, "O", no_rows));
    let mut admits = Vec::new();
    put_bound(&mut admits, &PartitionBound::Default).unwrap();
    admits.put_u32(0);
    refused(h.call(ObjectKind::Partition.code(), UNKNOWN, "O", admits));
    let mut who = Vec::new();
    who.put_str("ANN");
    who.put_str("");
    who.extend_from_slice(&[1, 1]);
    let mut step = h.call(ObjectKind::Authenticator.code(), p::AUTH_BEGIN, "O", who).unwrap();
    step.put_bytes(b"");
    refused(h.call(ObjectKind::Authenticator.code(), UNKNOWN, "O", step));
    let mut weights = Vec::new();
    ranking::put_weights(&mut weights, &Corpus { documents: 1, average_length: 1.0, k1: 1.2, b: 0.75 }, &[]);
    refused(h.call(ObjectKind::Ranking.code(), UNKNOWN, "O", weights));
    let mut texts = Vec::new();
    language::put_texts(&mut texts, &["a b"]);
    refused(h.call(LANGUAGE_CODE, UNKNOWN, "O", texts));
    let mut inputs = Vec::new();
    types::put_texts(&mut inputs, &["x"]);
    refused(h.call(ObjectKind::Type.code(), UNKNOWN, "O", inputs));
}

/// A scalar of the tests that gives the entries the database keeps of the
/// index "S.I".
struct Entries;

impl Scalar for Entries {
    fn call(&mut self, cx: &mut Cx<'_>, _args: &[Value]) -> Answer<Value> {
        Ok(cx.index_statistics("S.I")?.map_or(Value::Null, |i| Value::Approx(i.entries)))
    }
}

/// The database's side of `a_call_reads_an_index_statistics`. It writes
/// HELLO and the call, answers STATISTICS with STATISTICS_DONE only once
/// the plug-in asked it, as the database does, then shuts the plug-in
/// down after the call's answer. It gives every message the plug-in wrote.
fn database(mut to: std::io::PipeWriter, mut from: std::io::PipeReader) -> Vec<Message> {
    let hello =
        Hello { protocol: 1, extension: "T".into(), capabilities: vec![], max_message_bytes: 0, max_call_bytes: 0, memory_bytes: 0 };
    let mut row = Vec::new();
    turborel::plugin::wire::put_rows(&mut row, &[vec![]]).unwrap();
    let call = Message::Call(Call { call: 1, kind: ObjectKind::Scalar.code(), op: p::SCALAR_CALL, object: "E".into(), payload: row });
    write_message(&mut to, &Message::Hello(hello)).unwrap();
    write_message(&mut to, &call).unwrap();
    let mut all = Vec::new();
    while let Some(body) = read_frame(&mut from, u64::from(u32::MAX)).unwrap() {
        let m = Message::decode(&body).unwrap();
        let answer = if let Message::Statistics { call: asked, .. } = &m {
            let mut kept = Vec::new();
            put_index(&mut kept, Some(&IndexAnswer { entries: 40.0, distinct: 10.0, pages: 2.0, refresh: 0 }));
            Some(Message::StatisticsDone { call: *asked, payload: kept })
        } else if matches!(m, Message::Result { .. } | Message::Error { .. }) {
            Some(Message::Shutdown)
        } else {
            None
        };
        all.push(m);
        if let Some(answer) = answer {
            write_message(&mut to, &answer).unwrap();
        }
    }
    all
}

/// Verifies: [EXTENSION] RULES.md D279. `Cx::index_statistics` asks
/// STATISTICS of the index by name, and reads the STATISTICS_DONE that
/// answers it. The database side answers only what was asked. The test once
/// wrote STATISTICS_DONE ahead, which no database does. The call's check
/// for a CANCEL could then take it off the pipe before the plug-in asked,
/// and the plug-in, waiting on a pipe at its end, answered "the database
/// closed the pipe".
#[test]
fn a_call_reads_an_index_statistics() {
    let (input, to_plugin) = std::io::pipe().unwrap();
    let (from_plugin, output) = std::io::pipe().unwrap();
    let db = std::thread::spawn(move || database(to_plugin, from_plugin));
    serve_on(Plugin::new("1.0.0").scalar("E", Entries), input, output).unwrap();
    let all = db.join().unwrap();
    let Message::Statistics { call: 1, asked: Asked::Index(name) } = &all[1] else { panic!("{all:?}") };
    assert_eq!(name, "S.I");
    let Message::Result { payload, .. } = &all[2] else { panic!("{all:?}") };
    let given = turborel::plugin::values::values(&mut p::reader(payload)).unwrap();
    let [Value::Approx(entries)] = given.as_slice() else { panic!("{given:?}") };
    assert!((*entries - 40.0).abs() < f64::EPSILON, "{entries}");
}
