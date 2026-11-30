# Names and Qualification

[Contents](README.md)

How a name is written and what it names, in a schema, a catalog and a
query. [Concepts](../user/03-concepts.md) introduces schemas and users
for a new reader. The examples are of the tables STAFF of [Value
Expressions](04-expressions.md) and DEPT of [Query
Expressions](06-queries.md), made in the schema ANN by its owner, ANN,
and of a schema SHOP the examples make.

## Schema-qualified names

A table, a view, a domain and a constraint are each of a schema, and
named in it, so `ANN.STAFF` is the table STAFF of the schema ANN. Two
objects of one schema have different names, and objects of different
schemas may have one name. A schema is named as its owner is, as a rule,
by `CREATE SCHEMA AUTHORIZATION ANN`, and may be given another name,
`CREATE SCHEMA SHOP`.

A name written without a schema is of the session's default schema.
That is the session's authorization identifier as it begins, and then
the one [SET SCHEMA](statements/set-schema.md) sets.

The examples of this chapter are run by ANN, of these tables:

```sql
CREATE SCHEMA SHOP CREATE TABLE ITEMS (ID INTEGER);
CREATE TABLE STAFF (ID INTEGER, NAME VARCHAR(30), DEPT CHAR(3));
CREATE TABLE DEPT (CODE CHAR(3), NAME VARCHAR(30));
INSERT INTO STAFF VALUES (1, 'Ada', 'ENG');
INSERT INTO DEPT VALUES ('ENG', 'Engineering'), ('OPS', 'Operations');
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

SHOP is the default schema once SET SCHEMA sets it, and ANN's again
once SET SCHEMA USER does:

```sql
CREATE SCHEMA SHOP;
CREATE TABLE SHOP.ITEMS (ID INTEGER);
SET SCHEMA 'SHOP';
SELECT COUNT(*) FROM ITEMS;
SELECT COUNT(*) FROM STAFF;
SELECT COUNT(*) FROM ANN.STAFF;
SET SCHEMA USER;
```

```
OK
OK
OK

----------------------
                    0
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): table SHOP.STAFF is not defined [X3.135-1986 §5.4 SR5] (at character 21)

----------------------
                    4
(1 row)
OK
```

An index's name is of no schema, and no two indexes of the database have
one name. The index that enforces a table's first unique constraint is named
for the table and the constraint's place, as `ANN.STAFF.UNIQUE1`, one
name that holds periods
([CREATE INDEX](statements/create-index.md)). A user's name is an
authorization identifier.

## Catalog-qualified names

A database is one catalog, named by its setting
[CATALOG.NAME](../appendix/c-settings.md), TURBOREL
unless set. A schema's name may be qualified by it, and so may an
object's, as `TURBOREL.ANN.STAFF`. A catalog named that is not it is
refused.

```sql
SELECT COUNT(*) FROM TURBOREL.ANN.STAFF;
SELECT COUNT(*) FROM OTHER.ANN.STAFF;
```

```

----------------------
                    4
(1 row)
turborel: SQLCODE -103 (SQLSTATE 3D000): the one catalog is TURBOREL, not OTHER [ISO/IEC 9075:1992 §5.4 SR20] (at character 21)
```

A definition kept by the database, a view's query or a constraint's
condition, keeps the catalog name it was written with. If CATALOG.NAME
changes, it reads the same objects it read when it was defined.

## MODULE

MODULE qualifies the name of a table a session declares
([DECLARE LOCAL TEMPORARY TABLE](statements/declare-local-temporary-table.md)),
so `MODULE.SCRATCH` is the session's own, in no schema. MODULE is a key
word, and no schema is named MODULE, even delimited.

## How an unqualified name is resolved

### Objects

A table, view or domain named without a schema is of the
session's default schema as the statement is read. In a [CREATE
SCHEMA](statements/create-schema.md), it is of the schema being
defined. A view's query, a CHECK's condition and a default are kept with
the schema their names were read in. So a view defined in SHOP that
reads ITEMS reads SHOP.ITEMS from then on, whatever schema the session
reading it has.

A constraint's name written without a schema, a table's or a domain's,
is of the default schema too, which may be another than its table's or
domain's. One the implementation gives is of its table's or domain's
schema. Only the owner of a schema names a constraint in it.

A domain named without a schema, where the default schema has no domain
of the name, may name a type a plug-in registers.

### Columns

A column is named as it is, or qualified by the table or
view it is of, `STAFF.NAME`, or by a correlation name the FROM clause
gives that table, `S.NAME`. A table given a correlation name is not
qualified by its own name in that query. A column named without a
qualifier is of the one table in the FROM clause that has a column of
the name. If two have, the name is ambiguous, and refused.

In a subquery, a column is looked for first among the subquery's own
tables, then among those of the query around it, and so on outward. A
column of an outer query is an outer reference, its value the one of
the row the outer query is on.

```sql
SELECT DEPT FROM STAFF, DEPT;
SELECT S.NAME, D.TITLE FROM STAFF S, DEPT D WHERE S.DEPT = D.DEPT AND S.ID = 1;
SELECT TITLE FROM DEPT D WHERE EXISTS (SELECT * FROM STAFF WHERE DEPT = D.DEPT AND SALARY > 8000);
SELECT STAFF.NAME FROM STAFF S;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): column DEPT is ambiguous; qualify it [X3.135-1986 §5.7 SR3b] (at character 7)
 NAME                           | TITLE
--------------------------------+----------------------
 Ada                            | Engineering
(1 row)
 TITLE
----------------------
 Engineering
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): no table or correlation name STAFF is in scope [X3.135-1986 §5.7 SR3a] (at character 7)
```

In the third, the DEPT written alone is the column of STAFF, the
subquery's own table, though the outer query's table DEPT has a column
of the name too. `D.DEPT` names the outer one.

In a program, a name in a statement that is a parameter's is the
parameter ([DECLARE CURSOR](statements/declare-cursor.md)).

## Standard

ISO/IEC 9075:1992 §5.4 and §6.4, and X3.135-1986 §5.4 and §5.7. That
only a schema's owner names a constraint in it is stricter than SQL-92.

## See also

- [Lexical Elements](01-lexical.md#identifiers)
- [CREATE SCHEMA](statements/create-schema.md)
- [SET SCHEMA](statements/set-schema.md)
- [SET CATALOG](statements/set-catalog.md)
- [DECLARE LOCAL TEMPORARY TABLE](statements/declare-local-temporary-table.md)
