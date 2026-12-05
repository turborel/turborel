//! \[EXTENSION\] The settings of graph pattern matching [GS §20]. They are
//! the limits of a GRAPH_TABLE's path search and what reaching one does.
//! They say whether its paths are found in an order repeated run to run,
//! and how much work a search needs before it uses workers. A
//! GRAPH_TABLE's OPTIONS overrides each limit for itself
//! (`exec/graph_table/limits.rs`).

use super::builtin::{self, text, whole};
use super::{Definition, Effect, Key, Kind, OFF, SWITCHES, SeenBy};

/// GRAPH.MAX_PATH_LENGTH.
pub const GRAPH_MAX_PATH_LENGTH: Key = Key(54);
/// GRAPH.MAX_PATHS_PER_PARTITION.
pub const GRAPH_MAX_PATHS_PER_PARTITION: Key = Key(55);
/// GRAPH.MAX_SEARCH_STATES.
pub const GRAPH_MAX_SEARCH_STATES: Key = Key(56);
/// GRAPH.ON_LIMIT.
pub const GRAPH_ON_LIMIT: Key = Key(57);
/// GRAPH.DETERMINISTIC_PATHS.
pub const GRAPH_DETERMINISTIC_PATHS: Key = Key(58);
/// GRAPH.PARALLEL_MIN_STATES.
pub const GRAPH_PARALLEL_MIN_STATES: Key = Key(61);

/// \[DESIGN\] The default of GRAPH.PARALLEL_MIN_STATES. Below it, starting
/// and joining workers costs more than the states they would share.
pub const DEFAULT_PARALLEL_MIN_STATES: i128 = 16_384;

/// \[DESIGN\] The default of GRAPH.MAX_SEARCH_STATES. It is enough for any
/// search of a graph held in memory, and a bound on one that never ends.
pub const DEFAULT_MAX_SEARCH_STATES: i128 = 10_000_000;

/// The words of GRAPH.ON_LIMIT.
pub const ON_LIMIT_WORDS: &[&str] = &[ERROR, TRUNCATE];
/// ON LIMIT ERROR.
pub const ERROR: &str = "ERROR";
/// ON LIMIT TRUNCATE.
pub const TRUNCATE: &str = "TRUNCATE";

/// A setting a session may set for itself, from its next statement.
const SESSION: (bool, Effect) = (true, Effect::Statement);

/// The largest whole number a count setting holds.
const MOST: i128 = 9_223_372_036_854_775_807;

/// A whole number from 0 up.
const COUNT: Kind = Kind::Integer { min: 0, max: MOST };

/// One setting.
fn defined((name, kind, default): (&str, Kind, crate::value::Value), doc: &str) -> Definition {
    let (per_session, effect) = SESSION;
    Definition { name: name.to_owned(), kind, default, per_session, node: false, effect, doc: doc.to_owned(), seen_by: SeenBy::Everyone }
}

/// The settings of graph pattern matching, in the order of their keys.
pub(super) fn definitions() -> [Definition; 5] {
    [
        defined(
            ("GRAPH.MAX_PATH_LENGTH", COUNT, whole(0)),
            "The most edges of a path a GRAPH_TABLE's search follows. Zero means no limit. Reaching it does as GRAPH.ON_LIMIT says.",
        ),
        defined(
            ("GRAPH.MAX_PATHS_PER_PARTITION", COUNT, whole(0)),
            "The most paths a GRAPH_TABLE's search finds between one start and one end. Zero means no limit. Reaching it does as GRAPH.ON_LIMIT says.",
        ),
        defined(
            ("GRAPH.MAX_SEARCH_STATES", COUNT, whole(DEFAULT_MAX_SEARCH_STATES)),
            "The most states a GRAPH_TABLE's search makes, each a vertex reached at a place of its pattern. Zero means no limit. Reaching it does as GRAPH.ON_LIMIT says.",
        ),
        defined(
            ("GRAPH.ON_LIMIT", Kind::Choice(ON_LIMIT_WORDS), text(ERROR)),
            "What a GRAPH_TABLE's search does on reaching a limit. It fails, SQLSTATE 54061, by ERROR, or ends with the paths found, warning 01W61, by TRUNCATE.",
        ),
        defined(
            ("GRAPH.DETERMINISTIC_PATHS", Kind::Choice(SWITCHES), text(OFF)),
            "Whether a GRAPH_TABLE's selectors that keep some of equal paths, as ANY and ANY SHORTEST, keep the same ones each run, ON, ordered by the elements' identities; or any, OFF.",
        ),
    ]
}

/// The settings of graph pattern matching declared after GQL's, in the
/// order of their keys.
pub(super) fn later() -> [Definition; 1] {
    [defined(
        ("GRAPH.PARALLEL_MIN_STATES", COUNT, whole(DEFAULT_PARALLEL_MIN_STATES)),
        "The least states, estimated from the graph's size, a GRAPH_TABLE's search makes for it to run on the workers EXECUTOR.GRAPH_THREADS allows; a smaller one runs on the statement's thread alone. Zero means any search. Its results are the same either way.",
    )]
}

/// \[EXTENSION\] The threads a graph algorithm runs on (RULES.md D145).
/// Its key comes after the others, though it is an executor setting. It
/// is 1 by default, the statement's own thread alone, so many sessions do
/// not each take every core unasked.
pub(super) fn threads() -> Definition {
    builtin::defined(
        ("EXECUTOR.GRAPH_THREADS", builtin::at_least(1), builtin::count(1)),
        builtin::SESSION,
        "The threads a graph algorithm of GRAPH_ALGO, or a GRAPH_TABLE's search from many starts, runs on at once, the statement's own among them; its results are the same on any number.",
    )
}

/// \[EXTENSION\] A GQL session (graph standard §9, RULES.md D144). It is
/// the language a session's direct statements are read in, and the graph
/// a GQL statement that names none reads.
pub(super) fn gql_session() -> [Definition; 2] {
    [
        builtin::defined(
            ("SESSION.LANGUAGE", Kind::Choice(super::LANGUAGES), text("SQL")),
            builtin::SESSION,
            "The language a session's direct statements are read in, SQL or GQL; in GQL each statement but SET is a GQL request.",
        ),
        builtin::defined(
            ("GQL.GRAPH", Kind::Text { max: 257 }, text("")),
            builtin::SESSION,
            "The property graph a GQL statement reads when it names none, as SESSION SET GRAPH sets it, named in the default schema if unqualified; empty for none.",
        ),
    ]
}
