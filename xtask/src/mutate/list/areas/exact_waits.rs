//! The mutations of the corrections of issue 75 (R-TEST-9). Text cast to
//! an exact type is read exactly (RULES.md D1470). A wait a signal
//! interrupts is made again with the time left, in the client and in the
//! server (D1471). Views and routine bodies nest at most `MAX_EXPANDED`
//! deep, and WKT's parentheses are bounded as they are read (D1473).

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const EXACT_WAITS: [Mutation; 5] = [
    Mutation {
        name: "exact-text-through-double",
        package: Package::Core,
        breaks: "text of more whole digits than 38 cast to an exact type is read through the nearest double, which may fit",
        file: "src/value/cast.rs",
        original: "    if exact && lit.exponent.is_none() && whole_digits(&lit) >",
        replacement: "    if false && lit.exponent.is_none() && whole_digits(&lit) >",
        integration: &["exact_text::text_is_read_exactly_at_each_precision"],
        unit: &["value::cast::tests::text_for_an_exact_target_is_read_exactly"],
    },
    Mutation {
        name: "client-wait-whole-limit",
        package: Package::Client,
        breaks: "a wait a signal interrupts is made again with its whole limit, so under steady signals it never times out",
        file: "client/src/timeouts/patient.rs",
        original: "            let rest = limit.saturating_sub(elapsed());",
        replacement: "            let rest = limit;",
        integration: &[],
        unit: &[
            "timeouts::patient::tests::an_interrupted_wait_is_given_the_time_left",
            "timeouts::patient::tests::a_stream_interrupted_waits_the_time_left",
        ],
    },
    Mutation {
        name: "server-wait-never-ends",
        package: Package::Server,
        breaks: "a server's wait a signal interrupts is made again with its whole limit, so under steady signals it never ends",
        file: "server/src/native/wire/waits.rs",
        original: "    if left.is_zero() {\n        return Ok(false);\n    }\n    direct.wait(left)?;",
        replacement: "    if left.is_zero() {\n        return Ok(true);\n    }\n    direct.wait(budget.within)?;",
        integration: &[],
        unit: &["native::wire::waits::tests::an_interrupted_wait_is_set_to_the_time_left"],
    },
    Mutation {
        name: "expansion-unbounded",
        package: Package::Core,
        breaks: "views and routine bodies nest without limit, each bound by a recursion within the one that names it",
        file: "src/binder/context.rs",
        original: "    if usize::from(expanded) >= super::MAX_EXPANDED {",
        replacement: "    if false {",
        integration: &["expansion_depth::views_nest_no_deeper_than_the_limit", "expansion_depth::views_and_functions_count_together"],
        unit: &[],
    },
    Mutation {
        name: "wkt-parentheses-unbounded",
        package: Package::Core,
        breaks: "WKT of any nesting is read, its reader recursing as deep as its parentheses go",
        file: "src/spatial/formats/wkt/lexer.rs",
        original: "            if open > MAX_PARENTHESES {",
        replacement: "            if false {",
        integration: &[],
        unit: &["spatial::formats::wkt::lexer::tests::parentheses_nest_no_deeper_than_the_limit"],
    },
];
