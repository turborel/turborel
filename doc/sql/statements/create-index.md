# CREATE INDEX

[Statements](README.md)

## NAME

CREATE INDEX: define an index on a table *(extension)*

## SYNOPSIS

```
<create index statement> ::=
    CREATE INDEX <index name> ON <table name>
    ( <key part> [ { , <key part> }... ] )
    [ USING <method name> ]
    [ WITH ( <index option> [ { , <index option> }... ] ) ]

<key part> ::= <column name> | ( <value expression> )

<index option> ::= <option name> = { <option value> | DEFAULT }
```

## DESCRIPTION

CREATE INDEX makes an index on columns of a base table, kept by an index
method. The methods are these:

| Method | What it keeps |
|---|---|
| `btree` | a B-link tree, the default |
| `hash` | a linear hash table |
| `rtree` | a spatial tree over coordinate columns or fixed-SRID geometries |
| `fulltext` | an inverted index of a text column's words |
| `json` | an inverted index of a column's JSON documents' paths and values |
| `xml_path`, `xml_value`, `xml_property`, `xml_primary` | an XML column's paths and values |
| `adjacency` | the edges of an edge table, kept by their endpoints, for following a graph |
| `labels` | an element table's rows, numbered for a graph's label tests |
| `reachability` | which vertices an edge table's edges lead to, for pruning a graph's searches |

A plug-in may register a method too.

The planner uses an index when its cost says the index is the cheaper
way to find a query's rows. It is read for comparisons of its columns
with constants in a WHERE clause, BETWEEN, IN lists of constants, ORs of
these of one column, and LIKE patterns that begin with characters. A
`hash` index is read for equalities and IN lists alone. A `btree` index
read for an ORDER BY of its columns, or for ranges of them an OR or an
IN list names, gives the rows in its order, so they are not sorted
again.

A join whose condition equates an indexed column with a column of the
other table may look up each row of the other table in the index, when
they are few, rather than read the indexed table whole. That is so of
an inner join, and of a LEFT outer join whose right table is the
indexed one.

A part of a WHERE clause, or of an ON clause, that can raise an error,
as a division can, does not keep the index from being chosen. The part
is evaluated on every row the statement returns or changes, so its
error of such a row is always raised. A row the index leaves out is one
another part is not true of, and an error the part would raise of it
may not be raised. An index changes no result of rows that raise
nothing, only how fast it comes.

A plug-in method may also support a filter such as `WHERE f(column, ?)`.
The registered function takes two arguments, returns BOOLEAN or null and
uses an indexed column in either argument position. The other argument
is a constant or parameter. The method declares which functions it
supports, and the planner chooses a lookup by cost, as it does for a
comparison.

The index may return extra rows, called candidates. The executor fetches
each visible row and checks the full WHERE condition before returning it.
Only functions that promise the same answer for the same inputs, no side
effects, no errors for accepted arguments and null for a null argument
can use this lookup. Another part of the filter may raise an error, and
its error of a row the lookup leaves out may not be raised. This Boolean function contract is
separate from the built-in geometry lookup described below. See
[Indexes for function calls](../../client/06-embedding.md#indexes-for-function-calls)
for a runnable example and the Rust API.

An `rtree` index takes two REAL, FLOAT or DOUBLE PRECISION columns in
(X, Y) order for points, or four in (min X, min Y, max X, max Y) order
for rectangles. Coordinates must be finite, and each minimum must be at
most its maximum. WHERE comparisons can constrain several coordinates
at once, including ranges on both X and Y. The index checks each
comparison against the stored coordinates and provides no SQL key
order. It omits rows with a NULL coordinate, so the planner uses it only
when those rows cannot answer the query. An inner join can probe the
index with coordinate bounds from each row of the other operand. Both
table orders and projections of the indexed table's columns are
considered, and candidate rows still satisfy the complete join
condition.

An `rtree` can also index one `GEOMETRY(srid)` column, by each value's
envelope. It supplies candidates for ST_INTERSECTS and the other
relationships true only of values that meet, for ST_DISTANCE within a
limit, for joins that probe it, and for ST_DISTANCE ordered with FETCH
FIRST, and each candidate is checked by the whole condition. The column
enforces one SRID. See [Spatial Data](../10-spatial.md#the-rtree-index-method)
for its rules and how it is built, and the
[Spatial Guide](../../data/02-spatial.md) for runnable examples.

A `fulltext` index takes one FULLTEXT column, or one character string
column with no collation, and supplies the rows of CONTAINS,
TEXT_MATCHES and the best ranked rows of RANK. Its options are
FULLTEXT.LANGUAGE, FULLTEXT.STOP_WORDS, FULLTEXT.K1, FULLTEXT.B and
FULLTEXT.RANKING. See [Full-Text Search](../08-fulltext.md) for its
rules and the [Full-Text Search Guide](../../data/01-fulltext.md) for
runnable examples.

A `json` index takes one column of JSON documents, a character string
with no collation or of type JSON. It answers JSON_EXISTS, JSON_VALUE
compared equal to a constant or parameter, and JSON_CONTAINS. Each must
be a call of the column whose other arguments are constants or
parameters, and that gives null or false on an error, never ERROR ON
ERROR. It may find more documents than the call holds of, and each row
it finds is checked by the whole WHERE clause. A document that is no
JSON text is found by every lookup, so its error is raised as a scan
raises it.

Its options are JSON.PATHS_ONLY and JSON.MAX_DEPTH. JSON.PATHS_ONLY is
ON or OFF, the default, and ON keeps paths and no values.
JSON.MAX_DEPTH, 0 to 128, the default, is the most member names of a
path it keeps. Changing either makes the index anew
([JSON Guide](../../data/03-json.md#indexing)).

An `xml_path`, `xml_value`, `xml_property` or `xml_primary` index keys
one XML column. It keys each element and attribute of its values by its
path, its value as a string and as a number, and its place in document
order, each method in its own order
([XML indexes](../19-xml.md#xml-indexes),
[Partitioned Tables](../24-partitioning.md)). `xml_primary` keeps each
node's value whole up to 512 octets, so it answers of a row from the
index alone. No comparison of SQL reads it, as XML values are not
comparable. The planner reads it for the paths of XMLEXISTS, XMLQUERY
and XMLTABLE ([Queries an XML index reads
for](../19-xml.md#queries-an-xml-index-reads-for)). A value with more
elements and attributes than it keys, or a name or path longer than the
database's page size holds, is refused as it is written.

An `adjacency` index takes the columns of an edge table's source
endpoint, then those of its destination, then any edge properties it
covers. ADJACENCY.SOURCE_COLUMNS, 1 by default, says how many columns
are the source. ADJACENCY.INCLUDE, 0 by default, says how many of the
last are properties included. The columns between are the destination.
An included column must be NOT NULL. ADJACENCY.DIRECTION is BOTH, the
default, OUT or IN. CREATE ADJACENCY INDEX sets these options, its
DIRECTION FORWARD as OUT and REVERSE as IN, and its INCLUDE as
ADJACENCY.INCLUDE ([CREATE ADJACENCY INDEX](create-adjacency-index.md)). It keeps each edge under its source, under its
destination, or both, so a graph is followed forward, backward, or
either way at the cost of one lookup a step. A row with a null in its
key has no entry. A column with a collation is refused. The planner
reads the index for an equality of the source columns, or of the source
and destination, as a join's lookup too.

Its entries are kept in a B-link tree, with each vertex's count of
edges. Maintenance compacts them into compressed sparse rows in memory,
held of the memory budget and of ADJACENCY.CSR_BYTES, 256 MiB by
default. A lookup reads them, and the tree for a vertex written since,
so it finds what the tree holds. An index whose compacted form would not
fit is read from its tree alone. Changing ADJACENCY.CSR_BYTES takes
effect in place, and changing any other option makes the index anew.
INFORMATION_SCHEMA.ADJACENCY_INDEXES shows each one's options.

A `labels` index takes any NOT NULL columns of a table, by custom its
key in a property graph. It numbers the table's rows, so a GRAPH_TABLE
over a graph of the table tests labels, and finds the vertices a
pattern starts at, without reading the rows. The planner never reads it
for a WHERE clause. See [CREATE LABEL INDEX](create-label-index.md),
which makes them.

A `reachability` index takes the columns of an edge table's source
endpoint, then as many of its destination, of the same types in order,
and none with a collation. REACHABILITY.SOURCE_COLUMNS, half of the
columns by default, says how many are the source. A GRAPH_TABLE reads
it to drop the starts of a search that reach no end. The planner never
reads it for a WHERE clause. See
[CREATE REACHABILITY INDEX](create-reachability-index.md), which makes
one.

The index is built from the rows there when it is made, while other
transactions go on reading and writing the table. It is then kept up to
date with each change. It is made at once, apart from any transaction,
so no ROLLBACK undoes it.

The rows are read on several threads at once, the database's workers,
as a query reading many rows is. The table's rows are cut into morsels
of about EXECUTOR.MORSEL_ROWS rows, and each thread takes the next
morsel left and makes the entries of its rows. Of a `btree`, `fulltext`,
`json`, `inverted` or `adjacency` index each thread sorts its entries,
and the sorted runs are merged, or of a `btree` each loaded apart. A
`fulltext` or `json` index reads each document into its terms on the
threads, and a `fulltext` index writes its postings there in pieces too.
An `hnsw`, `diskann` or `ivf` index has each thread insert the vectors it
reads, and a load that takes every vector before it writes any, as
recovery's is, runs its passes on the threads. Of any other method the
entries are added in the order the rows are read. Either way the index
holds the entries a build on one thread makes, and is that index but for
the links of an approximate vector index's graph. The
build takes at most EXECUTOR.DEGREE threads, as the session sets it, and
a table of fewer rows than EXECUTOR.PARALLEL_MIN_ROWS is read by the
session's thread alone. Its work area is MEMORY.WORK_BYTES, shared among
the threads, and what passes it spills. A cancel of the session stops
the build, and the index is not made. Each build is told as the event
`index_built`, with the threads it took, the parts the rows were cut
into and the entries it made (see the
[Operator's Guide](../../operator/08-diagnostics.md)).

An index's name is an identifier, not of a schema, so no two indexes of
the database have one name. The options WITH sets are those the method
declares and those plug-ins declare for every index. Of the built-in
methods, only `fulltext`, `json`, `adjacency` and `reachability` declare
any. INFORMATION_SCHEMA.INDEXES lists the indexes, each with the
UNIQUE or PRIMARY KEY constraint it enforces, if one, and INDEX_OPTIONS
their options. INDEX_COLUMNS lists each key part of each index, a row a
part in key order, so a column whose name holds a comma reads whole, and
an expression is told apart from a column.

A key part may be an expression in parentheses, of the table's columns
alone. Such an index is kept of each row's value of the expression. The
planner reads it for a query's expression of the same form, one written
the same way, of the same columns and constants, so `A + B` and not
`B + A`. It is probed by `=`, a range, BETWEEN and IN of the expression.
A `btree` index gives ORDER BY of it its order, and so a GROUP BY
ordered by it, when the expression is never null, as a sum of columns
NOT NULL is. EXPLAIN shows the expression it probes, and INDEXES the key
part as written, in parentheses. An UPDATE that changes no column the
expression reads leaves its entry as it is.

An expression is a key part only if it can raise no error of any row
and gives the same value of the same row every time.
These are taken:

- a column, a constant, or a negation
- a sum, difference or product of exact numbers whose every value fits
  38 digits
- a CASE of such
- UPPER and LOWER of a character string
- JSON_VALUE, JSON_QUERY and JSON_EXISTS of a character string or JSON
  column that give null or a constant on an error, read no time zone (no
  `datetime()`, `time_tz()` or `timestamp_tz()` in the path) and return
  no type with one

A quotient, a CAST, a subquery, CURRENT_DATE, a sum that can overflow,
or ERROR ON ERROR is refused. So a lookup by the expression skips no row
whose error a scan would raise. Only a method that declares it keys
expressions takes one, as `btree` and `hash` do and a plug-in's may. A column the expression reads cannot be renamed, and if it
is dropped, it drops the index with it.

An index takes no UNIQUE. A UNIQUE or PRIMARY KEY constraint makes an
index of its own, named for it, as `ANN.STAFF.UNIQUE1`.

An index on a temporary table is one of each session's rows
([Temporary Tables](../../user/09-temporary-tables.md)). Each session
makes its entries, in memory, of its own rows, as its next statement
begins. A session whose transaction had its rows of the table open then
uses the index only once that transaction ends. Until then, a statement
that would read or write through it is refused (SQLSTATE TB911), and is
run again after COMMIT or ROLLBACK.

An index of a partitioned table is a template *(extension)*. An index
of its method, options and key is made on each of its partitions, when
the template is made and as each partition is made or attached. Each is
named by the template, the partition's schema and its name, apart by a
NUL character. DROP INDEX and ALTER INDEX of the template drop or alter
each of them. A hybrid index of a MODEL keeps one table of chunks of the
rows of every partition
([Partitioned Tables](../24-partitioning.md#indexes)).

## RULES

1. The session has no transaction open.
2. The table is a base table, not a view, and its user owns the table's
   schema.
3. Each column is the table's, and each expression reads the table's
   columns alone, can raise no error and is deterministic.
4. No index has the name.
5. The method is registered, and its name is matched in any case. On a
   temporary table, it is one that declares it serves one. Of the
   built-in methods every one does but `xml_path`, `xml_value`,
   `xml_property`, `xml_primary`, `inverted` and `hybrid`.
   Of a key part that is an expression, it is one that declares it keys
   expressions, as `btree` and `hash` do.
6. The columns are of types the method keys. Of `xml_path`,
   `xml_value`, `xml_property` and `xml_primary`, that is one column of
   an XML type. Of the others, it is types whose values compare, so not
   of an XML type.
7. Each option is declared, given once, of a value it accepts.

## PRIVILEGES

The table's schema is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -103 | A rule above is broken, as by an expression that can raise an error |
| 42000 | -104 | Its user does not own the table's schema |
| 0A000 | -900 | `rtree` is asked to index an unsupported column count or type |
| 0A000 | -900 | A value of the table is past what an XML index keys |
| TB910 | -910 | An `rtree` coordinate is non-finite or a rectangle has reversed bounds |
| 0A000 | -900 | `fulltext` is asked to index other than one FULLTEXT column or one character string column with no collation |
| 0A000 | -900 | `json` is asked to index other than one character string column with no collation or one JSON column |
| 0A000 | -900 | `adjacency` is asked to index a column with a collation, or a nullable included column |
| 0A000 | -900 | `adjacency` options leave no source or no destination column |
| 0A000 | -900 | `labels` is asked to index a nullable column or an expression |
| 0A000 | -900 | `reachability` is asked to index ends of different column counts or types, a column with a collation or an expression |

## EXAMPLES

Of a table STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(30), DEPT
CHAR(3)):

```sql
CREATE INDEX STAFF_DEPT ON STAFF (DEPT);
CREATE INDEX STAFF_NAME ON STAFF (NAME) USING HASH;
SELECT INDEX_NAME, METHOD_NAME, IS_UNIQUE, COLUMN_NAMES FROM INFORMATION_SCHEMA.INDEXES
    WHERE TABLE_NAME = 'STAFF' ORDER BY INDEX_NAME;
```

```
OK
OK
 INDEX_NAME                                                   | METHOD_NAME                                                  | IS_UNIQUE                                                    | COLUMN_NAMES
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 ANN.STAFF.UNIQUE1                                            | btree                                                        | YES                                                          | ID
 STAFF_DEPT                                                   | btree                                                        | NO                                                           | DEPT
 STAFF_NAME                                                   | hash                                                         | NO                                                           | NAME
(3 rows)
```

The index of the primary key enforces it, and each index has one key
part:

```sql
SELECT INDEX_NAME, CONSTRAINT_NAME FROM INFORMATION_SCHEMA.INDEXES
    WHERE TABLE_NAME = 'STAFF' ORDER BY INDEX_NAME;
SELECT INDEX_NAME, ORDINAL_POSITION, COLUMN_NAME FROM INFORMATION_SCHEMA.INDEX_COLUMNS
    WHERE TABLE_NAME = 'STAFF' ORDER BY INDEX_NAME, ORDINAL_POSITION;
```

```
 INDEX_NAME                                                   | CONSTRAINT_NAME
--------------------------------------------------------------+--------------------------------------------------------------
 ANN.STAFF.UNIQUE1                                            | STAFF_PRIMARY1
 STAFF_DEPT                                                   | NULL
 STAFF_NAME                                                   | NULL
(3 rows)
 INDEX_NAME                                                   | ORDINAL_POSITION | COLUMN_NAME
--------------------------------------------------------------+------------------+--------------------------------------------------------------
 ANN.STAFF.UNIQUE1                                            |                1 | ID
 STAFF_DEPT                                                   |                1 | DEPT
 STAFF_NAME                                                   |                1 | NAME
(3 rows)
```

A dispatch map with numeric courier coordinates, X and Y indexed in that
order, finds the couriers in the visible window:

```sql
COMMIT;
CREATE TABLE COURIERS (
    ID INTEGER PRIMARY KEY,
    NAME VARCHAR(12),
    X DOUBLE PRECISION NOT NULL,
    Y DOUBLE PRECISION NOT NULL
);
INSERT INTO COURIERS VALUES
    (1, 'Amina', 100, 100), (2, 'Bo', 750, 250), (3, 'Chao', 1500, 200);
COMMIT;
CREATE INDEX COURIERS_XY ON COURIERS (X, Y) USING RTREE;
SELECT NAME FROM COURIERS
WHERE X BETWEEN 0 AND 1000 AND Y BETWEEN 0 AND 400
ORDER BY ID;
```

```
OK
OK
OK
OK
OK
 NAME
--------------
 Amina
 Bo
(2 rows)
```

The same coordinates find each courier's dispatch area. These areas are
rectangles in the same local meter grid. A courier on their
shared edge would match both:

```sql
SELECT C.NAME, A.AREA_NAME
FROM COURIERS C JOIN
    (VALUES ('West', 0E0, 0E0, 1000E0, 400E0),
            ('East', 1000E0, 0E0, 2000E0, 400E0))
    AS A (AREA_NAME, MIN_X, MIN_Y, MAX_X, MAX_Y)
ON C.X >= A.MIN_X AND C.X <= A.MAX_X
AND C.Y >= A.MIN_Y AND C.Y <= A.MAX_Y
ORDER BY C.ID, A.AREA_NAME;
```

```
 NAME         | AREA_NAME
--------------+-----------
 Amina        | West
 Bo           | West
 Chao         | East
(3 rows)
```

A courier history of ten thousand positions, indexed after it is
loaded, so the index is packed whole, then most of it deleted, which
gives the emptied nodes' space back:

```sql
COMMIT;
CREATE TABLE TRACKS (ID INTEGER PRIMARY KEY, X DOUBLE PRECISION NOT NULL, Y DOUBLE PRECISION NOT NULL);
INSERT INTO TRACKS
    WITH RECURSIVE N (I, X, Y) AS (
        VALUES (CAST(0 AS INTEGER), CAST(0 AS INTEGER), CAST(0 AS INTEGER))
        UNION ALL SELECT I + 1, CASE WHEN Y = 99 THEN X + 1 ELSE X END, CASE WHEN Y = 99 THEN 0 ELSE Y + 1 END
        FROM N WHERE I < 9999)
    SELECT I, X, Y FROM N;
COMMIT;
CREATE INDEX TRACKS_XY ON TRACKS (X, Y) USING RTREE;
SELECT COUNT(*) AS SEEN FROM TRACKS WHERE X BETWEEN 10 AND 14 AND Y BETWEEN 0 AND 9;
DELETE FROM TRACKS WHERE X < 90;
COMMIT;
SELECT COUNT(*) AS SEEN FROM TRACKS WHERE X BETWEEN 88 AND 92 AND Y BETWEEN 0 AND 9;
```

```
OK
OK
OK
OK
OK
                 SEEN
----------------------
                   50
(1 row)
OK
OK
                 SEEN
----------------------
                   30
(1 row)
```

A GEOMETRY location is indexed by its one column, of a fixed SRID. A
depot index finds the depots in a map window:

```sql
COMMIT;
CREATE TABLE PICKUP_DEPOTS (
    ID INTEGER PRIMARY KEY,
    NAME VARCHAR(12),
    LOCATION GEOMETRY(0)
);
INSERT INTO PICKUP_DEPOTS VALUES
    (1, 'Canal depot', ST_POINT(100, 700)),
    (2, 'Market depot', ST_POINT(1000, 300));
COMMIT;
CREATE INDEX PICKUP_DEPOTS_LOCATION ON PICKUP_DEPOTS (LOCATION) USING RTREE;
SELECT NAME FROM PICKUP_DEPOTS
WHERE ST_INTERSECTS(LOCATION, ST_MAKEENVELOPE(0, 0, 500, 1000)) = 1
ORDER BY ID;
```

```
OK
OK
OK
OK
OK
 NAME
--------------
 Canal depot
(1 row)
```

The same index finds the depots near a point, and those near each stop,
a stop near none kept with nulls:

```sql
SELECT NAME FROM PICKUP_DEPOTS WHERE ST_DISTANCE(LOCATION, ST_POINT(900, 300)) <= 150 ORDER BY ID;
CREATE TABLE STOPS (ID INTEGER PRIMARY KEY, SPOT GEOMETRY(0));
INSERT INTO STOPS VALUES (1, ST_POINT(120, 700)), (2, ST_POINT(500, 500));
SELECT S.ID, D.NAME FROM STOPS S LEFT JOIN PICKUP_DEPOTS D
    ON ST_DISTANCE(S.SPOT, D.LOCATION) < 50 ORDER BY S.ID;
```

```
 NAME
--------------
 Market depot
(1 row)
OK
OK
           ID | NAME
--------------+--------------
            1 | Canal depot
            2 | NULL
(2 rows)
```

The planner may still read so small a table whole, as it chooses by
cost. The [Spatial Guide](../../data/02-spatial.md) has service-area
joins and nearest-depot searches.

A full-text index of notes, its stop words its own:

```sql
CREATE TABLE NOTES (ID INTEGER PRIMARY KEY, BODY VARCHAR(200));
INSERT INTO NOTES VALUES (1, 'Call the depot about the late van'), (2, 'Van serviced, depot informed');
COMMIT;
CREATE INDEX NOTES_BODY ON NOTES (BODY) USING FULLTEXT WITH (FULLTEXT.STOP_WORDS = 'the, about');
SELECT ID FROM NOTES WHERE TEXT_MATCHES(BODY, 'depot van') ORDER BY ID;
```

```
OK
OK
OK
OK
           ID
--------------
            1
            2
(2 rows)
```

An XML index of a catalog's entries, and one refused of a column not
of an XML type:

```sql
COMMIT;
CREATE TABLE CATALOG_ENTRIES (ID INTEGER, ENTRY XML(DOCUMENT));
COMMIT;
CREATE INDEX ENTRY_PATHS ON CATALOG_ENTRIES (ENTRY) USING XML_PATH;
CREATE INDEX ENTRY_IDS ON CATALOG_ENTRIES (ID) USING XML_PATH;
SELECT INDEX_NAME, METHOD_NAME FROM INFORMATION_SCHEMA.INDEXES WHERE TABLE_NAME = 'CATALOG_ENTRIES';
```

```
OK
OK
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): index ENTRY_IDS of method xml_path keys one column, of an XML type
 INDEX_NAME                                                   | METHOD_NAME
--------------------------------------------------------------+--------------------------------------------------------------
 ENTRY_PATHS                                                  | xml_path
(1 row)
```

Indexes refused, V a view:

```sql
COMMIT;
CREATE INDEX STAFF_X ON STAFF (NOPE);
CREATE INDEX STAFF_X ON STAFF (DEPT) USING NOPE;
CREATE INDEX STAFF_DEPT ON STAFF (DEPT);
CREATE INDEX STAFF_X ON V (ID);
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.STAFF has no column NOPE (at character 31)
turborel: SQLCODE -103 (SQLSTATE 42000): there is no index method NOPE (at character 43)
turborel: SQLCODE -103 (SQLSTATE 42000): an index named STAFF_DEPT already exists (at character 13)
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.V is not a base table (at character 24)
```

These indexes are of expressions. They key a parcel's code in any case,
its gross weight, and the city of its label, a JSON text, or null if
the label is none:

```sql
COMMIT;
CREATE TABLE PARCELS (
    ID INTEGER PRIMARY KEY,
    CODE VARCHAR(12),
    WEIGHT INTEGER NOT NULL,
    PACKING INTEGER NOT NULL,
    LABEL VARCHAR(200)
);
INSERT INTO PARCELS VALUES
    (1, 'ab-1', 120, 5, '{"city":"Oslo"}'),
    (2, 'AB-2', 80, 4, '{"city":"Bergen"}'),
    (3, 'cd-3', 200, 10, 'not json');
COMMIT;
CREATE INDEX PARCELS_CODE ON PARCELS ((UPPER(CODE)));
CREATE INDEX PARCELS_GROSS ON PARCELS ((WEIGHT + PACKING), ID);
CREATE INDEX PARCELS_CITY ON PARCELS
    ((JSON_VALUE(LABEL, 'lax $.city' NULL ON ERROR))) USING HASH;
SELECT ID FROM PARCELS WHERE UPPER(CODE) = 'AB-2';
SELECT ID, WEIGHT + PACKING AS GROSS FROM PARCELS ORDER BY WEIGHT + PACKING;
SELECT ID FROM PARCELS WHERE JSON_VALUE(LABEL, 'lax $.city' NULL ON ERROR) = 'Oslo';
SELECT INDEX_NAME, COLUMN_NAMES FROM INFORMATION_SCHEMA.INDEXES
    WHERE TABLE_NAME = 'PARCELS' AND IS_UNIQUE = 'NO' ORDER BY INDEX_NAME;
COMMIT;
```

```
OK
OK
OK
OK
OK
OK
OK
           ID
--------------
            2
(1 row)
           ID |         GROSS
--------------+---------------
            2 |            84
            1 |           125
            3 |           210
(3 rows)
           ID
--------------
            1
(1 row)
 INDEX_NAME                                                   | COLUMN_NAMES
--------------------------------------------------------------+--------------------------------------------------------------
 PARCELS_CITY                                                 | (JSON_VALUE(LABEL, 'lax $.city' NULL ON ERROR))
 PARCELS_CODE                                                 | (UPPER(CODE))
 PARCELS_GROSS                                                | (WEIGHT + PACKING), ID
(3 rows)
OK
```

These expressions are refused. A quotient raises an error of a row
whose PACKING is 0, and ERROR ON ERROR one of a label that is no JSON
text:

```sql
CREATE INDEX PARCELS_X ON PARCELS ((WEIGHT / PACKING));
CREATE INDEX PARCELS_X ON PARCELS ((JSON_VALUE(LABEL, 'lax $.city' ERROR ON ERROR)));
CREATE INDEX PARCELS_X ON PARCELS ((UPPER(CODE))) USING RTREE;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): the key part (WEIGHT / PACKING) of index PARCELS_X: (WEIGHT / PACKING) can raise an error or is not deterministic, so it is no key part of an index (at character 35)
turborel: SQLCODE -103 (SQLSTATE 42000): the key part (JSON_VALUE(LABEL, 'lax $.city' ERROR ON ERROR)) of index PARCELS_X: JSON_VALUE 'lax $.city' RETURNING CHARACTER VARYING(32767) NULL ON EMPTY ERROR ON ERROR(LABEL) can raise an error or is not deterministic, so it is no key part of an index (at character 35)
turborel: SQLCODE -103 (SQLSTATE 42000): a rtree index has no key part that is an expression, as its method keys columns alone (at character 35)
```

An adjacency index of the transfers between accounts, each transfer's
amount included, its options shown, and an account's transfers out
found by it. An index of one column has no destination, and is refused:

```sql
CREATE TABLE TRANSFERS (
    ID INTEGER PRIMARY KEY,
    PAYER INTEGER NOT NULL,
    PAYEE INTEGER NOT NULL,
    AMOUNT INTEGER NOT NULL
);
INSERT INTO TRANSFERS VALUES (1, 10, 20, 500), (2, 10, 30, 75), (3, 20, 30, 120), (4, 30, 10, 60);
COMMIT;
CREATE INDEX TRANSFERS_ADJ ON TRANSFERS (PAYER, PAYEE, AMOUNT) USING ADJACENCY
    WITH (ADJACENCY.INCLUDE = 1);
CREATE INDEX TRANSFERS_X ON TRANSFERS (PAYER) USING ADJACENCY;
SELECT INDEX_NAME, SOURCE_COLUMNS, INCLUDED_COLUMNS, DIRECTION
    FROM INFORMATION_SCHEMA.ADJACENCY_INDEXES;
SELECT PAYEE, AMOUNT FROM TRANSFERS WHERE PAYER = 10 ORDER BY PAYEE;
COMMIT;
```

```
OK
OK
OK
OK
turborel: SQLCODE -900 (SQLSTATE 0A000): the adjacency index method keys an edge by its source's columns, then its destination's, then those included: a key of 1 column(s), 1 of the source and 0 included, has no source or no destination
 INDEX_NAME                                                   | SOURCE_COLUMNS                                               | INCLUDED_COLUMNS                                             | DIRECTION
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 TRANSFERS_ADJ                                                | 1                                                            | 1                                                            | BOTH
(1 row)
        PAYEE |       AMOUNT
--------------+--------------
           20 |          500
           30 |           75
(2 rows)
OK
```

An index built on up to four threads, the session's setting, is the one
built on one:

```sql
COMMIT;
SET EXECUTOR.DEGREE = 4;
CREATE INDEX STAFF_NAME_ID ON STAFF (NAME, ID);
SET EXECUTOR.DEGREE TO DEFAULT;
DROP INDEX STAFF_NAME_ID;
```

```
OK
OK
OK
OK
OK
```

A query run on more threads than one reads a `hash` index's entries in
parts, as it reads a table's rows. They are cut by their keys' hashes,
the bits of each reversed, and then by their rows. A bucket of the
table, however far the table has grown, is one run of that order, and
every member of a replica group holds the same keys and rows, so a part
a member reads of its copy is the part read here. The rows of one key
share its hash and are cut by their rows. EXPLAIN names the cut on the
part's line:

```sql
CREATE TABLE READINGS (ID INTEGER PRIMARY KEY, SENSOR INTEGER NOT NULL, READING INTEGER NOT NULL);
INSERT INTO READINGS
    WITH RECURSIVE N (I) AS (VALUES (CAST(0 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 19999)
    SELECT I, MOD(I, 100), MOD(I * 7, 101) FROM N;
COMMIT;
CREATE INDEX READINGS_SENSOR ON READINGS (SENSOR) USING HASH;
SET EXECUTOR.DEGREE = 2;
SET EXECUTOR.MORSEL_ROWS = 32;
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
EXPLAIN SELECT COUNT(*), SUM(READING) FROM READINGS WHERE SENSOR = 3 AND READING < 50;
SET EXECUTOR.MORSEL_ROWS = 16384;
SET EXECUTOR.PARALLEL_MIN_ROWS = 65536;
```

```
OK
OK
OK
OK
OK
OK
OK
 PLAN
--------------------------------------------------------------
 -- bound:
 Project COUNT(*), SUM(READINGS.READING)
   Aggregate group by [] computing [COUNT(*), SUM(READINGS.READING)]
     Filter READINGS.SENSOR = 3 AND READINGS.READING < 50
       Scan ANN.READINGS
 -- rules: none
 -- optimized:
 Project COUNT(*), SUM(READINGS.READING)
   Aggregate group by [] computing [COUNT(*), SUM(READINGS.READING)]
     Filter READINGS.SENSOR = 3 AND READINGS.READING < 50
       Scan ANN.READINGS
 -- physical:
 Project COUNT(*), SUM(READINGS.READING)
   Parallel  (degree=2, cut by hashes of READINGS_SENSOR)
     Aggregate group by [] computing [COUNT(*), SUM(READINGS.READING)]
       Filter READINGS.READING < 50  (est. rows=100)
         IndexScan ANN.READINGS using READINGS_SENSOR [hash]: READINGS.SENSOR = 3  (est. rows=200, cost=1726.0)
 -- plan id: d17dd7d777b63ff4
(18 rows)
OK
OK
```

A session with a transaction open:

```sql
SELECT 1 FROM STAFF WHERE ID = 1;
CREATE INDEX STAFF_Y ON STAFF (DEPT);
```

```

-----
(0 rows)
turborel: SQLCODE -917 (SQLSTATE 25000): an index statement runs outside a transaction: commit or roll back first
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has indexes.

## SEE ALSO

[ALTER INDEX](alter-index.md), [DROP INDEX](drop-index.md),
[CREATE TABLE](create-table.md),
[CREATE LABEL INDEX](create-label-index.md),
[CREATE REACHABILITY INDEX](create-reachability-index.md),
[Full-Text Search](../08-fulltext.md),
[Spatial Data](../10-spatial.md),
[XML indexes](../19-xml.md#xml-indexes),
[CREATE ADJACENCY INDEX](create-adjacency-index.md),
[CREATE VECTOR INDEX](create-vector-index.md),
[CREATE HYBRID VECTOR INDEX](create-hybrid-vector-index.md),
[JSON Guide](../../data/03-json.md)
