# CREATE VIEW

[Statements](README.md)

## NAME

CREATE VIEW: define a viewed table

## SYNOPSIS

```
<view definition> ::=
    CREATE VIEW <table name> [ ( <column name> [ { , <column name> }... ] ) ]
    AS <query expression>
    [ WITH [ CASCADED | LOCAL ] CHECK OPTION ]
  | CREATE VIEW <table name> OF <user-defined type name> [ UNDER <superview name> ]
    [ ( REF IS <column name> { USER GENERATED | SYSTEM GENERATED | DERIVED }
        [ , <column name> WITH OPTIONS SCOPE <table name> ]... ) ]
    AS <query expression>
```

The `<query expression>` is any query ([SELECT](select.md)).

## DESCRIPTION

CREATE VIEW defines a view. A view is a table whose rows are those of its query,
found again each time the view is read. The view's columns are named by
its column list, or else as the query names them.

A referenceable view, `OF` a structured type, has a self-referencing
column and a column of each attribute, its query's columns in order,
and `UNDER` a superview is its subview, read with it as a subtable is.
Its references are made as REF IS says, USER GENERATED or DERIVED from
its basis table's, and it is read-only.

A view is updatable if its query is a query specification, of ORDER BY
or none but of no OFFSET or FETCH FIRST, with no DISTINCT, whose select list names columns only, whose FROM clause names
one table, a base table or an updatable view, with no GROUP BY or
HAVING, and none of whose subqueries reads the table it would change.
INSERT, UPDATE and DELETE on an updatable view change the table it is
drawn from. Any other view is read-only, but for an event it has an
INSTEAD OF trigger of. INSERT, UPDATE, DELETE and MERGE of it run the
trigger in place of the change (see [CREATE TRIGGER](create-trigger.md)).
A change of an updatable view over a view with such a trigger runs that
trigger too.

WITH CHECK OPTION refuses a row inserted or updated through the view
that is not then a row of it. CASCADED, the default, checks the row
against the condition of every view the change passes through. LOCAL
checks it against this view's own, and those of views below it that are WITH
CHECK OPTION themselves.

A view sees the columns its tables had when it was defined, so a column
added to one later is not one of its.

The view's owner holds SELECT on it, grantable if the owner holds SELECT
grantable on each table it reads. On an updatable view it holds INSERT,
UPDATE and DELETE as it holds them on the table below. It holds
REFERENCES on a column of the view where it holds REFERENCES on two
kinds of column. The first is some column of each table and view the
query's FROM clauses name. The second is each column of them the view's
column is drawn from. Those are the columns its select list item names,
and those the FROM, WHERE, GROUP BY and HAVING clauses name, a join
condition's and a derived table's query's among them. A column a
NATURAL or USING join has in common is drawn from both its tables'.

CREATE VIEW runs within the session's transaction, so ROLLBACK undoes it.

## RULES

1. The view's schema exists, and its user owns it. A view named without
   a schema is of the session's default schema.
2. No table or view of the schema has the name.
3. A column list names as many columns as the query has, none twice.
   Without one, the query names each of its columns, none twice.
4. WITH CHECK OPTION is of an updatable view, none of whose underlying
   views has an INSTEAD OF trigger.
5. The query names no declared local temporary table.
6. The query follows the rules of a query.
7. The transaction is not READ ONLY.

## PRIVILEGES

SELECT on each table and view the query reads, held by the view's
owner.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 3F000 | -103 | The schema does not exist |
| 42000 | -103 | A rule above is broken |
| 42000 | -104 | Its user does not own the schema, or lacks SELECT on a table read |
| 0A000 | -900 | Its query, bound as it is read, nests views and routine bodies more than 16 deep ([Limits](../../appendix/d-limits.md#nesting)) |
| 25000 | -917 | The transaction is READ ONLY |

Through the view, a row WITH CHECK OPTION refuses fails with SQLSTATE
44000, SQLCODE -201.

## EXAMPLES

Of the table STAFF of [SELECT](select.md):

```sql
CREATE VIEW ENGINEERS AS SELECT ID, NAME, SALARY FROM STAFF WHERE DEPT = 'ENG' WITH CHECK OPTION;
CREATE VIEW PAYROLL (DEPT, TOTAL) AS SELECT DEPT, SUM(SALARY) FROM STAFF GROUP BY DEPT;
SELECT * FROM PAYROLL ORDER BY DEPT;
UPDATE ENGINEERS SET SALARY = SALARY + 100 WHERE ID = 1;
INSERT INTO PAYROLL VALUES ('X', 1);
```

```
OK
OK
 DEPT |                                    TOTAL
------+------------------------------------------
 ENG  |                                 15300.00
 OPS  |                                  5400.00
 NULL |                                     NULL
(3 rows, with a warning: SQLSTATE 01003)
OK
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.PAYROLL is a read-only table [X3.135-1986 §8.7 SR2; X3.135-1986 §4.4] (at character 12)
```

A column added to STAFF later is not one of ENGINEERS':

```sql
COMMIT;
ALTER TABLE STAFF ADD COLUMN EMAIL VARCHAR(40);
SELECT * FROM ENGINEERS ORDER BY ID;
```

```
OK
OK
           ID | NAME         |     SALARY
--------------+--------------+------------
            1 | Ada          |    7300.00
            2 | Grace        |    8100.00
(2 rows)
```

Views refused:

```sql
CREATE VIEW BAD AS SELECT DEPT, SUM(SALARY) FROM STAFF GROUP BY DEPT;
CREATE VIEW BAD3 AS SELECT DEPT, COUNT(*) AS N FROM STAFF GROUP BY DEPT WITH CHECK OPTION;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.BAD needs a <view column list>: its query has an unnamed column or two of one name [X3.135-1986 §6.5 SR4] (at character 12)
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.BAD3 is WITH CHECK OPTION, so must be updatable [X3.135-1986 §6.5 SR9] (at character 12)
```

## STANDARD

ISO/IEC 9075:1992 §11.19, and X3.135-1986 §6.5, whose view is of a query
specification. Which views are updatable is SQL-92's [§7.9 SR12], and a
query of ORDER BY, OFFSET or FETCH FIRST is ISO/IEC 9075-2:2023's [§7.17
SR7, SR11], Features F852, F859 and F864. LOCAL
and CASCADED are SQL-92's [§11.19 SR13, GR11]. A view is not
materialized. Its query is bound into each query that reads it, which is
the implementor's to choose [X3.135-1986 §6.5 GR1]. A view sees the columns
of when it was defined [§11.11 GR2, note].

## SEE ALSO

[DROP VIEW](drop-view.md), [SELECT](select.md), [GRANT](grant.md),
[CREATE TRIGGER](create-trigger.md), [Concepts](../../user/03-concepts.md)
