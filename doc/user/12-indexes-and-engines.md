# Indexes and Storage Engines

[Contents](README.md)

An index finds a table's rows by the values of some of its columns,
without reading the table whole. A storage engine keeps a table's rows.
Neither changes what a query gives, only how fast it gives it. Both are
extensions, as the standards leave it to each implementation how rows
are kept and found.

The examples are of the tables of [Getting Started](02-getting-started.md).

## Making an index

[CREATE INDEX](../sql/statements/create-index.md) makes an index on
columns of a base table. It runs apart from any transaction, so no
ROLLBACK undoes it, and it is refused while the session has one open.
Any statement, a query among them, begins a transaction, and so each
example below that makes or drops an index begins with COMMIT.

```sql
COMMIT;
CREATE INDEX EMPLOYEES_DEPT ON EMPLOYEES (DEPT);
SELECT NAME FROM EMPLOYEES WHERE DEPT = 'OPS';
```

```
OK
OK
 NAME
--------------------------------
 Edsger
(1 row)
```

The index is kept up to date with each change of the table from then
on. Its name is of the database, not of a schema, so no two indexes
have one name.

A large table's index is built on several threads at once, the
database's workers, as a query reading many rows is read. The index is
the same on any number of threads, but for the links of an approximate
vector index's graph, whose inserts may meet in another order.
EXECUTOR.DEGREE, as the session sets it, bounds the threads, and 1 builds
it on the session's thread alone.

```sql
COMMIT;
SET EXECUTOR.DEGREE = 2;
CREATE INDEX EMPLOYEES_DEPT_NAME ON EMPLOYEES (DEPT, NAME);
SET EXECUTOR.DEGREE TO DEFAULT;
DROP INDEX EMPLOYEES_DEPT_NAME;
```

```
OK
OK
OK
OK
OK
```

A query names no index. The planner reads one when it costs less than
reading the table, as for a comparison of its columns with a constant,
a range, BETWEEN, an IN list or a LIKE pattern that begins with
characters. [EXPLAIN](13-explain.md) shows which the planner chose.

## Index methods

An index is kept by an index method, which USING names. `btree`, the
default, keeps the keys in order, so it answers ranges and gives an
ORDER BY of its columns its order. `hash` answers equalities and IN
lists alone.

```sql
COMMIT;
CREATE INDEX EMPLOYEES_NAME ON EMPLOYEES (NAME) USING HASH;
SELECT INDEX_NAME, METHOD_NAME, COLUMN_NAMES FROM INFORMATION_SCHEMA.INDEXES
    WHERE TABLE_NAME = 'EMPLOYEES' ORDER BY INDEX_NAME;
```

```
OK
OK
 INDEX_NAME                                                   | METHOD_NAME                                                  | COLUMN_NAMES
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 ANN.EMPLOYEES.UNIQUE1                                        | btree                                                        | ID
 EMPLOYEES_DEPT                                               | btree                                                        | DEPT
 EMPLOYEES_NAME                                               | hash                                                         | NAME
(3 rows)
```

A PRIMARY KEY or UNIQUE constraint makes an index of its own, named
for the constraint, as `ANN.EMPLOYEES.UNIQUE1` is. CREATE INDEX makes no
unique index, and a constraint is the way to have one.

The other methods serve the specialized data models. `rtree` keeps
points, rectangles and shapes on a map, `fulltext` the words of a text,
`json` the paths and values of JSON documents, and the XML methods the
nodes of XML values. Graphs and vectors have indexes of their own. Each
has its guide in [Specialized Data](../data/README.md), and a plug-in
may add a method too.

## Indexes of expressions

A key part may be an expression of the table's columns, in parentheses.
The planner reads such an index for a query's expression written the
same way.

```sql
COMMIT;
CREATE INDEX EMPLOYEES_UPPER ON EMPLOYEES ((UPPER(NAME)));
SELECT ID FROM EMPLOYEES WHERE UPPER(NAME) = 'GRACE';
```

```
OK
OK
           ID
--------------
            2
(1 row)
```

An expression is taken only if it can raise no error of any row and
gives the same value of a row each time, so an index never hides an
error a reading of the whole table would raise. `(SALARY / 12)` is
taken, as its quotient always fits, but `(SALARY / ID)` is refused, as
its divisor may be zero.

```sql
COMMIT;
CREATE INDEX EMPLOYEES_RATE ON EMPLOYEES ((SALARY / ID));
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): the key part (SALARY / ID) of index EMPLOYEES_RATE: (SALARY / ID) can raise an error or is not deterministic, so it is no key part of an index (at character 42)
```

## Changing and dropping an index

[ALTER INDEX](../sql/statements/alter-index.md) sets the options a
method declares, and [DROP INDEX](../sql/statements/drop-index.md) drops
an index. A query finds its rows by other means once it is gone.

```sql
COMMIT;
DROP INDEX EMPLOYEES_UPPER;
DROP INDEX EMPLOYEES_NAME;
```

```
OK
OK
OK
```

## Storage engines

The engine that keeps a table's rows is named by USING in
[CREATE TABLE](../sql/statements/create-table.md#storage-extension), or
else by the database's setting TABLES.ENGINE. Turborel has two built in.

- The row store, `rowstore`, the default, keeps each row's values
  together. It suits a table whose rows are mostly fetched by key, and
  changed.
- The column store, `columnstore`, keeps each column's values together,
  once committed rows are frozen into groups. It suits a table that is
  read in bulk, a few columns at a time.

A table of either takes every statement, keeps every constraint and
gives the same rows. Its transactions, its log and its recovery are the
same too.

```sql
CREATE TABLE VISITS (ID INTEGER PRIMARY KEY, EMPLOYEE INTEGER, ROOM CHAR(4), MINUTES INTEGER)
    USING COLUMNSTORE WITH (COLUMNSTORE.ORDER = 'ROOM');
INSERT INTO VISITS VALUES (1, 1, 'A101', 30), (2, 2, 'B202', 45), (3, 1, 'B202', 15);
COMMIT;
SELECT ROOM, SUM(MINUTES) AS MINUTES FROM VISITS GROUP BY ROOM ORDER BY ROOM;
SELECT TABLE_NAME, ENGINE_NAME, OPTION_NAME, OPTION_VALUE FROM INFORMATION_SCHEMA.TABLE_OPTIONS
    WHERE TABLE_NAME = 'VISITS' AND VALUE_SOURCE = 'TABLE';
```

```
OK
OK
OK
 ROOM |                                  MINUTES
------+------------------------------------------
 A101 |                                       30
 B202 |                                       60
(2 rows)
 TABLE_NAME                                                   | ENGINE_NAME                                                  | OPTION_NAME                                                  | OPTION_VALUE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 VISITS                                                       | columnstore                                                  | COLUMNSTORE.ORDER                                            | ROOM
(1 row)
```

WITH sets the engine's options for the table, and
INFORMATION_SCHEMA.TABLE_OPTIONS shows them.
[Appendix G](../appendix/g-table-options.md) lists the options of both
engines. COLUMNSTORE.ORDER above sorts each group of the rows by ROOM as
it is frozen, so a condition on ROOM skips more of them.

[ALTER TABLE](../sql/statements/alter-table.md) ... SET changes an
option, and ALTER TABLE ... USING moves a table's rows to another
engine.

```sql
ALTER TABLE VISITS USING ROWSTORE;
SELECT ENGINE_NAME FROM INFORMATION_SCHEMA.TABLE_OPTIONS
    WHERE TABLE_NAME = 'VISITS' AND OPTION_NAME = 'OUT_OF_LINE';
```

```
OK
 ENGINE_NAME
--------------------------------------------------------------
 rowstore
(1 row)
```

A temporary table names no engine ([Temporary Tables](09-temporary-tables.md)).
A plug-in may add an engine, which a table names by USING as it names
a built-in one ([Plug-ins](../client/07-plugins.md)).

## Errors

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | CREATE INDEX, ALTER INDEX or DROP INDEX runs with a transaction open |
| 42000 | -103 | The index's name is taken, a column, method or option is not there, a key's expression can raise an error, or an engine takes no such option or value |
| 42000 | -104 | The user does not own the table's schema |

## Standard

Indexes and storage engines are extensions. SQL-86, SQL-92 and SQL:2023
leave it to each implementation how rows are kept and found.

## See also

- [CREATE INDEX](../sql/statements/create-index.md),
  [ALTER INDEX](../sql/statements/alter-index.md),
  [DROP INDEX](../sql/statements/drop-index.md),
  [CREATE TABLE](../sql/statements/create-table.md) and
  [ALTER TABLE](../sql/statements/alter-table.md)
- [Appendix G](../appendix/g-table-options.md), the options of a table
- [Specialized Data](../data/README.md), for the indexes of each data
  model
- [Tables and Indexes](../internals/06-tables.md), in Volume VI, for how
  engines and index methods are built

Previous, [Debugging Routines](11-debugging.md). Next, [EXPLAIN](13-explain.md).
