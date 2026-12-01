# ALTER INDEX

[Statements](README.md)

## NAME

ALTER INDEX: change an index's options *(extension)*

## SYNOPSIS

```
<alter index statement> ::=
    ALTER INDEX <index name>
    { SET ( <index option> [ { , <index option> }... ] )
    | REBUILD [ ONLINE ] [ PARAMETERS ( <parameter> [ { , <parameter> }... ] ) ]
    | MERGE DELTA | LOAD | UNLOAD }

<index option> ::= <option name> = { <option value> | DEFAULT }
```

## DESCRIPTION

ALTER INDEX sets options of an index, and DEFAULT sets an option to its
default. An option its method takes in place changes the index at once.
Any other builds the index again with it, while other transactions go
on reading and writing the table, and then puts it in the old one's
place. It is made at once, apart from any transaction, so no ROLLBACK
undoes it.

The options are those the index's method declares and those plug-ins
declare for every index ([CREATE INDEX](create-index.md),
[CREATE VECTOR INDEX](create-vector-index.md)).
INFORMATION_SCHEMA.INDEX_OPTIONS shows an index's options.

Of a `fulltext` index, FULLTEXT.K1, FULLTEXT.B and FULLTEXT.RANKING
change in place, as the index's entries do not depend on how its rows
are ranked. FULLTEXT.RANKING names BM25 or a ranking the program
registered, and Rank scores by it from the next statement on.
FULLTEXT.LANGUAGE and FULLTEXT.STOP_WORDS build the index again.

REBUILD, MERGE DELTA, LOAD and UNLOAD are of a vector index, and are
described with [CREATE VECTOR INDEX](create-vector-index.md).

An index built again, as by REBUILD or a change of its options, is
built from its table's rows on several threads, as CREATE INDEX builds
one ([CREATE INDEX](create-index.md)).

## RULES

1. The session has no transaction open.
2. The index exists, and its user owns the schema of its table.
3. Each option is declared, given once, of a value it accepts.

## PRIVILEGES

The schema of the index's table is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -103 | A rule above is broken |
| 42000 | -104 | Its user does not own the schema of the index's table |

## EXAMPLES

The index STAFF_NAME of [CREATE INDEX](create-index.md) is of the
method `hash`, which declares no options.

```sql
ALTER INDEX STAFF_NAME SET (FILL = 50);
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): hash takes no option FILL (at character 28)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has indexes.

## SEE ALSO

[CREATE INDEX](create-index.md), [CREATE VECTOR INDEX](create-vector-index.md),
[CREATE HYBRID VECTOR INDEX](create-hybrid-vector-index.md), [DROP INDEX](drop-index.md),
[Full-Text Search](../08-fulltext.md)
