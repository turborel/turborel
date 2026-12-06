# 3. From Text to Plan

A statement reaches Turborel as text and leaves the planner as a tree of
operators the executor can run. This chapter follows it through the
forms it takes on the way. It says what each step may decide and what it
must leave alone, where the planner's numbers come from, how row and
column tables come to be read differently, and how a prepared statement
keeps its plan.

## 3.1 Four forms, one snapshot

EXPLAIN shows the work of each step under a heading of its own.

```text
text  --lex, parse-->  syntax tree
      --bind, against the definitions-->           plan as bound   -- bound:
      --rewrite rules, to a fixed point-->         plan rewritten  -- rules:, -- optimized:
      --physical planner, costs from the engines,
        then the parallel pass and predicate transfer-->    plan   -- physical:
```

Every step reads the definitions from the snapshot the statement took as
it began (D27). Binding and planning hold no lock on the catalog, so a
schema change and a query never wait for each other, and nothing a step
reads changes under it. A statement run directly is lexed once, and the
one list of tokens serves both the parser and the normalized text the
database keeps of its statements. A prepared statement keeps its tree
and its bound plan and starts each execution further along (3.10).

## 3.2 One language

Turborel reads SQL-86, SQL-92 and SQL:2023 as one language. Where they
differ the newer text wins (D32). There is one lexer, one parser and one
binder, and no dialect switch to choose between them.

The lexer takes SQL-92's identifiers and key words, every key word
reserved. The parser is recursive descent, one method for each
production of the grammar and named after it, and the syntax tree has a
type for each production, so a reader goes from the standard's text to
the code by name. The grammar's one real ambiguity, a parenthesis that
may open a predicate or a whole condition, is settled by trying the
predicate first and backing up.

Valid SQL that is not implemented fails as unsupported, never as a
syntax error, and a limit the standard does not set fails as the
implementation's (D18). A syntax error names the tokens it found (D24).
The depth of the tree is bounded, so every later walk of it stays within
the stack (R-CF-6), and the parser checks it, since it alone sees the
tree grow. A view or a routine body is text of its own, bound within the
statement that names it, so the binder counts how many it is within and
bounds that too, views and routine bodies together (D1473).

No hint chooses a join order or an access path of an SQL query. A
comment of hints at the head of a statement carries one hint, a wait for
embeddings to be written, and an unknown hint is a comment (D105). The
approximate search's choices are syntax after its fetch clause (D94). A
graph pattern's OPTIONS may name where a search starts, which way it
walks, the adjacency index it follows and its path algorithm, as the
graph standard provides, and none of them changes a result (D147, D152).
Where the planner chooses badly, the fix belongs in the planner.

Other languages enter as SQL. A GQL request is translated clause by
clause, its MATCH a GRAPH_TABLE (D144). A JSON path and an XQuery
expression are parsed once, apart from SQL, and run as values inside it
(D84, D106). One binder, one set of rules and one planner serve every
language the database reads.

## 3.3 Binding

The binder applies the Syntax Rules that need the catalog. Names exist,
references are unambiguous, types are comparable, privileges are held,
a grouped query reads only what its grouping determines, and the
operands of a set operation correspond. It binds as an authorization
identifier, a role, a default schema, a collation and an instant, all
the session's, or within a view the view's owner's.

It then builds the plan exactly as the General Rules describe it, with
no optimization. FROM is the product of its tables, then WHERE, GROUP
BY, HAVING, the select list, DISTINCT, the set operations and ORDER BY.
The plan as bound is the reference whose rows and errors every later
plan must equal, and each step after it is a separate equivalence that
can be checked alone.

Three shapes of the bound plan matter later.

- There is no inner join node. An inner or cross join is a filter over
  the product of its operands, as the standard defines it, so the rules
  and the join planner take apart one shape whatever syntax wrote it.
  Outer joins keep a node of their own.
- A view is never materialized. Its query is bound where it is named,
  as its owner, into the plan naming it, so the rules see through it.
- A reference to an enclosing query's column is a slot, and the
  subquery keeps the expression of the outer rows that fills it.

The logical plan is relational algebra over bound expressions. Its
columns are positions, and it knows nothing of storage. No node says
which engine holds a table or which index might serve it. That lets the
rules be written once for every engine, plug-in engines included.

## 3.4 What a rewrite may do

The General Rules define results, not plans, so any plan that gives the
same rows is the optimizer's to choose (D35). Errors follow ISO/IEC
9075:1992 §3.3.4.4. A part of a condition whose evaluation is not needed
to decide its result is inessential, and whether its error is raised is
implementation-dependent (D15). A conjunct of WHERE, HAVING or ON is
inessential on a row another conjunct is false of, and on a row an index
or a pruned partition never reads. So a conjunct that can raise is
pushed down, ranked, probed beside and joined on as any other. Every row
the statement returns or changes still has each conjunct evaluated, so
an error of such a row is always raised. When several rows would raise,
any one may come first.

Some evaluations stay whole. Constant folding leaves a division by zero
alone. The SELECT list, CHECK constraints, generated columns and a
trigger's WHEN are evaluated of each row they cover, a view's SELECT
list too, so no filter goes below a projection that can raise. A FETCH FIRST over an input that
can raise still reads it whole, INTERSECT and EXCEPT keep a filter that
can raise above them, and a mark join or a scalar subquery is unnested
only where its subquery raises nothing, the declared types often proving
it. A filter over another of a second search condition, a HAVING pushed
over the WHERE or a query's WHERE over a view's, is not merged with it
while it can raise, as it is not evaluated at all of the rows the lower
one removes. EXISTS stops at its first row and a scalar subquery at its second.

## 3.5 Rewrite rules

The optimizer is a list of rules. A rule looks at one node whose inputs
are already rewritten and gives back an equivalent plan or nothing. Its
contract, `Rule`, asks for the same rows, columns and errors, and every
leaf still a table, a system table or a list of values. A rule reads the
snapshot, changes nothing and never calls back into the database
(R-ERR-4). Each rule has a setting of its own, OPTIMIZER and its name,
that a session may turn off (D35, D36). Every rewrite can be compared
with the plan without it, and a rule that misbehaves can be set aside.

The driver walks the plan from the leaves up. When a rule rewrites a
node, the rules are tried there again before the walk goes on, and every
rewrite spends one of a budget that grows with the plan, so rules that
would undo each other stop (D371). Late rules run once the others have
reached their fixed point, and the others do not run again, since a late
rule makes a shape they would read less of (D1201). EXPLAIN names each
rule that fired, in order. The families are named here, and the list is
the optimizer's to grow.

- Subqueries. A deterministic SQL function that returns one value is
  inlined (D316), and subqueries become joins (3.6).
- Moving filters. A filter moves through projections, DISTINCT, set
  operations and a window's partitions, into a product's or an outer
  join's operands, and from HAVING into WHERE, wherever it sees the same
  rows (D374). An equality repeated in each operand of an OR is taken
  out of it, so an OR that joins two tables becomes a join (D35). Two
  columns held equal to one value are held equal to each other, so a
  join can probe a key by both (D404).
- Removing work. A join that gives each row of the other operand once,
  and that nothing above reads, is removed (D375). Under MIN and MAX
  alone such a join is a semi join (D542). DISTINCT set functions become
  two groupings (D340). A grouping over a LEFT join groups the right
  operand first (D1112).
- Late rules. A grouping column the others determine is carried, not
  grouped by (D1201), and one computed of them is computed after the
  grouping (D1305). Under FETCH FIRST, expressions that cannot raise are
  computed of the rows kept alone (D1306).

Rules are plug-ins at two tiers. A program that embeds Turborel adds
a `Rule` in its own process. An extension's rule runs in a process of
its own, on the plan as bound or on the plan the built-in rules leave
(D275, D276). It is sent the plan in a form of its own, and the form it
sends back is checked whole. A rule that fails, runs too long or gives a
plan that is not valid is skipped for the statement, its passes undone,
and the statement completes with a warning (D277). A rule is an
optimization, so its failure must fail nothing.

Rules never see costs, which keeps every rule true for every engine and
rules out a search by cost among rewrites.

## 3.6 Subqueries

A correlated subquery is, in the standard's words, effectively executed
for each row its predicate is applied to. The rules make it an ordinary
join, computed once, wherever that keeps its rows and errors.

Tests of existence that are conjuncts of WHERE or HAVING come first
(D541). EXISTS and IN become a semi join, which keeps each left row once
at its first match, and NOT EXISTS and NOT IN an antijoin. NOT IN keeps
its meaning with nulls, as the antijoin on the comparison not being
false. Both are join kinds of their own, reordered with the others
(D540). An existence test anywhere else, under OR or NOT or in a select
list, becomes a mark join, which gives each left row once with a mark
true, false or unknown (D640, D641), after Neumann, Leis and Kemper,
"The Complete Story of Joins (in HyPer)" (2017).

The rest is unnested by the dependent join of Neumann and Kemper,
"Unnesting Arbitrary Queries" (2015), and Neumann, "Improving Unnesting
of Complex Queries" (2025) (D310). Where every correlation is an
equality and nothing in the subquery can raise, the equalities are
pulled up (D314). Otherwise the distinct bindings of the outer rows, the
domain, are joined into the subquery and pushed down it operator by
operator until they meet a part that reads no outer reference (D312).
A node's subqueries are unnested one at a time, and the domain of each
after the first is made of the node's own rows, read through the joins
the earlier ones became, so each adds one copy of those rows to the
plan (D2840).

```text
Filter S.PAY > (AVG of T where T.DEPT = S.DEPT)
  Scan S
becomes
Filter S.PAY > avg
  LeftJoin on S.DEPT = d.DEPT
    Scan S
    Aggregate avg by d.DEPT
      Join (domain d of S.DEPT) with Scan T on T.DEPT = d.DEPT
```

The outer rows are joined, LEFT, with one counted row for each binding
(D313). A scalar subquery of two rows still fails, where the subquery
stood. A binding with no rows reads nulls, and its COUNT is still zero.
A subquery that a CASE may leave unevaluated is unnested only if nothing
in it can raise (D311). One with side effects, a function that is not
deterministic, a sequence's next value, UNIQUE or MATCH stays nested
(D318).

A subquery left nested is run by the executor once for each distinct set
of outer values. Each run is planned with its values as constants, and
a plan with slots is learned once runs agree (D675). After
EXECUTOR.DECORRELATE_AFTER_RUNS runs it is run once without its
correlated equalities and its rows kept by their values (D790). Some
planning therefore happens while a statement runs. A lateral derived
table's query of pure scans, filters, sorts, limits and plain groupings
is instead planned once with a slot for each outer reference, and run
with each row's values on the threads of a part (D1605, 4.5).

A scalar subquery that reads nothing of the query's rows, and whose
plan is not one row at most by its shape, as a row read by its key is
not, stays where it stood. Selinger et al., "Access Path Selection in a
Relational Database Management System" (1979, §6), evaluate such a
subquery once, before the query around it, and take its value as though
the statement had been written with it. So a key column compared with
one, or with a sum or difference of one, is bounded by it as by a
parameter (D4110). The planner places a null where its value goes in
the probe, notes the expression on the scan, and estimates the range as
one bounded by parameters (D4112). The scan evaluates the expression
once as it opens and places its value, and a null value reads no row
(D4111). Such a scan is not cut among threads, shipped to a member or
run as a point read (D4113). A WHERE whose only errors are such a
constant's merges with a join's ON below it, so its bounds reach the
scan (D4114).

## 3.7 Where the numbers come from

The physical planner assumes nothing about storage. Every number it
uses comes from a contract or a setting (D35).

```text
question                        answered by
rows a condition keeps          the engine's Statistics, an Index's estimate, defaults
cost of reading a table         the TableStorage, scaled by the share it reads
cost of a row fetched by id     the TableStorage, by where its pages are found
probes an index can answer      the IndexMethod's declarations
everything else                 the cost model's weights, each a setting
```

The unit is a row read in sequence. A fetch is priced by where its page
is likely to be, in the buffer pool, the system's cache or the disk, as
the engine judges it (D35), so a warm database and a cold one may plan a
query differently.

One estimator gives every node its rows, and every part of the planner
asks it (D370). It follows each column down to the base table it comes
from, so a filter above a join is estimated by its table's statistics.
Joins are estimated from distinct values by classes of equalities, each
implied equality counted once, so every order of a set of tables gives
it the same rows (D302, D384). A spatial probe is priced by its
column's grid of envelopes, its vertices and its clustering, and a
filter over a probe that decides its call keeps a share of the probe's
rows (D137). Every estimate is capped by what the
statistics prove (D385), and none is zero while its input has a row,
after Leis and others, "How Good Are Query Optimizers, Really?" (2015).
Two parts of the planner never cost one plan at two cardinalities.

Statistics are advice from the engine, every answer optional. A column
keeps its common values and a histogram of the rest, read with the
changes since its pass (D381), and a table keeps a sample on which
correlated conditions are judged (D382). Gathering is maintenance,
done by the background statistics pass once a plan has read them
since the last one (D473, 6.8) and bounded by
the sample (D31). The row store saves them at each checkpoint, so a
reopened database plans by them at once (D1093). A table opened with
none saved gathers them on the first asking plan's thread, plans asking
meanwhile waiting for that one pass (D1092, D1158). While the
maintenance runs on threads of its own, a table made does so too once
rows are committed to it, so the plans made just after it is filled do
not turn on whether the background pass came first (D3200). A plan
that finds a table's statistics outgrown, its changes past the rows of
its last pass, makes that pass itself unless one is running, and the
maintenance then leaves it to the plans (D3202). A plan finding one
running plans by the statistics it has. No other plan waits, and a
cached plan asks for no pass. A pass that found no row is not read of
a table holding rows, as it would have every filter keep none (D3201).

A statement plans through one view of its statistics. A table's
statistics, rows and index counts are asked once and kept for every step
of the planning, the rules and the later passes included (D1089). A test
may give the planner row counts in place of its estimates (D377).

## 3.8 Paths and joins

For each table read, the planner prices a scan and each index that can
answer a conjunct, an unordered path paying for any sort (D651). A probe
that fixes every column of a unique index finds one row at most and is
taken without pricing more (D35). An index method declares which
comparisons and calls it answers and whether it gives key order, and the
planner reads nothing else of it (D34). An approximate method may miss
rows but never returns a wrong one, and a condition's share decides
whether its rows are found first, filtered as the index searches or
filtered after (D94).

Orders are carried down, after Selinger and others (1979). A wanted
order passes through the operators that keep it, so a read in that order
may save the sort (D309). A grouping is streamed over rows already in
its keys' order where that costs less than hashing (D550).

A chain of three or more relations is ordered by dynamic programming
over its connected subsets, bushy trees included, and no product is
planned where a condition joins two sets (D300). It is DPccp of a graph
of simple edges and DPhyp of a hypergraph, after Moerkotte and Neumann
(2006, 2008). The search adapts to the graph, after Neumann and Radke
(2018), and every rung plans the whole chain, so it never fails for size
(D304, D305).

```text
small graph                      exact DP
larger, simple inner edges       linearized DP over an IKKBZ order
larger still, or hypergraph      GOO-DP, its costliest subtrees by DP again
then  keep the written order unless cheaper by PLANNER.REORDER_GAIN
```

Outer, semi and antijoins move only where the conflict rules of
Moerkotte, Fender and Eich (2013) allow, so every valid order is searched
and no invalid one (D301, D540). A conjunct that can raise is placed as
any other (D300, 3.4).

Each pair is joined by the method chosen with its order, a hash join, an
index nested loop, a merge join on an order a side already has, or a
nested loop (D303). A comparison by order is a range join (D580), and an
equality of expressions a hash join on keys computed once a row (D1086).
Between a hash join and an index nested loop the planner does not trust
the estimate alone. An index join's cost grows with its left rows far
faster than a hash join's, so the planner takes the method of least
worst regret between the estimate and a pessimistic count, after Chu,
Halpern and Seshadri (1999) and Babcock and Chaudhuri (2005) (D386).

The plan found replaces the FROM clause's own only if cheaper by the
gain (D307). A query its author ordered well keeps its order, and an
estimate must be wrong by more than the gain to reorder it. EXPLAIN
notes the order and the algorithm on the top join (D306).

Two passes follow over the whole plan. One marks the parts worth running
on several threads, by their tables' rows (D291). The other plans
predicate transfer over chains of hash joins, reading the chain's tables
first, each filtered by Bloom filters of keys read before it, along a
tree rooted at the largest table and back (D665, D666), after Yang and
others (2024) and Zhao and others (2025). A chain gets it only where it
pays. A row a filter drops joins no row, so a condition that can raise
need not see it (3.4). The executor runs them as 4.5 and 4.3 tell.

## 3.9 Row and column tables in the plan

The planner never asks which engine holds a table. The built-in engines
plan differently only because their `TableStorage` answers differently
(D31).

- A scan of few columns costs far less of a column table's frozen rows
  than of a row table.
- A scan told its conditions reads a share of the rows, known from the
  row store's zones or the column store's frozen chunks.
- A fetch by id costs more by the share of rows frozen, a frozen row
  being read a page per column, so index paths lose sooner.
- A column table kept in an order gives its rows in it, and a sort may
  be dropped (D550).
- A bare count, and MIN and MAX of a column table, are answered from
  what storage keeps, and EXPLAIN says so (D351, D1181).
- A scan of a column table read by batch stays on one thread, since it
  outruns workers that make rows, while a grouping, a join or a top-N
  over it runs in parallel (D291, D358, D1241).

Both built-in engines sample whole rows for their statistics. The
`Statistics` contract would let an engine answer from its layout, and
the built-in column store does not. A plug-in engine is priced by the
defaults until it answers more. Every optional method of the contract
has a correct default, so an engine is never planned wrongly, only less
well.

## 3.10 Prepared statements

A prepared statement keeps its tree and its bound plan, each parameter a
slot (D45). Each execution fills the slots and then rewrites and plans,
so its paths follow its values and the statistics of the moment. Most
executions would make the same plan, so the statement learns whether
its plan can be kept.

```text
probe of a whole unique key -> plan with slots made once, filled each time
any other query             -> plan with the values, run it,
                               and plan again with slots, paths by the values
  same shape several times  -> keep the plan with slots
  shapes keep changing      -> stop learning, plan each time
  a table read grows or shrinks past its statistics -> learn again
```

A kept probe of a whole unique key runs as one read of its index, past
the executor's operators (D752, 4.8). A kept plan holds while the
definitions, the catalog and the session's identity, role, schema, zone
and settings are those it is planned under. When any changes the statement
is bound again, so a privilege revoked is missing at the next execution
(D45). A binding that reads a value, such as the current date, is never
kept.

A plan kept from the first execution would be slow for skewed values,
and a plan made each time paid for every time. Learning pays twice for a
few executions and then not at all.

## See also

- Decisions D15, D18, D24, D27, D31, D32, D34, D35, D36, D45, D84, D94,
  D105, D106, D137, D144, D147, D152, D275 to D277, D291, D300 to D307, D309
  to D314, D316, D318, D340, D351, D358, D370, D371, D373 to D375, D377,
  D381, D382, D384, D385, D386, D404, D473, D540 to D542, D550, D580,
  D640, D641, D651, D665, D666, D675, D752, D790, D1086, D1089, D1092,
  D1093, D1112, D1158, D1181, D1201, D1241, D1305, D1306, D1473, D2840,
  D3200 to D3202, and
  the rules R-CF-6 and R-ERR-4.
- The contracts `Rule`, `TableStorage`, `Statistics`, `Index`,
  `IndexMethod` and `Catalog`.
- The modules `src/lexer`, `src/parser`, `src/ast`, `src/binder`,
  `src/params`, `src/logical`, `src/optimizer`, `src/physical`,
  `src/stats` and `src/db/prepared`.
- Query Expressions and EXPLAIN in the SQL Reference Manual, and
  Optimizer Rules and Statistics in the Client Reference.
- Chapter 2 for the rule of errors, chapter 4 for running the plan, 5.2
  for the snapshot of the definitions, and chapter 6 for engines and
  index methods.

Previous, [What the Design Keeps](02-invariants.md). Next, [Execution](04-execution.md).
