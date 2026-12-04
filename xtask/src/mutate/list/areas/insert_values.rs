//! The mutations of an INSERT's rows and of the types `?`s take (RULES.md
//! R-TEST-9, D390, D391, D3360, D3362, D3363, D3365) cover a `?` typed by another
//! row's literal, not its object column; a `?` cut by its cast without the
//! warning, bound as a constant, as a CALL's argument is, or filled in a
//! kept plan's slot, or warned only by a cursor that reads its rows at
//! OPEN; a `?` compared with a string and not widened, so its value is
//! cut, '' giving CHARACTER(0); a value past the longest string cut, not
//! refused; and a `?` result of a CASE refused.

use super::super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of an INSERT's rows
/// and of the types of `?`s.
pub const INSERT_VALUES: [Mutation; 9] = [
    Mutation {
        name: "insert-parameter-literal-typed",
        package: Package::Core,
        breaks: "a `?` in a row of an INSERT's VALUES takes another row's literal's type, so its value is cut [§20.7 GR5a xix 1 A]",
        file: "src/binder/set_operations.rs",
        original: "            if let Some(object) = objects.and_then(|o| o.get(k)) {",
        replacement: "            if let Some(object) = objects.and_then(|o| o.get(k)).filter(|_| deciding(rows, k).is_none()) {",
        integration: &[
            "insert_values::a_parameter_takes_its_object_columns_type_20_7",
            "prepared::prepared_writes_take_their_columns_types",
        ],
        unit: &[],
    },
    Mutation {
        name: "insert-parameter-cut-unwarned",
        package: Package::Core,
        breaks: "a `?` bound as a constant and cut by its cast raises no 01004 [§20.11 GR6c ii 2 B]",
        file: "src/binder/expression.rs",
        original: "Expr::Dynamic(Slot { index, data_type: t.clone(), at }) } else { warned(value, warning) };",
        replacement: "Expr::Dynamic(Slot { index, data_type: t.clone(), at }) } else { warned(value, warning.filter(|_| false)) };",
        integration: &["insert_values::a_parameter_cut_by_its_cast_is_warned_of_20_11"],
        unit: &[],
    },
    Mutation {
        name: "insert-slot-cut-unwarned",
        package: Package::Core,
        breaks: "a kept plan's slot filled with a value its cast cut raises no 01004 [§20.11 GR6c ii 2 B]",
        file: "src/logical/dynamic.rs",
        original: "            Ok((v, warning)) => warned(v, warning),",
        replacement: "            Ok((v, warning)) => warned(v, warning.filter(|_| false)),",
        integration: &["insert_values::a_parameter_cut_by_its_cast_is_warned_of_20_11"],
        unit: &[],
    },
    Mutation {
        name: "cursor-warned-streamed",
        package: Package::Core,
        breaks: "a cursor whose plan holds a `?` its cast cut reads its rows as fetched, after its completion, so 01004 is lost [§3.3.4.1]",
        file: "src/logical/expr.rs",
        original: "Expr::Invoked(_) | Expr::Warned(..) => true,",
        replacement: "Expr::Invoked(_) | Expr::Warned(..) => !matches!(self, Expr::Warned(..)),",
        integration: &["warnings::a_cursor_compared_with_a_parameter_cut_warns_with_or_without_order_by"],
        unit: &[],
    },
    Mutation {
        name: "parameter-compared-unwidened",
        package: Package::Core,
        breaks: "a `?` compared with a string takes its type, so its value is cut to the other's length, and '' gives CHARACTER(0) (D3360)",
        file: "src/params/dynamic.rs",
        original: "        ParameterType::Of(compared_type(t))\n",
        replacement: "        ParameterType::Of(t)\n",
        integration: &[
            "prepared::compared::the_statements_comparing_a_parameter_with_an_empty_string_return_their_rows",
            "prepared::compared::a_parameter_compared_with_an_empty_string_keeps_its_value",
            "prepared::compared::a_parameter_longer_than_the_other_operand_is_compared_whole",
        ],
        unit: &[],
    },
    Mutation {
        name: "parameter-values-rows-unwidened",
        package: Package::Core,
        breaks: "a `?` in a row of VALUES of no INSERT takes the other rows' type, '' giving CHARACTER(0) (D3360)",
        file: "src/binder/set_operations.rs",
        original: ".map(|(_, t)| compared_type(t)));",
        replacement: ".map(|(_, t)| t));",
        integration: &["prepared::compared::a_parameter_in_a_join_keeps_its_value"],
        unit: &[],
    },
    Mutation {
        name: "parameter-empty-type-kept",
        package: Package::Core,
        breaks: "a `?` given a string type of length 0 keeps it (D3362)",
        file: "src/params/dynamic.rs",
        original: "                if empty(&t) {\n",
        replacement: "                if empty(&t) && !empty(&t) {\n",
        integration: &[],
        unit: &["params::dynamic::tests::no_parameter_takes_a_string_type_of_length_0"],
    },
    Mutation {
        name: "case-parameter-result-untyped",
        package: Package::Core,
        breaks: "a `?` result of a CASE takes no type from the other results [§20.7 GR5a xvii] (D3363)",
        file: "src/binder/case.rs",
        original: "        let taken = taken.or_else(|| set_type(&others, \"§6.9 SR7\").ok().filter(|_| !others.is_empty()));\n",
        replacement: "        let taken = taken.or_else(|| set_type(&others[..0], \"§6.9 SR7\").ok().filter(|_| !others.is_empty()));\n",
        integration: &[
            "prepared::compared::a_parameter_compared_with_an_empty_string_keeps_its_value",
            "prepared::a_parameter_with_no_type_is_refused",
        ],
        unit: &[],
    },
    Mutation {
        name: "parameter-past-longest-cut",
        package: Package::Core,
        breaks: "a `?`'s string value longer than any string type is cut to the longest and compared, not refused with 07006 (D3365)",
        file: "src/params/dynamic.rs",
        original: "    if beyond_longest(&value, to) {\n",
        replacement: "    if beyond_longest(&value, to) && value.is_null() {\n",
        integration: &[
            "prepared::compared::a_parameter_past_the_longest_string_is_refused_not_cut",
            "prepared::a_parameter_takes_its_type_from_where_it_stands",
        ],
        unit: &["params::dynamic::tests::a_value_longer_than_any_string_is_07006"],
    },
];
