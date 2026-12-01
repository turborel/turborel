//! The rows a database of the open-time benchmark is made of, a batch of
//! each table at a time, as text by column, as a bulk copy gives them. Each
//! batch is drawn from a seed of its first row, so a batch is the same
//! whichever run of `make` adds it.

use std::fmt::Write as _;

use turborel::storage::lanes::{Lane, Lanes};

#[path = "../../../bench/oltp/random.rs"]
#[allow(dead_code, reason = "the harness draws numbers and strings alone")]
mod random;
use random::Random;

/// Words the documents and notes are made of, so a full-text index holds
/// words that recur as a language's do.
const WORDS: [&str; 48] = [
    "order", "depot", "van", "parcel", "route", "driver", "late", "early", "north", "south", "east", "west", "city", "harbour", "bridge",
    "station", "market", "river", "road", "street", "tower", "garden", "school", "office", "store", "farm", "mill", "field", "forest",
    "lake", "hill", "valley", "coast", "island", "port", "yard", "dock", "gate", "hall", "square", "park", "lane", "court", "plaza",
    "corner", "avenue", "terrace", "row",
];
/// The dimensions of the vectors the DiskANN index holds.
pub const ITEM_DIMS: usize = 64;
/// The dimensions of the vectors the HNSW and IVF indexes hold.
pub const TAG_DIMS: usize = 16;

/// The lanes of `columns` empty columns, room made for `rows` rows.
fn lanes(columns: usize, rows: usize) -> Lanes {
    let empty = || Lane { nulls: vec![0; rows.div_ceil(8)], ends: Vec::with_capacity(rows), bytes: Vec::new() };
    Lanes { rows, columns: (0..columns).map(|_| empty()).collect() }
}

/// Ends the cell just written to `lane`.
fn end(lane: &mut Lane) {
    lane.ends.push(lane.bytes.len() as u32);
}

/// Writes `words` words of `WORDS` drawn from `draws` into `out`.
fn words(out: &mut Vec<u8>, draws: &mut Random, words: usize) {
    for n in 0..words {
        if n > 0 {
            out.push(b' ');
        }
        out.extend_from_slice(WORDS[(draws.next() % WORDS.len() as u64) as usize].as_bytes());
    }
}

/// Writes a vector of `dims` dimensions drawn from `draws` into `out`.
fn vector(out: &mut Vec<u8>, draws: &mut Random, dims: usize) {
    let mut text = String::from("[");
    for d in 0..dims {
        let x = (draws.next() % 20_001) as f64 / 10_000.0 - 1.0;
        write!(text, "{}{x:.4}", if d == 0 { "" } else { "," }).unwrap();
    }
    text.push(']');
    out.extend_from_slice(text.as_bytes());
}

/// A date of `days` after 2020-01-01, in a month of 28 days so each is one.
fn date(days: u64) -> String {
    let (year, rest) = (2020 + days / 336, days % 336);
    format!("{year:04}-{:02}-{:02}", rest / 28 + 1, rest % 28 + 1)
}

/// The orders `first..first + count`: an id, a customer, the day it was
/// placed, a status, a total and a note.
pub fn orders(first: u64, count: usize) -> Lanes {
    let mut l = lanes(6, count);
    let mut draws = Random::new(first);
    for id in first..first + count as u64 {
        let c = &mut l.columns;
        c[0].bytes.extend_from_slice(id.to_string().as_bytes());
        c[1].bytes.extend_from_slice((draws.next() % 1_000_000).to_string().as_bytes());
        c[2].bytes.extend_from_slice(date(id / 50_000 % 3000).as_bytes());
        c[3].bytes.push(b"OPFX"[(draws.next() % 4) as usize]);
        c[4].bytes.extend_from_slice(format!("{}.{:02}", draws.next() % 100_000, draws.next() % 100).as_bytes());
        let n = 4 + (draws.next() % 8) as usize;
        words(&mut c[5].bytes, &mut draws, n);
        c[5].bytes.extend_from_slice(format!(" {id}").as_bytes());
        c.iter_mut().for_each(end);
    }
    l
}

/// The events `first..first + count`: an id, when it was, a user, a kind,
/// a value and a page.
pub fn events(first: u64, count: usize) -> Lanes {
    let mut l = lanes(6, count);
    let mut draws = Random::new(first ^ 1);
    for id in first..first + count as u64 {
        let c = &mut l.columns;
        let at = id / 4;
        c[0].bytes.extend_from_slice(id.to_string().as_bytes());
        let stamp = format!("{} {:02}:{:02}:{:02}", date(at / 86_400 % 3000), at / 3600 % 24, at / 60 % 60, at % 60);
        c[1].bytes.extend_from_slice(stamp.as_bytes());
        c[2].bytes.extend_from_slice((draws.next() % 5_000_000).to_string().as_bytes());
        c[3].bytes.extend_from_slice((draws.next() % 40).to_string().as_bytes());
        c[4].bytes.extend_from_slice(format!("{:.3}", (draws.next() % 1_000_000) as f64 / 7.0).as_bytes());
        let page = format!("https://example.com/{}/{}", WORDS[(draws.next() % 48) as usize], draws.next() % 100_000);
        c[5].bytes.extend_from_slice(page.as_bytes());
        c.iter_mut().for_each(end);
    }
    l
}

/// The documents `first..first + count`: an id, a title and a body of
/// some hundred words.
pub fn docs(first: u64, count: usize) -> Lanes {
    let mut l = lanes(3, count);
    let mut draws = Random::new(first ^ 2);
    for id in first..first + count as u64 {
        let c = &mut l.columns;
        c[0].bytes.extend_from_slice(id.to_string().as_bytes());
        words(&mut c[1].bytes, &mut draws, 5);
        let n = 80 + (draws.next() % 120) as usize;
        words(&mut c[2].bytes, &mut draws, n);
        c.iter_mut().for_each(end);
    }
    l
}

/// The items `first..first + count`: an id, a name and a vector of
/// `ITEM_DIMS`.
pub fn items(first: u64, count: usize) -> Lanes {
    let mut l = lanes(3, count);
    let mut draws = Random::new(first ^ 3);
    for id in first..first + count as u64 {
        let c = &mut l.columns;
        c[0].bytes.extend_from_slice(id.to_string().as_bytes());
        words(&mut c[1].bytes, &mut draws, 3);
        vector(&mut c[2].bytes, &mut draws, ITEM_DIMS);
        c.iter_mut().for_each(end);
    }
    l
}

/// The tags `first..first + count`: an id and a vector of `TAG_DIMS`.
pub fn tags(first: u64, count: usize) -> Lanes {
    let mut l = lanes(2, count);
    let mut draws = Random::new(first ^ 4);
    for id in first..first + count as u64 {
        let c = &mut l.columns;
        c[0].bytes.extend_from_slice(id.to_string().as_bytes());
        vector(&mut c[1].bytes, &mut draws, TAG_DIMS);
        c.iter_mut().for_each(end);
    }
    l
}
