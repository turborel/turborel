# EXPLAIN

[Contents](README.md)

[EXPLAIN](../sql/statements/explain.md) shows how Turborel would run a
query or a data change, without running it. EXPLAIN ANALYZE runs it, and
counts what each step did. Both are extensions. They tell why a query is
slow, and whether it reads the index meant for it.

The examples are of the tables of [Getting Started](02-getting-started.md),
and of a table of badge reads, three thousand rows of them.

```sql
CREATE TABLE BADGES (ID INTEGER PRIMARY KEY, EMPLOYEE INTEGER, DOOR VARCHAR(10));
INSERT INTO BADGES
  WITH RECURSIVE N (I) AS (VALUES (CAST(1 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 3000)
  SELECT I, MOD(I, 3) + 1, 'door ' || CAST(MOD(I, 40) AS VARCHAR(4)) FROM N;
COMMIT;
```

```
OK
OK
OK
```

## Reading a plan

EXPLAIN gives a row for each line of the plan, in one column, PLAN. The
lines come in four stages, each headed by a comment line.

- `-- bound:` is the query as written, with nothing yet changed.
- `-- rules:` names the rewrite rules that changed it, or says none.
- `-- optimized:` is the plan those rules left.
- `-- physical:` is the plan that runs, with how each table is read and
  how the tables are joined.

```sql
EXPLAIN SELECT DOOR FROM BADGES WHERE ID = 42;
```

```
 PLAN
--------------------------------------------------------------
 -- bound:
 Project BADGES.DOOR
   Filter BADGES.ID = 42
     Scan ANN.BADGES
 -- rules: none
 -- optimized:
 Project BADGES.DOOR
   Filter BADGES.ID = 42
     Scan ANN.BADGES
 -- physical:
 Project BADGES.DOOR
   IndexScan ANN.BADGES using ANN.BADGES.UNIQUE1 [btree]: BADGES.ID = 42  (est. rows=1, cost=20.6)
 -- plan id: aadc338e34ec9f9c
(13 rows)
```

Each line is a step, and the lines indented under it are its inputs. A
step of the physical plan gives the rows it estimates, and its cost, in
parentheses. The cost is the planner's own measure of the work, to
compare one plan with another, and is no time. Here BADGES is read by
the index of its primary key, which finds the one row.

## How the rows are found

A condition on a column no index keeps reads the table whole, and
judges each row. Once an index keeps the column, the planner reads it
instead, if that costs less.

```sql
EXPLAIN SELECT ID FROM BADGES WHERE DOOR = 'door 7';
COMMIT;
CREATE INDEX BADGES_DOOR ON BADGES (DOOR);
EXPLAIN SELECT ID FROM BADGES WHERE DOOR = 'door 7';
```

```
 PLAN
--------------------------------------------------
 -- bound:
 Project BADGES.ID
   Filter BADGES.DOOR = 'door 7'
     Scan ANN.BADGES
 -- rules: none
 -- optimized:
 Project BADGES.ID
   Filter BADGES.DOOR = 'door 7'
     Scan ANN.BADGES
 -- physical:
 Project BADGES.ID
   Filter BADGES.DOOR = 'door 7'  (est. rows=75)
     SeqScan ANN.BADGES  (rows=3000, cost=2800.0)
 -- plan id: cc66bc94335d222b
(14 rows)
OK
OK
 PLAN
--------------------------------------------------------------
 -- bound:
 Project BADGES.ID
   Filter BADGES.DOOR = 'door 7'
     Scan ANN.BADGES
 -- rules: none
 -- optimized:
 Project BADGES.ID
   Filter BADGES.DOOR = 'door 7'
     Scan ANN.BADGES
 -- physical:
 Project BADGES.ID
   IndexScan ANN.BADGES using BADGES_DOOR [btree]: BADGES.DOOR = 'door 7'  (est. rows=75, cost=657.0)
 -- plan id: f126c7cad3572189
(13 rows)
```

The estimates come from statistics of each table, which Turborel
gathers in the background as a table changes
([Table and index statistics](../operator/11-monitoring.md#table-and-index-statistics)).
A plan may be poor for a while after a large change, until they are
gathered again.

## Joins

A join's line names how it joins, as a hash join, a merge join or a
nested loop that probes an index, and the condition it joins by.

```sql
EXPLAIN SELECT E.NAME, B.DOOR FROM EMPLOYEES E JOIN BADGES B ON B.EMPLOYEE = E.ID
  WHERE E.DEPT = 'OPS';
```

```
 PLAN
------------------------------------------------------
 -- bound:
 Project E.NAME, B.DOOR
   Filter E.DEPT = 'OPS'
     Filter B.EMPLOYEE = E.ID
       Product
         Scan ANN.EMPLOYEES
         Scan ANN.BADGES
 -- rules: merge_filters, push_filter_into_product
 -- optimized:
 Project E.NAME, B.DOOR
   Filter B.EMPLOYEE = E.ID
     Product
       Filter E.DEPT = 'OPS'
         Scan ANN.EMPLOYEES
       Scan ANN.BADGES
 -- physical:
 Project E.NAME, B.DOOR
   HashJoin B.EMPLOYEE = E.ID
     SeqScan ANN.BADGES  (rows=3000, cost=2800.0)
     Project EMPLOYEES.ID, EMPLOYEES.NAME, NULL, NULL
       Filter E.DEPT = 'OPS'  (est. rows=1)
         SeqScan ANN.EMPLOYEES  (rows=3, cost=2.9)
 -- plan id: 10d1037ea9b7919b
(23 rows)
```

The rules moved the condition on DEPT down to EMPLOYEES, below the
join. The physical plan then joins the two by a hash join on the join's
condition. Three tables or more are joined in the order the planner finds
cheapest, which the top join notes
([EXPLAIN](../sql/statements/explain.md)).

## EXPLAIN ANALYZE

EXPLAIN ANALYZE runs the query, reads all its rows, and drops them. It
shows the physical plan, each step followed by what it did. `actual
rows` is the rows it gave, and a read of an index adds the entries it
took and the rows it fetched.

```sql
EXPLAIN ANALYZE SELECT COUNT(*) FROM BADGES WHERE DOOR = 'door 7';
```

```
 PLAN
--------------------------------------------------------------
 -- physical:
 Project COUNT(*)  (est. rows=1)  (actual rows=1)
   Aggregate group by [] computing [COUNT(*)]  (est. rows=1)  (actual rows=1)
     IndexScan ANN.BADGES using BADGES_DOOR [btree]: BADGES.DOOR = 'door 7'  (est. rows=75, cost=657.0)  (actual rows=75, entries=75, leaf pages=1, fetched=75)
 -- ran: 1 row
(5 rows)
```

An estimate far from the actual rows is where a plan goes wrong. Each
step's time is shown too, unless the database's clock stands still, as
it does for these examples.

A query on a member of a replica group may have parts of it read on the
other members as well, when its session asks it
([Spreading Queries](../operator/13-spreading.md)). EXPLAIN shows over
how many members such a part may spread, and EXPLAIN ANALYZE how many of
its morsels they gave. Its rows are the same wherever it is read.

## A data change

EXPLAIN of an INSERT, UPDATE, DELETE or MERGE shows what the change
would do and changes nothing. It names the rows it would read, the
indexes it would write, and the triggers and referential actions it
would set off.

```sql
EXPLAIN UPDATE BADGES SET DOOR = 'door 0' WHERE ID = 9;
```

```
 PLAN
--------------------------------------------------------------
 -- physical:
 Update ANN.BADGES
   IndexScan ANN.BADGES using ANN.BADGES.UNIQUE1 [btree]: BADGES.ID = 9  (est. rows=1, cost=20.6)
 -- maintains: BADGES_DOOR [btree]
 -- point path: one read of ANN.BADGES.UNIQUE1 when prepared or in a procedure, its row written straight in a procedure
(5 rows)
```

EXPLAIN ANALYZE of a data change makes the change, in the session's
transaction, so ROLLBACK undoes it.

```sql
EXPLAIN ANALYZE DELETE FROM BADGES WHERE EMPLOYEE = 3;
ROLLBACK;
SELECT COUNT(*) FROM BADGES;
```

```
 PLAN
--------------------------------------------------------------
 -- physical:
 Delete from ANN.BADGES  (actual rows changed=1000)
   Filter BADGES.EMPLOYEE = 3  (est. rows=1000)  (actual rows=1000)
     SeqScan ANN.BADGES  (rows=3000, cost=3000.0)  (actual rows=3000, leaf pages=19)
 -- ran: 1000 rows changed
(5 rows)
OK

----------------------
                 3000
(1 row)
```

## Errors

EXPLAIN binds what it is given as running it would. So it gives the
errors binding gives, of a table, a column or a privilege. EXPLAIN
ANALYZE gives any error running gives too.

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | The query or change names a table, column or cursor that is not there, or is otherwise not valid |
| 42000 | -104 | The user lacks a privilege the query or change needs |

## Standard

EXPLAIN is an extension. The standards leave it to each implementation
how a statement is run.

## See also

- [EXPLAIN](../sql/statements/explain.md), the statement whole, with
  every kind of line a plan may have
- [Indexes and Storage Engines](12-indexes-and-engines.md)
- [Settings](../operator/04-settings.md), for the settings of the
  planner and the executor
- [From Text to Plan](../internals/03-statements.md) and
  [Execution](../internals/04-execution.md), in Volume VI, for how a
  plan is made and run

Previous, [Indexes and Storage Engines](12-indexes-and-engines.md). Next, [Routines](14-routines.md).
