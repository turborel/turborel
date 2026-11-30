//! The expression grammar of the parser. It is `<search condition>` and its
//! predicates [X3.135-1986 §5.10-§5.18; ISO/IEC 9075:1992 §8], and `<value
//! expression>` [X3.135-1986 §5.9; ISO/IEC 9075:1992 §6.11] down to its
//! primaries (`parser/primary.rs`).

mod similar;
mod tails;

use super::xml::{CONTENT, DOCUMENT, VALID};
use super::{Parser, furthest};
use crate::ast::{Predicate, RowValue, SearchCondition, Subquery, ValueExpression, WhenOperand};
use crate::catalog::MatchType;
use crate::error::Result;
use crate::functions::{FLAG, JSON_EXISTS, LIKE_REGEX, MEMBER, SIMILAR, SUBMULTISET};
use crate::lexer::{Tok, delim, kw};
use crate::value::CompOp;
use crate::xml::Syntax;

/// [ISO/IEC 9075-2:2023 §8.18] The A of IS \[NOT\] A SET, no key word of
/// SQL-92.
const A_WORD: &str = "A";

impl Parser {
    // =====================================================================
    // [X3.135-1986 §5.18] <search condition>
    // =====================================================================

    /// [X3.135-1986 §5.18] `<search condition>` ::= `<boolean term>` | `<search condition>` OR `<boolean term>`
    pub(super) fn search_condition(&mut self) -> Result<SearchCondition> {
        self.nested(|p| {
            let left = p.boolean_term()?;
            p.disjunction(left)
        })
    }

    /// [X3.135-1986 §5.18] `<boolean term>` ::= `<boolean factor>` | `<boolean term>` AND `<boolean factor>`
    fn boolean_term(&mut self) -> Result<SearchCondition> {
        self.nested(|p| {
            let left = p.boolean_factor()?;
            p.conjunction(left)
        })
    }

    /// [X3.135-1986 §5.18] `<boolean factor>` ::= \[NOT\] `<boolean test>`
    fn boolean_factor(&mut self) -> Result<SearchCondition> {
        if self.accept_kw(kw::NOT) { Ok(SearchCondition::Not(Box::new(self.boolean_test()?))) } else { self.boolean_test() }
    }

    /// [ISO/IEC 9075:1992 §8.12] `<boolean test>` ::= `<boolean primary>`
    /// \[IS \[NOT\] `<truth value>`\]
    fn boolean_test(&mut self) -> Result<SearchCondition> {
        let primary = self.boolean_primary()?;
        self.truth_test(primary)
    }

    /// [X3.135-1986 §5.18] `<boolean primary>` ::= `<predicate>` | (`<search
    /// condition>`); or [ISO/IEC 9075-2:2023 §6.46] a `<boolean predicand>`.
    ///
    /// "(A + 1) = 2" is a `<predicate>`; "(A = 1 OR B = 2)" is a parenthesized
    /// `<search condition>`. Try `<predicate>` first; on failure, backtrack.
    fn boolean_primary(&mut self) -> Result<SearchCondition> {
        // [GS §10.1] MATCH ( `<graph search pattern>` ).
        if self.at_graph_match() {
            return self.graph_match();
        }
        let start = self.pos;
        let first = match self.predicate() {
            Ok(c) => return Ok(c),
            Err(e) => e,
        };
        self.pos = start;
        if !self.accept_delim(delim::LEFT_PAREN) {
            return Err(first);
        }
        let second = self.search_condition().and_then(|c| {
            self.expect_delim(delim::RIGHT_PAREN)?;
            Ok(c)
        });
        second.map_err(|e| furthest(first, e))
    }

    /// [ISO/IEC 9075:1992 §8.1] `<predicate>` ::= `<comparison predicate>` |
    /// `<between predicate>` | `<in predicate>` | `<like predicate>` |
    /// `<null predicate>` | `<quantified comparison predicate>` | `<exists
    /// predicate>` | `<unique predicate>` | `<match predicate>` | `<overlaps
    /// predicate>`; or [ISO/IEC 9075-2:2023 §6.46] a `<boolean predicand>`,
    /// one value that no predicate's operator follows.
    fn predicate(&mut self) -> Result<SearchCondition> {
        // [EXTENSION] [P1 §4.7] SAME, ALL_DIFFERENT, PROPERTY_EXISTS and
        // EXISTS IN PATH, inside a GRAPH_TABLE.
        let begins = self.here();
        if let Some(graph) = self.graph_predicate_call()? {
            return Ok(SearchCondition::Predicate(Box::new(graph), begins));
        }
        if self.is_kw(kw::EXISTS) || self.is_kw(kw::UNIQUE) {
            return self.subquery_predicate();
        }
        let at = self.here();
        // [ISO/IEC 9075-2:2023 §8.23] JSON_EXISTS, no key word of SQL-92,
        // before "(" the <JSON exists predicate>.
        if self.at_json(JSON_EXISTS) {
            return Ok(SearchCondition::Predicate(Box::new(self.json_exists()?), at));
        }
        // [ISO/IEC 9075-2:2023 §8.20] a <period predicate> of PERIOD ( start
        // , end ).
        if self.at_written_period() {
            let left = self.written_period()?;
            return Ok(SearchCondition::Predicate(Box::new(self.period_predicate(left)?), at));
        }
        let value = self.row_value()?;
        self.predicate_of(value, at)
    }

    /// [ISO/IEC 9075-2:2023 §6.12] A `<when operand>` of a simple CASE
    /// whose `<case operand>` is `operand`. It is a predicate's second part
    /// [Feature F262], read as the predicate with `operand` its first
    /// [SR2f ii]. Else it is a `<row value predicand>` [SR2f i].
    pub(super) fn when_operand(&mut self, operand: &RowValue) -> Result<WhenOperand> {
        let at = self.here();
        let predicate = |p: Predicate| WhenOperand::Condition(SearchCondition::Predicate(Box::new(p), at));
        if self.at_is_predicate() {
            return self.is_predicate(operand.clone()).map(predicate);
        }
        if self.at_predicate_operator() {
            return self.predicate_rest(operand.clone()).map(predicate);
        }
        Ok(WhenOperand::Value(self.row_value()?, at))
    }

    /// [ISO/IEC 9075-2:2023 §6.12] A `<case operand>`. It is a `<row value
    /// predicand>`, or an `<overlaps predicate part 1>`, which is one too.
    pub(super) fn case_operand(&mut self) -> Result<RowValue> {
        self.row_value()
    }

    /// Whether IS \[NOT\] NULL, IS \[NOT\] DISTINCT, IS \[NOT\] OF ( , IS
    /// \[NOT\] A SET, IS \[NOT\] \[`<normal form>`\] NORMALIZED [ISO/IEC
    /// 9075-2:2023 §8.12], or IS \[NOT\] DOCUMENT, CONTENT or VALID [ISO/IEC
    /// 9075-14:2006 draft §8.2, §8.3, §8.5] is next, IS \[NOT\] TRUE, FALSE or
    /// UNKNOWN being a `<boolean test>` of a predicand [ISO/IEC 9075-2:2023
    /// §6.46].
    fn at_is_predicate(&self) -> bool {
        let named = |n: usize, word: &str| if let Tok::Identifier(w) = self.peek_at(n) { w == word } else { false };
        let word_at = |n: usize| {
            let after = n.saturating_add(1);
            let of = matches!(self.peek_at(n), Tok::KeyWord(kw::OF)) && matches!(self.peek_at(after), Tok::Delimiter(delim::LEFT_PAREN));
            let a_set = named(n, A_WORD) && matches!(self.peek_at(after), Tok::KeyWord(kw::SET));
            let words = named(n, DOCUMENT) || named(n, CONTENT) || named(n, VALID) || self.at_normalized(n);
            matches!(self.peek_at(n), Tok::KeyWord(kw::NULL | kw::DISTINCT)) || of || a_set || words
        };
        self.is_kw(kw::IS) && (word_at(1) || (matches!(self.peek_at(1), Tok::KeyWord(kw::NOT)) && word_at(2)))
    }

    /// The predicate after its first row value, `value`, at IS. It is a
    /// `<null predicate>`, a `<set predicate>` [ISO/IEC 9075-2:2023 §8.18], a
    /// `<type predicate>` [§8.19], an `<XML document predicate>`, `<XML
    /// content predicate>` or `<XML valid predicate>` [ISO/IEC 9075-14:2006
    /// draft §8.2, §8.3, §8.5], a `<normalized predicate>` [ISO/IEC
    /// 9075-2:2023 §8.12], or a `<distinct predicate>` [ISO/IEC 9075-2:2023
    /// §8.15].
    fn is_predicate(&mut self, value: RowValue) -> Result<Predicate> {
        self.expect_kw(kw::IS)?;
        let not = self.accept_kw(kw::NOT);
        // [ISO/IEC 9075:1992 §8.6] <null predicate> ::= <row value constructor> IS [NOT] NULL
        if self.accept_kw(kw::NULL) {
            return Ok(Predicate::Null { value, not });
        }
        if let Some(form) = self.normalized()? {
            return Ok(Predicate::Normalized { value, form, not });
        }
        // [ISO/IEC 9075-2:2023 §8.19] <type predicate part 2> ::= IS [NOT]
        // OF ( <type list> )
        if self.accept_kw(kw::OF) {
            return Ok(Predicate::Type { value, types: self.type_list()?, not });
        }
        // [ISO/IEC 9075-2:2023 §8.18] <set predicate part 2> ::= IS [NOT] A
        // SET
        if self.accept_word(A_WORD) {
            self.expect_kw(kw::SET)?;
            return Ok(Predicate::Set { value, not });
        }
        // [ISO/IEC 9075-14:2006 draft §8.2, §8.3] <XML content predicate
        // part 2> ::= IS [NOT] CONTENT, and <XML document predicate part 2>
        // ::= IS [NOT] DOCUMENT.
        if self.accept_word(DOCUMENT) {
            return Ok(Predicate::Xml { value, syntax: Syntax::Document, not });
        }
        if self.accept_word(CONTENT) {
            return Ok(Predicate::Xml { value, syntax: Syntax::Content, not });
        }
        // [ISO/IEC 9075-14:2006 draft §8.5] <XML valid predicate part 2>
        // ::= IS [NOT] VALID <document or content or sequence> [<XML valid
        // according to clause>].
        if self.accept_word(VALID) {
            let (dcs, according) = self.xml_valid_rest()?;
            return Ok(Predicate::XmlValid { value, dcs, according, not });
        }
        // [ISO/IEC 9075-2:2023 §8.15] <distinct predicate part 2> ::= IS
        // [NOT] DISTINCT FROM <row value predicand 4>
        self.expect_kw(kw::DISTINCT)?;
        self.expect_kw(kw::FROM)?;
        Ok(Predicate::Distinct { left: value, right: self.row_value()?, not })
    }

    /// Whether what follows a row value makes it a predicate's. It does if it
    /// is MATCH, NOT, BETWEEN, IN, LIKE, LIKE_REGEX, OVERLAPS, a `<comp op>`,
    /// SIMILAR before TO, or MEMBER or SUBMULTISET before OF or an operand.
    fn at_predicate_operator(&self) -> bool {
        match self.peek() {
            Tok::Identifier(name) => self.at_word_operator(name),
            Tok::KeyWord(word) => [kw::MATCH, kw::NOT, kw::BETWEEN, kw::IN, kw::LIKE, kw::OVERLAPS].contains(word),
            Tok::Delimiter(d) => {
                [delim::EQUALS, delim::NOT_EQUALS, delim::LESS, delim::GREATER, delim::LESS_OR_EQUAL, delim::GREATER_OR_EQUAL].contains(d)
            }
            Tok::ExactNumeric(_)
            | Tok::ApproximateNumeric(_)
            | Tok::CharacterString(_)
            | Tok::BinaryString(_)
            | Tok::Introducer(_)
            | Tok::LargeObjectLength(_)
            | Tok::End => false,
        }
    }

    /// \[DESIGN\] Whether the word next, MEMBER or SUBMULTISET, is
    /// followed by OF or what may begin its operand, so a column named so
    /// is still read as one where it is (RULES.md D80).
    pub(super) fn operand_after(&self) -> bool {
        match self.peek_at(1) {
            Tok::KeyWord(word) => [kw::OF, kw::CAST, kw::CASE, kw::NULLIF, kw::COALESCE, kw::TABLE, kw::SET, kw::VALUE].contains(word),
            Tok::Delimiter(d) => [delim::LEFT_PAREN, delim::QUESTION, delim::COLON].contains(d),
            Tok::Identifier(_)
            | Tok::ExactNumeric(_)
            | Tok::ApproximateNumeric(_)
            | Tok::CharacterString(_)
            | Tok::BinaryString(_)
            | Tok::Introducer(_) => true,
            Tok::LargeObjectLength(_) | Tok::End => false,
        }
    }

    /// The rest of a predicate after its first row value, `value`, but for
    /// a `<null predicate>`.
    fn predicate_rest(&mut self, value: RowValue) -> Result<Predicate> {
        if self.accept_kw(kw::MATCH) {
            // [ISO/IEC 9075:1992 §8.10] <match predicate> ::= <row value constructor> MATCH [UNIQUE] [PARTIAL | FULL] <table subquery>
            let unique = self.accept_kw(kw::UNIQUE);
            let match_type = if self.is_kw(kw::PARTIAL) || self.is_kw(kw::FULL) { self.match_type()? } else { MatchType::Simple };
            return Ok(Predicate::Match { value, unique, match_type, subquery: Box::new(self.subquery()?) });
        }
        let not = self.accept_kw(kw::NOT);
        if self.accept_kw(kw::BETWEEN) {
            // [ISO/IEC 9075:1992 §8.3] ... [NOT] BETWEEN <row value constructor> AND <row value constructor>
            let low = self.row_value()?;
            self.expect_kw(kw::AND)?;
            return Ok(Predicate::Between { value, low, high: self.row_value()?, not });
        }
        if self.accept_kw(kw::IN) {
            return self.in_predicate(value, not);
        }
        if self.accept_kw(kw::LIKE) {
            return self.like(value, not);
        }
        if self.accept_word(LIKE_REGEX) {
            return self.like_regex(value, not);
        }
        if self.accept_word(SIMILAR) {
            return self.similar(value, not);
        }
        // [ISO/IEC 9075-2:2023 §8.16, §8.17] [NOT] MEMBER [OF] and [NOT]
        // SUBMULTISET [OF] <multiset value expression>.
        if self.accept_word(MEMBER) {
            self.accept_kw(kw::OF);
            return Ok(Predicate::Member { value, multiset: Box::new(self.common_value_expression()?), not });
        }
        if self.accept_word(SUBMULTISET) {
            self.accept_kw(kw::OF);
            return Ok(Predicate::Submultiset { value, multiset: Box::new(self.common_value_expression()?), not });
        }
        if not {
            return Err(self.syntax("expected BETWEEN, IN, LIKE, LIKE_REGEX, SIMILAR, MEMBER or SUBMULTISET after NOT"));
        }
        // [ISO/IEC 9075:1992 §8.11] <overlaps predicate>
        if self.accept_kw(kw::OVERLAPS) {
            return Ok(Predicate::Overlaps(value, self.row_value()?));
        }
        let op = self.comp_op()?;
        // [ISO/IEC 9075:1992 §8.7] <quantifier> ::= ALL | SOME | ANY
        if self.at_quantifier() {
            let all = self.is_kw(kw::ALL);
            self.advance();
            return Ok(Predicate::Quantified { value, op, all, subquery: Box::new(self.subquery()?) });
        }
        // [ISO/IEC 9075:1992 §8.2] <comparison predicate> ::= <row value constructor> <comp op> <row value constructor>
        Ok(Predicate::Comparison(value, op, self.row_value()?))
    }

    /// Whether a `<quantifier>` is next. It is if ALL is, or SOME or ANY
    /// before a subquery. SOME and ANY are set functions of SQL:2023 too
    /// [ISO/IEC 9075-2:2023 §10.9].
    fn at_quantifier(&mut self) -> bool {
        if self.is_kw(kw::ALL) {
            return true;
        }
        if !self.is_kw(kw::ANY) && !self.is_kw(kw::SOME) {
            return false;
        }
        let start = self.pos;
        self.advance();
        let subquery = self.at_subquery();
        self.pos = start;
        subquery
    }

    /// [ISO/IEC 9075:1992 §7.1] `<row value constructor>` ::= `<row value
    /// constructor element>` | (`<row value constructor list>`) | `<row
    /// subquery>`. A list has two elements at least, and one value in
    /// parentheses is a `<value expression>`. A `<row subquery>` is read as a `<scalar
    /// subquery>`, a row of the subquery's degree (`binder/predicates.rs`).
    /// NULL and DEFAULT are elements only of an INSERT's VALUES [SR1].
    pub(super) fn row_value(&mut self) -> Result<RowValue> {
        let start = self.pos;
        if let Some(list) = self.row_list()? {
            return Ok(list);
        }
        self.pos = start;
        Ok(vec![self.predicate_element()?])
    }

    /// A `<row value constructor element>` of a predicate's row, a `<value
    /// expression>`. NULL and DEFAULT are elements only of a query
    /// expression simply contained in an INSERT [ISO/IEC 9075:1992 §7.1
    /// SR1], and refused here (SQLCODE -103).
    fn predicate_element(&mut self) -> Result<ValueExpression> {
        if self.is_kw(kw::NULL) || self.is_kw(kw::DEFAULT) {
            return Err(self.rule("[ISO/IEC 9075:1992 §7.1 SR1] NULL and DEFAULT are row values of an INSERT's query expression alone"));
        }
        self.common_value_expression()
    }

    /// (`<row value constructor list>`), if a list of two elements or more
    /// begins here; else none, with the position left anywhere.
    fn row_list(&mut self) -> Result<Option<RowValue>> {
        if !self.accept_delim(delim::LEFT_PAREN) || self.is_kw(kw::SELECT) || self.is_kw(kw::WITH) {
            return Ok(None);
        }
        if self.is_kw(kw::NULL) || self.is_kw(kw::DEFAULT) {
            return self.predicate_element().map(|_| None);
        }
        let Ok(first) = self.common_value_expression() else { return Ok(None) };
        self.row_list_rest(first)
    }

    /// [X3.135-1986 §5.11] `<comp op>`, taken.
    fn comp_op(&mut self) -> Result<CompOp> {
        let op = match self.peek() {
            Tok::Delimiter(delim::EQUALS) => CompOp::Eq,
            Tok::Delimiter(delim::NOT_EQUALS) => CompOp::Ne,
            Tok::Delimiter(delim::LESS) => CompOp::Lt,
            Tok::Delimiter(delim::GREATER) => CompOp::Gt,
            Tok::Delimiter(delim::LESS_OR_EQUAL) => CompOp::Le,
            Tok::Delimiter(delim::GREATER_OR_EQUAL) => CompOp::Ge,
            Tok::KeyWord(_)
            | Tok::Identifier(_)
            | Tok::ExactNumeric(_)
            | Tok::ApproximateNumeric(_)
            | Tok::CharacterString(_)
            | Tok::BinaryString(_)
            | Tok::Introducer(_)
            | Tok::LargeObjectLength(_)
            | Tok::Delimiter(_)
            | Tok::End => return Err(self.syntax("expected a <comp op>")),
        };
        self.advance();
        Ok(op)
    }

    /// Whether a `<subquery>` begins here. It does at "(", then a `<query
    /// expression>`, which begins with SELECT, VALUES or TABLE after any
    /// parentheses of its own. Under more than one parenthesis, it is a
    /// query only if what closes the first of them is followed by a set
    /// operator or another ")". So "((SELECT ...) + 1)" is a `<value
    /// expression>`.
    pub(super) fn at_subquery(&self) -> bool {
        if !self.is_delim(delim::LEFT_PAREN) {
            return false;
        }
        let open =
            (1..self.toks.len().saturating_add(1)).find(|&n| !matches!(self.peek_at(n), Tok::Delimiter(delim::LEFT_PAREN))).unwrap_or(1);
        // [ISO/IEC 9075-2:2023 §7.17] a query begins so, or with a <with
        // clause>.
        if !matches!(self.peek_at(open), Tok::KeyWord(kw::SELECT | kw::VALUES | kw::TABLE | kw::WITH)) {
            return false;
        }
        if open == 1 {
            return true;
        }
        let mut depth = 1_usize;
        for n in open..self.toks.len().saturating_add(1) {
            match self.peek_at(n) {
                Tok::Delimiter(delim::LEFT_PAREN) => depth = depth.saturating_add(1),
                Tok::Delimiter(delim::RIGHT_PAREN) => depth = depth.saturating_sub(1),
                Tok::End => return false,
                Tok::KeyWord(_)
                | Tok::Identifier(_)
                | Tok::ExactNumeric(_)
                | Tok::ApproximateNumeric(_)
                | Tok::CharacterString(_)
                | Tok::BinaryString(_)
                | Tok::Introducer(_)
                | Tok::LargeObjectLength(_)
                | Tok::Delimiter(_) => {}
            }
            if depth == 0 {
                return matches!(
                    self.peek_at(n.saturating_add(1)),
                    Tok::KeyWord(kw::UNION) | Tok::KeyWord(kw::EXCEPT) | Tok::KeyWord(kw::INTERSECT) | Tok::Delimiter(delim::RIGHT_PAREN)
                );
            }
        }
        false
    }

    /// [X3.135-1986 §5.24; ISO/IEC 9075:1992 §7.11] `<subquery>` ::=
    /// (`<query expression>`). It counts one level toward the nesting
    /// limit, as a nested condition does.
    pub(super) fn subquery(&mut self) -> Result<Subquery> {
        let at = self.here();
        // [EXTENSION] A query of its own reads a graph function's name as
        // a routine's, inside a GRAPH_TABLE too.
        let graph = std::mem::take(&mut self.graph);
        let read = self.nested(|p| {
            p.expect_delim(delim::LEFT_PAREN)?;
            let query = p.query_expression()?;
            p.expect_delim(delim::RIGHT_PAREN)?;
            Ok(Subquery { query, at })
        });
        self.graph = graph;
        read
    }

    /// [ISO/IEC 9075:1992 §8.4] The rest of an `<in predicate>`, after
    /// \[NOT\] IN. It is a `<table subquery>`, or (`<in value list>`), one
    /// or more `<value expression>`s [ISO/IEC 9075-2:2023 §8.4].
    fn in_predicate(&mut self, value: RowValue, not: bool) -> Result<Predicate> {
        if self.at_subquery() {
            return Ok(Predicate::InSubquery { value, subquery: Box::new(self.subquery()?), not });
        }
        self.expect_delim(delim::LEFT_PAREN)?;
        let mut list = vec![self.common_value_expression()?];
        while self.accept_delim(delim::COMMA) {
            list.push(self.common_value_expression()?);
        }
        // [ISO/IEC 9075-2:2023 §8.4] An <in value list> may hold one <row
        // value expression>, where SQL-92 asks two or more (RULES.md D32),
        // but no <scalar subquery> alone [SR1].
        if let [ValueExpression::Subquery(_)] = list.as_slice() {
            let msg = "[ISO/IEC 9075-2:2023 §8.4 SR1] an <in value list> of one <row value expression> is no <scalar subquery>";
            return Err(self.rule(msg));
        }
        self.expect_delim(delim::RIGHT_PAREN)?;
        Ok(Predicate::InList { value, list, not })
    }

    /// [ISO/IEC 9075:1992 §8.5] The rest of a `<like predicate>`, after
    /// \[NOT\] LIKE. It is `<pattern>` \[ESCAPE `<escape character>`\], each,
    /// and the `<match value>`, a `<character value expression>`.
    fn like(&mut self, mut values: RowValue, not: bool) -> Result<Predicate> {
        let (Some(value), None) = (values.pop(), values.pop()) else {
            return Err(self.syntax("[ISO/IEC 9075:1992 §8.5 Format] the <match value> of LIKE is one value, not a row"));
        };
        let pattern = Box::new(self.common_value_expression()?);
        let escape = if self.accept_kw(kw::ESCAPE) { Some(Box::new(self.common_value_expression()?)) } else { None };
        Ok(Predicate::Like { value: Box::new(value), pattern, escape, not })
    }

    /// [ISO/IEC 9075-2:2023 §8.7] The rest of a `<regex like predicate>`,
    /// after \[NOT\] LIKE_REGEX. It is `<XQuery pattern>` \[FLAG `<XQuery
    /// option flag>`\], and the value matched, of one value [SR1].
    fn like_regex(&mut self, mut values: RowValue, not: bool) -> Result<Predicate> {
        let (Some(value), None) = (values.pop(), values.pop()) else {
            return Err(self.rule("[ISO/IEC 9075-2:2023 §8.7 SR1] the value LIKE_REGEX matches is one value, not a row"));
        };
        let pattern = Box::new(self.common_value_expression()?);
        let flag = if self.accept_word(FLAG) { Some(Box::new(self.common_value_expression()?)) } else { None };
        Ok(Predicate::LikeRegex { value: Box::new(value), pattern, flag, not })
    }

    // =====================================================================
    // [X3.135-1986 §5.9] <value expression>
    // =====================================================================

    /// [ISO/IEC 9075-2:2023 §6.29] `<value expression>` ::= `<common value
    /// expression>` | `<boolean value expression>`. It is read as a `<search
    /// condition>` [§6.46], and a lone operand that is no predicate is the
    /// value itself. Each one read is kept by where it begins, so a
    /// parenthesized one read again as the parser backtracks is not parsed
    /// again, which would take time exponential in its nesting.
    pub(super) fn value_expression(&mut self) -> Result<ValueExpression> {
        let start = self.pos;
        if let Some((read, end, dynamic)) = self.read_values.get(&start).cloned() {
            self.pos = end;
            self.dynamic = self.dynamic.max(dynamic);
            return read;
        }
        let read = self.search_condition().map(|c| match c {
            SearchCondition::Predicand(v, _) => *v,
            SearchCondition::Or(..)
            | SearchCondition::And(..)
            | SearchCondition::Not(_)
            | SearchCondition::Is(..)
            | SearchCondition::Predicate(..) => ValueExpression::Boolean(Box::new(c)),
        });
        self.read_values.insert(start, (read.clone(), self.pos, self.dynamic));
        read
    }

    /// [X3.135-1986 §5.9] `<value expression>` ::= `<term>` | `<value
    /// expression>` + `<term>` | `<value expression>` - `<term>`; and
    /// [ISO/IEC 9075:1992 §6.13] `<concatenation>` ::= `<character value
    /// expression>` || `<character factor>`. Of SQL:2023, a `<common value
    /// expression>` [ISO/IEC 9075-2:2023 §6.29], no truth value.
    ///
    /// [ISO/IEC 9075-2:2023 §6.50] A `<multiset value expression>` too, its
    /// operators binding least tightly (`multisets.rs`).
    pub(super) fn common_value_expression(&mut self) -> Result<ValueExpression> {
        self.nested(|p| {
            let sum = p.sum()?;
            p.multiset_operations(sum)
        })
    }

    /// A `<term>` and the + - and || that follow it. It is a `<common value
    /// expression>` of no multiset operator.
    pub(super) fn sum(&mut self) -> Result<ValueExpression> {
        let left = self.term()?;
        let left = self.additions(left)?;
        self.distances(left)
    }

    /// [X3.135-1986 §5.9] `<term>` ::= `<factor>` | `<term>` * `<factor>` | `<term>` / `<factor>`
    fn term(&mut self) -> Result<ValueExpression> {
        self.nested(|p| {
            let left = p.factor()?;
            p.products(left)
        })
    }

    /// [X3.135-1986 §5.9] `<factor>` ::= \[+ | -\] `<primary>`
    pub(super) fn factor(&mut self) -> Result<ValueExpression> {
        // A sign touching a number is part of that <literal>, not an operator.
        if (self.is_delim(delim::PLUS) || self.is_delim(delim::MINUS)) && !self.sign_attached() {
            return self.signed_factor();
        }
        let primary = self.qualified_primary()?;
        self.factor_rest(primary)
    }

    /// `factor`, with the `<collate clause>` that may follow it.
    fn collated(&mut self, factor: ValueExpression) -> Result<ValueExpression> {
        Ok(match self.collate_clause()? {
            Some(collation) => ValueExpression::Collated(Box::new(factor), collation),
            None => factor,
        })
    }

    /// A `<primary>`, with the `<filter clause>` [ISO/IEC 9075-2:2023
    /// §10.9], OVER and `<interval qualifier>` [ISO/IEC 9075:1992 §6.15]
    /// that may follow it.
    pub(super) fn qualified_primary(&mut self) -> Result<ValueExpression> {
        let at = self.here();
        let primary = self.primary()?;
        self.qualifiers(primary, at)
    }
}
