# Graph Guide

[Contents](README.md)

A bank keeps its accounts and the transfers between them in two tables,
and wants to follow money as it moves. It asks who sent to whom, along
which paths, and by the shortest or cheapest. This guide presents the
tables as a property graph, matches patterns of accounts and transfers
with GRAPH_TABLE, finds paths of several transfers, and indexes the
transfers so the search follows them quickly. The
[reference](../sql/21-property-graphs.md) gives every rule, and
[CREATE PROPERTY GRAPH](../sql/statements/create-property-graph.md) the
statement that presents the tables.

## The accounts and transfers

```sql
CREATE SCHEMA AUTHORIZATION ANN;
CREATE TABLE ACCOUNT (ID VARCHAR(4) PRIMARY KEY, OWNER VARCHAR(20), BLOCKED BOOLEAN NOT NULL);
CREATE TABLE TRANSFER (ID VARCHAR(4) PRIMARY KEY,
    SRC VARCHAR(4) NOT NULL REFERENCES ACCOUNT, DST VARCHAR(4) NOT NULL REFERENCES ACCOUNT,
    AMOUNT INTEGER NOT NULL);
INSERT INTO ACCOUNT VALUES ('a1', 'Scott', FALSE), ('a2', 'Aretha', FALSE),
    ('a3', 'Mike', FALSE), ('a4', 'Jay', TRUE), ('a5', 'Dave', FALSE);
INSERT INTO TRANSFER VALUES ('t1', 'a1', 'a3', 8), ('t2', 'a3', 'a2', 10),
    ('t3', 'a2', 'a4', 10), ('t4', 'a4', 'a5', 10), ('t5', 'a5', 'a3', 10),
    ('t6', 'a3', 'a5', 6);
COMMIT;
```

```
OK
OK
OK
OK
OK
OK
```

## The graph

The accounts are the vertices and the transfers the edges, each from
the account its SRC names to the one its DST names. The keys are the
tables' primary keys, and the ends their foreign keys.

```sql
CREATE PROPERTY GRAPH BANK
    VERTEX TABLES (ACCOUNT PROPERTIES (ID, OWNER, BLOCKED))
    EDGE TABLES (TRANSFER
        SOURCE KEY (SRC) REFERENCES ACCOUNT (ID)
        DESTINATION KEY (DST) REFERENCES ACCOUNT (ID)
        PROPERTIES (ID, AMOUNT));
COMMIT;
SELECT INDEX_NAME FROM INFORMATION_SCHEMA.INDEXES WHERE METHOD_NAME = 'adjacency';
```

```
OK
OK
 INDEX_NAME
--------------------------------------------------------------
 BANK_TRANSFER_ADJACENCY
(1 row)
```

The graph is ENFORCED, its keys and ends declared constraints, so as it
committed TRANSFER was given an adjacency index *(extension)*, and a
search follows a transfer from either account without a join
([CREATE ADJACENCY INDEX](../sql/statements/create-adjacency-index.md)).

An index of a graph is built from its table's rows on several threads,
the database's workers, as any index is, and is the same on any number
of threads. EXECUTOR.DEGREE, as the session sets it, bounds the threads
([CREATE REACHABILITY INDEX](../sql/statements/create-reachability-index.md)).

```sql
COMMIT;
SET EXECUTOR.DEGREE = 2;
CREATE REACHABILITY INDEX ON GRAPH BANK EDGE TABLE TRANSFER;
SET EXECUTOR.DEGREE TO DEFAULT;
DROP INDEX BANK_TRANSFER_REACHABILITY;
```

```
OK
OK
OK
OK
OK
```

## Patterns

A pattern names accounts in parentheses and transfers in brackets
between them. This one finds who sent money to a blocked account, and how
much.

```sql
SELECT * FROM GRAPH_TABLE (BANK
    MATCH (a)-[t]->(b WHERE b.blocked)
    COLUMNS (a.owner AS SENDER, t.amount AS AMOUNT, b.owner AS BLOCKED_OWNER));
```

```
 SENDER               |       AMOUNT | BLOCKED_OWNER
----------------------+--------------+----------------------
 Aretha               |           10 | Jay
(1 row)
```

## Paths

A quantifier follows several transfers. ANY SHORTEST keeps a path of
fewest transfers from each start to each end, and a set function of the
transfer variable reads the path's transfers in order.

```sql
SELECT * FROM GRAPH_TABLE (BANK
    MATCH ANY SHORTEST (a WHERE a.owner = 'Scott')-[t]->+(b WHERE b.owner = 'Dave')
    COLUMNS (ARRAY_AGG(t.id) AS PATH, SUM(t.amount) AS MOVED));
```

```
 PATH                                                         |                                    MOVED
--------------------------------------------------------------+------------------------------------------
 ARRAY['t1', 't6']                                            |                                       14
(1 row)
```

TRAIL keeps every path that repeats no transfer, here each round trip
from Mike's account back to it, by its transfers' count.

```sql
SELECT * FROM GRAPH_TABLE (BANK
    MATCH TRAIL (a WHERE a.owner = 'Mike')-[t]->+(a)
    COLUMNS (COUNT(t.*) AS N, ARRAY_AGG(t.id) AS LOOP))
  ORDER BY N;
```

```
                    N | LOOP
----------------------+--------------------------------------------------------------
                    2 | ARRAY['t6', 't5']
                    4 | ARRAY['t2', 't3', 't4', 't5']
(2 rows)
```

ANY CHEAPEST *(extension)* keeps the path of least cost, here of the smallest
transfers' sum.

```sql
SELECT * FROM GRAPH_TABLE (BANK
    MATCH ANY CHEAPEST COST t.amount (a WHERE a.owner = 'Mike')-[t]->+(b WHERE b.owner = 'Dave')
    COLUMNS (ARRAY_AGG(t.id) AS PATH, SUM(t.amount) AS COST));
```

```
 PATH                                                         |                                     COST
--------------------------------------------------------------+------------------------------------------
 ARRAY['t6']                                                  |                                        6
(1 row)
```

## Each account

A GRAPH_TABLE reads the tables before it, so each account may have its
own pattern. Here a LEFT JOIN gives the accounts each one sends to
directly, and would keep an account that sends to none.

```sql
SELECT A.OWNER, G.TO_OWNER
  FROM ACCOUNT A LEFT JOIN GRAPH_TABLE (BANK
    MATCH (x WHERE x.id = A.ID)-[t]->(y)
    COLUMNS (y.owner AS TO_OWNER)) AS G ON TRUE
  ORDER BY A.OWNER, G.TO_OWNER;
```

```
 OWNER                | TO_OWNER
----------------------+----------------------
 Aretha               | Jay
 Dave                 | Mike
 Jay                  | Dave
 Mike                 | Aretha
 Mike                 | Dave
 Scott                | Mike
(6 rows)
```

A query run on more threads than one reads an adjacency index in parts,
as it reads a table's rows
([CREATE ADJACENCY INDEX](../sql/statements/create-adjacency-index.md)).
They are ranges of its keys, an edge's vertices, properties and row,
which every member of a replica group holds the same, so a part a
member reads of its copy is the part read here. A part of a vertex's
edges reads them of the index's tree, which holds the same edges as its
compacted lists. EXPLAIN names the cut on the part's line:

```sql
CREATE TABLE HOPS (ID INTEGER PRIMARY KEY, SRC INTEGER NOT NULL, DST INTEGER NOT NULL);
INSERT INTO HOPS
    WITH RECURSIVE N (I) AS (VALUES (CAST(0 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 5999)
    SELECT I, MOD(I, 100), MOD(I * 7, 997) FROM N;
COMMIT;
CREATE INDEX HOPS_ADJ ON HOPS (SRC, DST) USING ADJACENCY;
SET EXECUTOR.DEGREE = 2;
SET EXECUTOR.MORSEL_ROWS = 32;
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
EXPLAIN SELECT COUNT(*) FROM HOPS WHERE SRC = 3 AND ID > 1000;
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
 Project COUNT(*)
   Aggregate group by [] computing [COUNT(*)]
     Filter HOPS.SRC = 3 AND HOPS.ID > 1000
       Scan ANN.HOPS
 -- rules: none
 -- optimized:
 Project COUNT(*)
   Aggregate group by [] computing [COUNT(*)]
     Filter HOPS.SRC = 3 AND HOPS.ID > 1000
       Scan ANN.HOPS
 -- physical:
 Project COUNT(*)
   Parallel  (degree=2, cut by keys of HOPS_ADJ)
     Aggregate group by [] computing [COUNT(*)]
       Filter HOPS.ID > 1000  (est. rows=49)
         IndexScan ANN.HOPS using HOPS_ADJ [adjacency]: HOPS.SRC = 3  (est. rows=59, cost=521.7)
 -- plan id: 7e2e6b4afdc7ff5c
(18 rows)
OK
OK
```

The [reference](../sql/21-property-graphs.md) gives every pattern and
path rule. [Graph Algorithms](../sql/22-graph-algorithms.md) runs
algorithms such as ranking and community detection over a table of
edges, and
[Graph Compatibility Syntax](../sql/23-graph-compatibility.md) gives
other forms of the same queries. A graph of its own, apart from tables,
is made by [CREATE GRAPH](../sql/statements/create-graph.md) and queried
in GQL by [EXECUTE GQL](../sql/statements/execute-gql.md).

## See also

[Property Graphs](../sql/21-property-graphs.md),
[Graph Algorithms](../sql/22-graph-algorithms.md),
[CREATE PROPERTY GRAPH](../sql/statements/create-property-graph.md) and
[CREATE ADJACENCY INDEX](../sql/statements/create-adjacency-index.md).
