//! The mutations of the client and the wire's latest rules (RULES.md
//! R-TEST-9, D3530 to D3533). A client's wait before another round is at
//! least 1 ms, no value has a large object type's tag, the client keeps
//! attributes within their bounds, and a cursor opened scrollable needs
//! `scroll`, moves by any orientation, stays open until its Close and
//! closes with its transaction.

use super::super::{Mutation, Package};

/// The waits of a round measured as no time.
const WAITS: &str = "failover::again::tests::a_round_measured_as_no_time_still_waits";
/// The values of tags 18 and 19 refused.
const LARGE_TAGS: &str = "tests::a_value_tagged_as_a_large_object_type_is_refused";
/// The attributes the client sends.
const BOUNDED: &str = "frames::tests::sent::attributes_past_their_bounds_are_never_sent";
/// The requests that need `scroll`.
const NEEDS: &str = "native::next::tests::scrolling_needs_scroll_granted";
/// A scrollable cursor in the session's worker.
const MOVED: &str = "native::requests::tests::a_scrollable_cursor_moves_and_stays_open_until_closed";
/// A cursor not scrollable in the session's worker.
const FORWARD: &str = "native::requests::tests::a_cursor_not_scrollable_fetches_next_alone";
/// A scrollable cursor of the library as its transaction ends.
const ENDED: &str = "db::stream::scrolled::tests::a_scrollable_cursor_ends_with_its_transaction";

/// Each mechanism taken away, which its test must then fail.
pub const SCROLLED_WIRE: [Mutation; 8] = [
    Mutation {
        name: "round-wait-floor",
        package: Package::Client,
        breaks: "a round measured as no time waits nothing, and every wait after it twice nothing",
        file: "client/src/failover/again.rs",
        original: "    before.saturating_mul(2).max(round).max(LEAST_PAUSE)",
        replacement: "    before.saturating_mul(2).max(round)",
        integration: &[],
        unit: &[WAITS],
    },
    Mutation {
        name: "large-object-tag-value",
        package: Package::Protocol,
        breaks: "a value of tag 18 or 19 is read in its kind's stored form, which may name a large object kept",
        file: "protocol/src/fields.rs",
        original: "        CLOB | BLOB => Err(r.corrupt(\"no value has this tag\")),\n",
        replacement: "",
        integration: &[],
        unit: &[LARGE_TAGS],
    },
    Mutation {
        name: "offer-attributes-bounded",
        package: Package::Client,
        breaks: "a connection's attributes past their bounds are sent, and the server fails the connection",
        file: "client/src/told.rs",
        original: "        if turborel_protocol::attributes_bounded(&self.attributes) {",
        replacement: "        if true {",
        integration: &[],
        unit: &[BOUNDED],
    },
    Mutation {
        name: "scroll-needs-grant",
        package: Package::Server,
        breaks: "an Execute opens its cursor scrollable for a client not granted `scroll`",
        file: "server/src/native/next.rs",
        original: "numbered(*cursor), scroll.then_some(SCROLL)]",
        replacement: "numbered(*cursor), None]",
        integration: &[],
        unit: &[NEEDS],
    },
    Mutation {
        name: "scroll-fetch-ends",
        package: Package::Server,
        breaks: "a Fetch that reaches a scrollable cursor's end ends its transaction, the cursor still open",
        file: "server/src/native/requests.rs",
        original: "is_some_and(|open| open.ends && !open.cursor.scrolls()),",
        replacement: "is_some_and(|open| open.ends),",
        integration: &[],
        unit: &[MOVED],
    },
    Mutation {
        name: "forward-orientation-refused",
        package: Package::Server,
        breaks: "a cursor not scrollable takes any orientation as NEXT",
        file: "server/src/native/requests/scrolled.rs",
        original: "            if to != Orientation::Next {",
        replacement: "            if false {",
        integration: &[],
        unit: &[FORWARD],
    },
    Mutation {
        name: "scrolled-no-data",
        package: Package::Server,
        breaks: "a scrollable cursor's move past its end completes as one that sent rows, not no data",
        file: "server/src/native/requests/scrolled.rs",
        original: "u64::MAX), sent > 0, open.warning)",
        replacement: "u64::MAX), true, open.warning)",
        integration: &[],
        unit: &[MOVED],
    },
    Mutation {
        name: "scrolled-closed-with-transaction",
        package: Package::Core,
        breaks: "a scrollable cursor gives rows it holds after its transaction ended",
        file: "src/db/stream/scrolled.rs",
        original: "        if lock_builtin(&self.cursor.rows).is_none() {",
        replacement: "        if false {",
        integration: &[],
        unit: &[ENDED],
    },
];
