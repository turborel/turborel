//! Every built-in index method, as a database registers it in its data
//! file (`Database::attach_pager`), with what an index of it is made on
//! and the parts of the contract its capabilities say it serves.

use std::sync::Arc;

use turborel::disk::buffer::{BufferPool, Clock, FileId};
use turborel::disk::encoding::Pipeline;
use turborel::disk::io::OsFileSystem;
use turborel::disk::pager::Pager;
use turborel::fulltext::matches::TextMatches;
use turborel::functions::{JsonContains, ScalarFunction, ScalarRef};
use turborel::index::xml::{METHODS, Method};
use turborel::index::{
    AdjacencyMethod, Approximation, BTreeMethod, DiskAnnMethod, FilterHint, FullTextMethod, HashMethod, HnswMethod, HybridMethod,
    IndexMethod, IvfMethod, JsonMethod, Key, LabelsMethod, NearestQuery, Predicate, RTreeMethod, ReachabilityMethod, SparseMethod,
    XmlMethod,
};
use turborel::value::lob::Lob;
use turborel::value::xml::{Typing, XmlType, XmlValue};
use turborel::value::{DataType, Spelled, Value};
use turborel::vector::functions::VECTOR_DISTANCE;
use turborel::vector::metric::{DOT, EUCLIDEAN};
use turborel::vector::{Element, Layout, Shape, Vector, typed};
use turborel::xml::{Sequence, Syntax, Whitespace, encode, parse};

use crate::common::{Scratch, crc32c, number};

/// The pages of the pool the methods share.
const POOL_PAGES: usize = 512;
/// The bytes of a page of their file.
const PAGE_BYTES: usize = 4096;
/// The dimensions of the dense vectors indexed.
const DENSE_DIMS: usize = 3;
/// The dimensions of the sparse vectors indexed.
const SPARSE_DIMS: u32 = 8;

/// What a method answers of comparisons, for those that answer them: the
/// type of a column of numbers, a key of a number, and a value of one.
pub struct Compared {
    pub column: DataType,
    pub key: fn(i128) -> Key,
    pub value: fn(i128) -> Value,
    /// Whether its indexes hold keys with a null, for UNIQUE NULLS NOT
    /// DISTINCT.
    pub nulls: bool,
}

/// A built-in method and what the contract makes and asks of it.
pub struct Case {
    pub method: Box<dyn IndexMethod>,
    pub types: Vec<DataType>,
    pub keys: [Key; 3],
    pub compared: Option<Compared>,
    pub calls: Vec<(Predicate, Value)>,
    pub nearest: Option<NearestQuery>,
}

impl Case {
    /// A method answering none of the comparisons, calls or searches a
    /// capability names.
    fn plain(method: Box<dyn IndexMethod>, types: Vec<DataType>, keys: [Key; 3]) -> Case {
        Case { method, types, keys, compared: None, calls: Vec::new(), nearest: None }
    }
}

/// A pool and the file the methods share, made in `scratch`.
pub fn data_file(scratch: &Scratch) -> (Arc<BufferPool>, FileId) {
    let pager = Pager::create(&OsFileSystem, &scratch.path("index"), crc32c(), Pipeline::none(), PAGE_BYTES).unwrap();
    let pool = Arc::new(BufferPool::new(POOL_PAGES, Box::new(Clock::new(POOL_PAGES))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    (pool, file)
}

/// The type of an exact numeric column.
fn exact() -> DataType {
    DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric }
}

/// A key of numbers `values`.
fn numbers<const N: usize>(values: [i128; N]) -> Key {
    Key(values.map(number).to_vec())
}

/// A key of one character string.
fn text(s: &str) -> Key {
    Key(vec![Value::Char(s.into())])
}

/// A dense vector of `values` as a value.
fn dense(values: [f64; DENSE_DIMS]) -> Value {
    Vector::dense(Element::Float32, values.to_vec()).unwrap().value().unwrap()
}

/// The type of a column of vectors of `dims` in `layout`.
fn vectors(dims: u32, layout: Layout) -> DataType {
    typed(Shape { dims: Some(dims), element: Some(Element::Float32), layout: Some(layout) }).unwrap()
}

/// A sparse vector of `pairs` as a value.
fn sparse(pairs: &[(u32, f64)]) -> Value {
    Vector::sparse(Element::Float32, SPARSE_DIMS, pairs.to_vec()).unwrap().value().unwrap()
}

/// A key of the XML document `text`, as a row stores it.
fn document(text: &str) -> Key {
    let tree = Sequence::document(parse(text, Syntax::Content, Whitespace::Preserve).unwrap());
    Key(vec![Value::Xml(XmlValue::stored(Lob::of_octets(&encode(&tree))))])
}

/// A call of TEXT_MATCHES of the key's column `column` and `words`.
fn words(column: usize, words: &str) -> (Predicate, Value) {
    (Predicate { function: ScalarRef(Arc::new(TextMatches)), column, argument: Some(0) }, Value::Char(words.into()))
}

/// An approximate search by `metric` of the key's column `column`, nearest
/// `value`.
fn nearest(column: usize, metric: &str, value: Value) -> NearestQuery {
    let distance = turborel::vector::functions().into_iter().find(|f| f.name() == VECTOR_DISTANCE).unwrap();
    let approximate = Approximation {
        first: 3,
        search_list: None,
        beam_width: None,
        probes: None,
        accuracy: None,
        widen: 1,
        radius: None,
        filter: FilterHint::None,
    };
    NearestQuery {
        function: ScalarRef(distance),
        column,
        argument: 0,
        value,
        descending: false,
        statistics: None,
        metric: Some(metric.to_owned()),
        approximate: Some(approximate),
    }
}

/// The methods of comparisons: btree, hash, rtree and adjacency.
fn compared(pool: &Arc<BufferPool>, file: FileId) -> Vec<Case> {
    let numeric = || Compared { column: exact(), key: |n| numbers([n]), value: number, nulls: true };
    let btree = Case {
        compared: Some(numeric()),
        ..Case::plain(Box::new(BTreeMethod::new(Arc::clone(pool), file)), vec![exact()], [1, 2, 3].map(|n| numbers([n])))
    };
    let hash = Case {
        compared: Some(numeric()),
        ..Case::plain(Box::new(HashMethod::new(Arc::clone(pool), file)), vec![exact()], [1, 2, 3].map(|n| numbers([n])))
    };
    let approximate = DataType::Approximate { precision: 53, spelled: Spelled::DoublePrecision };
    let coordinate = |n: i128| Value::Approx(f64::from(i32::try_from(n).unwrap()));
    let points = Compared {
        column: approximate.clone(),
        key: |n| Key(vec![Value::Approx(f64::from(i32::try_from(n).unwrap())), Value::Approx(0.0_f64)]),
        value: |n| Value::Approx(f64::from(i32::try_from(n).unwrap())),
        nulls: false,
    };
    let rtree = Case {
        compared: Some(points),
        ..Case::plain(
            Box::new(RTreeMethod::new(Arc::clone(pool), file)),
            vec![approximate.clone(), approximate],
            [1, 2, 3].map(|n| Key(vec![coordinate(n), coordinate(0)])),
        )
    };
    let edges = Compared { column: exact(), key: |n| numbers([n, n]), value: number, nulls: false };
    let adjacency = Case {
        compared: Some(edges),
        ..Case::plain(Box::new(AdjacencyMethod::new(Arc::clone(pool), file)), vec![exact(), exact()], [1, 2, 3].map(|n| numbers([n, n])))
    };
    vec![btree, hash, rtree, adjacency]
}

/// The methods of words and documents: fulltext and json.
fn documents(pool: &Arc<BufferPool>, file: FileId) -> Vec<Case> {
    let docs = ["the quick fox", "a lazy dog", "quick brown dogs"].map(text);
    let fulltext = Case {
        calls: vec![words(0, "quick"), words(0, "dogs")],
        ..Case::plain(Box::new(FullTextMethod::new(Arc::clone(pool), file)), vec![DataType::varying(100)], docs)
    };
    let contains = |candidate: &str| {
        (Predicate { function: ScalarRef(Arc::new(JsonContains)), column: 0, argument: Some(0) }, Value::Char(candidate.into()))
    };
    let json_docs = [r#"{"a":1}"#, r#"{"a":2,"b":[1,2]}"#, r#"{"c":"x"}"#].map(text);
    let json = Case {
        calls: vec![contains(r#"{"a":1}"#), contains(r#"{"b":[2]}"#)],
        ..Case::plain(Box::new(JsonMethod::new(Arc::clone(pool), file)), vec![DataType::varying(100)], json_docs)
    };
    vec![fulltext, json]
}

/// The methods of graphs beside adjacency: labels and reachability.
fn graphs(pool: &Arc<BufferPool>, file: FileId) -> Vec<Case> {
    vec![
        Case::plain(Box::new(LabelsMethod::new(Arc::clone(pool), file)), vec![exact()], [1, 2, 3].map(|n| numbers([n]))),
        Case::plain(
            Box::new(ReachabilityMethod::new(Arc::clone(pool), file)),
            vec![exact(), exact()],
            [numbers([1, 2]), numbers([2, 3]), numbers([3, 1])],
        ),
    ]
}

/// The methods of vectors: diskann, hnsw, ivf, inverted and hybrid.
fn vector_methods(pool: &Arc<BufferPool>, file: FileId) -> Vec<Case> {
    let column = vectors(u32::try_from(DENSE_DIMS).unwrap(), Layout::Dense);
    let keys = || [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|v| Key(vec![dense(v)]));
    let query = || Some(nearest(0, EUCLIDEAN, dense([1.0, 0.1, 0.0])));
    let dense_methods: [Box<dyn IndexMethod>; 3] = [
        Box::new(DiskAnnMethod::new(Arc::clone(pool), file)),
        Box::new(HnswMethod::new(Arc::clone(pool), file)),
        Box::new(IvfMethod::new(Arc::clone(pool), file)),
    ];
    let mut out: Vec<Case> =
        dense_methods.into_iter().map(|m| Case { nearest: query(), ..Case::plain(m, vec![column.clone()], keys()) }).collect();
    let sparse_keys = [sparse(&[(0, 1.0)]), sparse(&[(1, 1.0), (3, 2.0)]), sparse(&[(5, 0.5)])].map(|v| Key(vec![v]));
    let sparse_query = Some(nearest(0, DOT, sparse(&[(1, 1.0)])));
    out.push(Case {
        nearest: sparse_query,
        ..Case::plain(Box::new(SparseMethod::new(Arc::clone(pool), file)), vec![vectors(SPARSE_DIMS, Layout::Sparse)], sparse_keys)
    });
    let hybrid_keys = [("the quick fox", [1.0, 0.0, 0.0]), ("a lazy dog", [0.0, 1.0, 0.0]), ("quick brown dogs", [0.0, 0.0, 1.0])]
        .map(|(t, v)| Key(vec![Value::Char(t.into()), dense(v)]));
    let hybrid = Case {
        calls: vec![words(0, "quick")],
        nearest: Some(nearest(1, EUCLIDEAN, dense([1.0, 0.1, 0.0]))),
        ..Case::plain(Box::new(HybridMethod::new(pool, file)), vec![DataType::varying(100), column], hybrid_keys)
    };
    out.push(hybrid);
    out
}

/// The XML methods: xml_path, xml_value, xml_property and xml_primary.
fn xml_methods(pool: &Arc<BufferPool>, file: FileId) -> Vec<Case> {
    let column = DataType::Xml(XmlType::Document(Typing::Any));
    let each = |m: Method| {
        let keys = ["<a>1</a>", "<a><b>2</b></a>", "<c x='1'/>"].map(document);
        Case::plain(Box::new(XmlMethod::new(m, Arc::clone(pool), file)), vec![column.clone()], keys)
    };
    METHODS.into_iter().map(each).collect()
}

/// Every built-in method in the data file `file` of `pool`, as
/// `Database::attach_pager` registers them.
pub fn cases(pool: &Arc<BufferPool>, file: FileId) -> Vec<Case> {
    let mut all = compared(pool, file);
    all.extend(documents(pool, file));
    all.extend(graphs(pool, file));
    all.extend(vector_methods(pool, file));
    all.extend(xml_methods(pool, file));
    all
}
