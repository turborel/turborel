# INTO PROPERTY

[Statements](README.md)

## NAME

INTO PROPERTY: write a graph algorithm's result to a column of the vertices' table *(extension)*

## SYNOPSIS

```
<into property statement> ::=
    GRAPH_ALGO . <algorithm name> ( <edges> [ { , <argument> }... ] )
      INTO PROPERTY <column name>
      [ OF <table name> [ ( <key column name> ) ] ]
```

The invocation is that of a function of GRAPH_ALGO, as
[Graph Algorithms](../21-graph-algorithms.md#syntax) writes it, without
an AS clause.

## DESCRIPTION

INTO PROPERTY runs a graph algorithm and writes each vertex's value to
a column. The value is the second column of the algorithm's result. It
is the rank of PAGERANK, the component of WCC, the depth of BFS_LEVELS,
and so on.

Of edges given as a table or a query, OF names the vertices' table. The
value of each vertex goes to the row of that table whose key column
holds the vertex's key. The key column is the one named in parentheses,
or else the table's primary key of one column.

Of a property graph named in place of the edges, the value goes to the
graph's vertex tables. Each row is given the value of the vertex its
identity names, matched by the table's key. OF names one vertex table
to write alone, and takes no key column. Each vertex table is written
by a MERGE of its own. The algorithm runs once, and each MERGE reads
the rows that run gave.

A table with no column of the name has it added first, as ALTER TABLE
ADD COLUMN adds it. Its type is that of the value:

- DOUBLE PRECISION of a real value, as a rank or a distance
- BIGINT of a count, as a depth or a number of triangles
- the type of the key of a key, as a component or a community, and of a
  property graph's identity VARCHAR(8192), or a `$NODE_ID`'s of a
  SYS_GRAPH

A row of no vertex in the result keeps the value it had, and so is null
in a column just added. The statement is read as a MERGE that updates
each row matched, and runs as one. All of it is in the statement's
transaction, so ROLLBACK undoes the column added and the values written.

## RULES

1. The algorithm is a function of GRAPH_ALGO, and its result is a value
   of each vertex. JACCARD_SIMILARITY, whose result is of pairs of
   vertices, writes no property.
2. Of edges that name no property graph, OF names a base table.
3. The table has a key column, the one named or a primary key of one
   column, and the key column is a column of it.
4. The algorithm's arguments follow the rules of
   [Graph Algorithms](../21-graph-algorithms.md).
5. A column added follows the rules of [ALTER TABLE](alter-table.md),
   and the MERGE those of [MERGE](merge.md).

## PRIVILEGES

SELECT on the edges, as the algorithm reads them. UPDATE on the column
of each table written. Ownership of the table's schema, if the column is
added.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | GRAPH_ALGO has no algorithm of the name, or its result is of pairs; the edges name no property graph and there is no OF; the table names no key column and has no primary key of one column, or has no column of the key's name |
| 42000 | -104 | Its user lacks UPDATE on the column, or does not own the schema of a table the column is added to |
| 25006 | -917 | The transaction is READ ONLY |

The other errors of a run, of its arguments, its memory and its
cancelling, are those of [Graph Algorithms](../21-graph-algorithms.md#errors).

## EXAMPLES

```sql
CREATE TABLE P (ID INTEGER PRIMARY KEY, NAME VARCHAR(10));
INSERT INTO P VALUES (1, 'ann'), (2, 'bob'), (3, 'cy'), (4, 'dee'), (5, 'eve');
CREATE TABLE F (WHO INTEGER, WHOM INTEGER);
INSERT INTO F VALUES (1, 2), (2, 3), (3, 1), (3, 4), (1, 4);
GRAPH_ALGO.WCC(TABLE (F)) INTO PROPERTY PART OF P;
SELECT ID, NAME, PART FROM P ORDER BY ID;
```

```
OK
OK
OK
OK
OK
           ID | NAME       |         PART
--------------+------------+--------------
            1 | ann        |            1
            2 | bob        |            1
            3 | cy         |            1
            4 | dee        |            1
            5 | eve        |         NULL
(5 rows)
```

PART is added of INTEGER, the type of P's key. The vertices of F's
edges are of one component, named by its least key. Eve is on no edge,
so the row of eve keeps the null value of the column just added.

## STANDARD

The `<into property statement>` is the graph implementation standard's
§18, as [Graph Algorithms](../21-graph-algorithms.md#standard) says.
It is Turborel's *(extension)*, and no part of ISO/IEC 9075.

## SEE ALSO

[Graph Algorithms](../21-graph-algorithms.md), [MERGE](merge.md),
[ALTER TABLE](alter-table.md), [CREATE PROPERTY GRAPH](create-property-graph.md)
