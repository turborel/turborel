//! The mutations of an INSERT's rows and of the types `?`s take (RULES.md
//! R-TEST-9, D390, D3360 to D3363) cover a `?` typed by another row's
//! literal, not its object column; a `?` compared with a string and not
//! widened, so its value is cut, '' giving CHARACTER(0); a value its type
//! would cut taken cut, bound as a constant, as a CALL's argument is, or
//! evaluated in a kept plan's slot; and a `?` result of a CASE refused.
//! They cover a cursor that reads at OPEN the rows of an expression that
//! warns as it runs too.

use super::super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of an INSERT's rows
/// and of the types of `?`s.
pub const INSERT_VALUES: [Mutation; 8] = [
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
        name: "parameter-compared-unwidened",
        package: Package::Core,
        breaks: "a `?` compared with a string takes its type, so its value is cut to the other's length, and '' gives CHARACTER(0) (D3360)",
        file: "src/params/dynamic.rs",
        original: "        ParameterType::Of(compared_type(t))\n",
        replacement: "        ParameterType::Of(t)\n",
        integration: &[
            "prepared::compared::the_statements_of_issue_112_return_their_rows",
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
        original: "        let to = to.sized();\n",
        replacement: "        let to = to;\n",
        integration: &[],
        unit: &["params::dynamic::tests::no_parameter_takes_a_string_type_of_length_0"],
    },
    Mutation {
        name: "parameter-cut-taken",
        package: Package::Core,
        breaks: "a `?`'s value its type cuts of more than spaces is taken cut, not refused with 22001 (D3361)",
        file: "src/params/dynamic.rs",
        original: "    match cast_warned(value, to)? {\n",
        replacement: "    match cast_warned(value, to).map(|(cast, _)| (cast, None::<SqlState>))? {\n",
        integration: &[
            "insert_values::a_parameter_its_cast_would_cut_is_refused_20_11",
            "prepared::compared::a_parameter_its_type_would_cut_is_22001",
        ],
        unit: &["params::dynamic::tests::a_value_its_type_would_cut_is_22001"],
    },
    Mutation {
        name: "parameter-slot-cut-taken",
        package: Package::Core,
        breaks: "a kept plan's slot evaluated with a value its type cuts takes it cut, not refused with 22001 (D3361)",
        file: "src/exec/eval.rs",
        original: "    crate::params::conformed(value.clone(), &slot.data_type).map_err(|e| e.or_at(slot.at))\n",
        replacement: "    crate::value::cast(value.clone(), &slot.data_type).map_err(|e| e.or_at(slot.at))\n",
        integration: &["prepared::compared::a_parameter_its_type_would_cut_is_22001"],
        unit: &[],
    },
    Mutation {
        name: "case-parameter-result-untyped",
        package: Package::Core,
        breaks: "a `?` result of a CASE takes no type from the other results [§20.7 GR5a xvii] (D3363)",
        file: "src/binder/case.rs",
        original: "        let taken = taken.or_else(|| set_type(&others, \"§6.9 SR7\").ok());\n",
        replacement: "        let taken = taken.or_else(|| set_type(&others[..0], \"§6.9 SR7\").ok());\n",
        integration: &["prepared::compared::a_parameter_compared_with_an_empty_string_keeps_its_value"],
        unit: &[],
    },
    Mutation {
        name: "cursor-warned-streamed",
        package: Package::Core,
        breaks: "a cursor whose plan holds an expression that warns reads its rows as fetched, after its completion, so the warning is lost [§3.3.4.1]",
        file: "src/logical/expr.rs",
        original: "Expr::Invoked(_) | Expr::Warned(..) => true,",
        replacement: "Expr::Invoked(_) | Expr::Warned(..) => !matches!(self, Expr::Warned(..)),",
        integration: &["warnings::a_cursor_of_an_expression_that_warns_tells_its_warning"],
        unit: &[],
    },
];
