# ALTER TABLE

[Statements](README.md)

## NAME

ALTER TABLE: change a base table

## SYNOPSIS

```
<alter table statement> ::=
    ALTER TABLE <table name> <alter table action>

<alter table action> ::=
      ADD [ COLUMN ] <column definition>
    | ALTER [ COLUMN ] <column name> <alter column action>
    | DROP [ COLUMN ] <column name> <drop behavior>
    | ADD <table constraint definition>
    | DROP CONSTRAINT <constraint name> <drop behavior>
    | ADD <table period definition>
      [ ADD [ COLUMN ] <column definition> ADD [ COLUMN ] <column definition> ]
    | DROP PERIOD FOR { <period name> | SYSTEM_TIME } <drop behavior>
    | ADD SYSTEM VERSIONING
    | DROP SYSTEM VERSIONING <drop behavior>
    | SET ( <table option> [ { , <table option> }... ] )
    | USING <engine name> [ WITH ( <table option> [ { , <table option> }... ] ) ]
    | RESEAL
    | RENAME [ COLUMN ] <column name> TO <column name>
    | RENAME TO <table name>
    | ATTACH PARTITION <table name> <partition bound>
    | DETACH PARTITION <table name>

<alter column action> ::=
      SET DEFAULT <default option>
    | DROP DEFAULT
    | SET NOT NULL
    | DROP NOT NULL
    | SET DATA TYPE <data type>
    | <alter identity column option>...
    | SET GENERATED { ALWAYS | BY DEFAULT } [ <alter identity column option>... ]
    | DROP IDENTITY
    | DROP EXPRESSION
    | ADD SCOPE <table name>
    | DROP SCOPE <drop behavior>

<alter identity column option> ::=
      RESTART [ WITH <signed numeric literal> ]
    | SET INCREMENT BY <signed numeric literal>
    | SET MAXVALUE <signed numeric literal> | SET NO MAXVALUE
    | SET MINVALUE <signed numeric literal> | SET NO MINVALUE
    | SET CYCLE | SET NO CYCLE

<drop behavior> ::= CASCADE | RESTRICT
```

The `<column definition>`, `<default option>`, `<table constraint
definition>`, `<table period definition>`, `<partition bound>` and `<table option>` are those of
[CREATE TABLE](create-table.md). One statement takes one action.
ATTACH and DETACH are non-reserved words *(extension)*
([Appendix B](../../appendix/b-key-words.md)).

ATTACH PARTITION makes a table a partition of the partitioned table,
its rows checked against the bound. DETACH PARTITION makes a partition a
table of its own *(extension)*. No action alters the columns or periods
of a table of a partitioning tree. A partitioned table is given storage
options and truncated through its partitions
([Partitioned Tables](../24-partitioning.md)).

## DESCRIPTION

ALTER TABLE changes the definition of a base table.

ADD COLUMN adds a column, last. Each row has its default in it. Of an
identity column, each row has its generator's next value, and of a
generated column its expression's value. The column takes the
constraints written in its definition, and those of its domain. Each
privilege held on the whole table, of SELECT, INSERT, UPDATE or
REFERENCES, is held on the new column too, by the same grantee, with
the same grant option.

ALTER COLUMN sets the column's default, or drops it. No row changes,
and the new default is taken by the rows inserted later.

SET NOT NULL gives the column a NOT NULL constraint, of a name the
database makes, once no row holds a null in it. A row that does refuses
it. A transaction that has written the table and not ended holds it, so
the ALTER waits for it or is refused. Of a column already known not
null it does nothing. DROP NOT NULL drops the column's NOT NULL
constraints. What depends on the key one of them made of a UNIQUE goes
with them, as DROP CONSTRAINT CASCADE drops it. A NOT NULL of the
column's domain stays.

SET DATA TYPE gives the column a longer or more precise type of its
kind. That is a longer string, a number of more digits or of a wider
kind, a datetime of more fractional digits, or an interval of wider
fields. Every value it holds is one of the new type too. The rows are
copied to storage made anew, a row at a time, and the table's indexes
are made again. So it takes as long as the table is large, and it holds
no more of the table in memory than a row.

Of an identity column, ALTER COLUMN changes its generator's options as
[ALTER SEQUENCE](alter-sequence.md) does, and SET GENERATED changes
whether its values are always generated. RESTART starts the generator
again at its start, or at the value written. A changed increment goes on
from the generator's current base value. DROP IDENTITY makes it a column
that takes values of its own, of no default, and drops its generator.
Its NOT NULL constraint stays. Of a generated column, DROP EXPRESSION
makes it a column that takes values of its own, keeping those it holds.
No row changes.

*(extension)* RESTART alone also restarts the generator of a column
whose values the system draws that is no identity column. That is a
typed table's self-referencing column the system generates, restarted
in the maximal supertable for its whole family, which shares the
generator, and a node's `$NODE_ID` or an edge's `$EDGE_ID`. A
database's script sets each where it stood
([Database Scripts](../27-scripts.md)).

ADD SCOPE gives a column of a reference type a scope, a typed table of
its referenced type, so that `->` and DEREF find the rows its values
identify. DROP SCOPE removes it. With RESTRICT it is refused while a
view, constraint or routine dereferences the column, and with CASCADE
those are dropped.

RENAME COLUMN *(extension)* gives a column a new name. Its values,
place, keys, indexes and privileges are kept, and its rows are not
copied. A period it bounds and a table option that names it, such as
COLUMNSTORE.ORDER, name it anew. A view, CHECK, assertion, trigger,
routine or generation expression that reads the table and names the
column, or its new name, refuses it. So does a view that selects `*` of
the table, until each is dropped or changed.

RENAME TO *(extension)* gives the table a new name in its schema. Its
rows, constraints, indexes, privileges and triggers stay its own, and a
foreign key of another table references it by the new name. Its rows
are copied to storage of the new name. Text that names the table is not
rewritten, so any such text refuses the rename. That is the text of a
view, CHECK, domain constraint, assertion, trigger action, routine,
property graph, generation expression or index expression, until each
is dropped or changed. An identity column's generator keeps the name it
was made with.

DROP COLUMN removes the column and its values, and the columns after it
move up one place. A table constraint that reads that column alone goes
with it. RESTRICT refuses the drop if a view, an assertion, a foreign
key of another table, or a constraint that reads other columns too
refers to the column. CASCADE drops them with it. RESTRICT refuses it
too if a generated column's expression references the column. CASCADE
first drops each such generated column, as DROP COLUMN CASCADE would. A
function or procedure whose body references the column is refused the
same way, and dropped by CASCADE with what invokes it. If the drop then
fails, the transaction can only roll back. The privileges on the column
go.

ADD CONSTRAINT adds a table constraint, checked of the rows there now.
A row that breaks it refuses it.

DROP CONSTRAINT drops a constraint of the table. Its name, written
without a schema, is of the session's default schema. RESTRICT refuses
the drop of a UNIQUE or PRIMARY KEY constraint that a foreign key
references, and CASCADE drops that foreign key too.

ADD PERIOD FOR SYSTEM_TIME adds the table's system-time period with
its two columns, written after it, of ROW START then ROW END. Each row
there begins at the transaction timestamp and ends at the highest value
of their type. DROP PERIOD FOR SYSTEM_TIME drops the period and both
columns, as DROP COLUMN does under the behavior written. ADD SYSTEM
VERSIONING makes a table of a system-time period system-versioned.
DROP SYSTEM VERSIONING makes it a base table again, and its historical
rows are deleted. A view, constraint, assertion, routine or trigger that
reads the table FOR SYSTEM_TIME refuses it under RESTRICT, and CASCADE
drops each.

ADD PERIOD adds a period of two columns the table has, and its period
constraint, CHECK (start < end), checked of the rows there now. A row
whose start is not before its end refuses it. DROP PERIOD drops the
period and its constraint. Under RESTRICT it is refused while any of
these depends on the period:

- a view, a CHECK, a domain constraint, an assertion, a routine or a
  trigger that references it in a period predicate
- a UNIQUE or PRIMARY KEY WITHOUT OVERLAPS of it
- a foreign key of it, of this table or of another

CASCADE drops them. A generated column whose expression references the
period refuses the drop under either behavior. See
[CREATE TABLE](create-table.md).

A grouped query may read a column outside a set function because a key
makes it dependent on the grouping columns. A view, a CHECK, a domain
constraint, an assertion or a trigger whose query does so depends on
that key, and on a NOT NULL that makes a UNIQUE's columns a key. RESTRICT
refuses to drop such a constraint. CASCADE drops each object that
depends on it, which is a view with the views over it, a CHECK from its
table, a domain constraint from its domain, an assertion, or a trigger.

```sql
CREATE TABLE T (K INTEGER NOT NULL, N INTEGER, CONSTRAINT U_K UNIQUE (K));
CREATE VIEW V AS SELECT K, N FROM T GROUP BY K;
ALTER TABLE T DROP CONSTRAINT U_K RESTRICT;  -- refused, V depends on U_K
ALTER TABLE T DROP CONSTRAINT U_K CASCADE;   -- drops V too
```

```
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): view ANN.V depends on the constraint, so it is dropped only with CASCADE [ISO/IEC 9075-2:2023 §11.26 SR13c] (at character 30)
OK
```

SET and USING *(extension)* change how the table is stored. SET changes
the options of its engine, and DEFAULT sets an option to its default.
USING moves its rows to another engine, or to the same one made again,
with the options WITH gives. INFORMATION_SCHEMA.TABLE_OPTIONS shows
them. An option the engine can take in place changes no row. Any other
change copies the rows to storage made anew.

RESEAL *(extension)* copies the table's rows to storage made anew, as
they are, and makes its indexes anew. Rows written before its option
ENCODINGS changed keep the encodings, and the key, they were written
with. Once copied, they pass through the encodings ENCODINGS names at
the time of the RESEAL. Once the transaction commits and a checkpoint
follows, nothing of the table is read with a key it named before, and
that key may then be retired
([Encryption](../../operator/07-encryption.md#retiring-a-key)). RESEAL
is a non-reserved word ([Appendix B](../../appendix/b-key-words.md)).

A view sees the columns its tables had when it was defined, so a column
added is not one of its ([CREATE VIEW](create-view.md)).

ALTER TABLE runs within the session's transaction, so ROLLBACK undoes it.
Until the transaction ends, others read the table as it was. One that
writes it waits for it, or is refused (SQLSTATE TB911), as its
LOCKS.WAIT says ([Conflicts](../../user/06-transactions.md#conflicts),
[Appendix C](../../appendix/c-settings.md)).

## RULES

1. The table is a base table, not a view, and its user owns the table's
   schema.
2. Of ADD COLUMN, no column of the table has the name. If its
   definition is NOT NULL and the table has rows, the column has a
   default. ADD COLUMN adds no second identity column, and no ROW START
   or ROW END column.
3. Of ALTER COLUMN and DROP COLUMN, the table has the column. Of DROP
   DEFAULT, the column has a default of its own. SET DEFAULT and DROP
   DEFAULT are not of an identity column, and SET DEFAULT is not of a
   generated column. SET GENERATED, the generator's options and DROP
   IDENTITY are of an identity column alone, and DROP EXPRESSION is of a
   generated column alone. The options follow the rules of
   [ALTER SEQUENCE](alter-sequence.md).
4. Of DROP COLUMN, the column is not the table's only one. Nor is it one
   a table option names, such as COLUMNSTORE.ORDER *(extension)*, until
   the option is changed. DROP COLUMN drops no column of a period.
5. Of DROP CONSTRAINT, the table has the constraint. A constraint a
   column has from its domain is changed by
   [ALTER DOMAIN](alter-domain.md). A period's constraint is dropped
   with its period alone. No NOT NULL or PRIMARY KEY is dropped whose
   going leaves a period's column possibly nullable.
6. Of ADD PERIOD, the table is a persistent base table, not a typed
   one, and has no period. No column is named as the period. Its columns
   are the table's, each of one type, DATE or a timestamp type, or a
   domain's over one of them. Each is known not nullable, and neither is
   an identity or a generated column. An application-time period adds
   no column.
7. Of DROP PERIOD, the table has the period, nothing references it
   under RESTRICT, and no generation expression references it.
8. Of ADD PERIOD FOR SYSTEM_TIME, the table is a persistent base table,
   not a typed one. It has no system-time period and no column named
   SYSTEM_TIME. It adds a column of ROW START, the period's start, then
   one of ROW END, its end. Of DROP PERIOD FOR SYSTEM_TIME, the table is
   not system-versioned.
9. Of ADD SYSTEM VERSIONING, the table is a persistent base table, not a
   typed one, of a system-time period and of no column of a reference
   type, and it is not system-versioned. Of DROP SYSTEM VERSIONING, it
   is system-versioned, and under RESTRICT nothing reads it FOR
   SYSTEM_TIME.
10. A system-versioned table's columns are not added, altered or
    dropped. A system-time period column has no default.
11. A constraint added follows the rules of
    [CREATE TABLE](create-table.md). A CHECK or a generation expression
    added calls a function the program registered only if the session's
    SQL.FUNCTION_CALLS is ON *(extension)*. The table's constraints and
    generated columns made before keep their calls whatever it is.
12. Of SET and USING, the engine is registered and takes each option, of
    a value it accepts. An option of columns names the table's. A
    temporary table names no engine or options, and is not resealed.
13. A temporary table is altered only while no other transaction has a
    session's rows of it open. It is altered by a transaction that sees
    each session's rows, one begun after the last commit that wrote
    them. ADD and DROP COLUMN change each session's rows, its own and
    another's, and the column added takes its default in each. Any other
    action changes no row and is every session's at once. The table's
    constraints, a constraint added among them, hold of each session's
    rows. They are read as that session sees the other temporary tables,
    which is its own rows of them.
14. Of RENAME COLUMN, the table has the column, and no column or period
    of the new name. It is no typed table and is not system-versioned.
    Nothing the paragraph of RENAME COLUMN above lists names the column
    or the new name.
15. SET NOT NULL, DROP NOT NULL and SET DATA TYPE are not of an identity
    column. Of DROP NOT NULL, the column is no column of the primary key
    and bounds no period.
16. Of SET DATA TYPE, the type is a predefined one, no domain, of the
    column's kind. It is no shorter and no less precise, of no lesser
    scale and of no narrower fields. The column is of no domain and
    bounds no period. No CHECK that reads other columns too references
    it, and no assertion, trigger, routine, view or generation
    expression does.
17. Of RENAME TO *(extension)*, the name is of the table's schema, and of
    no table, view or property graph of it. The table is not typed,
    temporary, system-versioned, partitioned or a partition, nor a node
    or edge table. Nothing the paragraph of RENAME TO above lists names
    it.
18. No cursor of the transaction reads the table.
19. The transaction is not READ ONLY.

## PRIVILEGES

The table's schema is its user's. A column added, or a constraint,
needs the USAGE and REFERENCES that [CREATE TABLE](create-table.md)
says.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | The action is not written as the synopsis shows |
| 42000 | -103 | A rule above is broken |
| 3F000 | -103 | The schema of a constraint added does not exist |
| 42000 | -104 | Its user does not own the table's schema, or lacks a privilege a column or constraint needs |
| 23000 | -201 | A row breaks the constraint added, a NOT NULL column added has no default and the table has rows, or SET NOT NULL is of a column a row holds a null in |
| 23T01 | -201 | A row of a table attached is not one the bound holds *(extension)* |
| 25000 | -917 | The transaction is READ ONLY |
| 24000 | -501 | A cursor of the transaction reads the table |
| TB911 | -911 | Another transaction has a session's rows of a temporary table open, or committed rows of it after the transaction began, or holds a lock on the table |

## EXAMPLES

The examples begin with a table STAFF (ID INTEGER PRIMARY KEY, NAME
VARCHAR(30), SALARY DECIMAL(9,2)) of the rows 1, Ada, 7200 and 2,
Grace, 8100.

```sql
ALTER TABLE STAFF ADD COLUMN DEPT CHAR(3) DEFAULT 'ENG';
ALTER TABLE STAFF ALTER COLUMN DEPT SET DEFAULT 'OPS';
INSERT INTO STAFF (ID, NAME, SALARY) VALUES (3, 'Edsger', 6900);
ALTER TABLE STAFF ADD CONSTRAINT PAID CHECK (SALARY > 7000);
ALTER TABLE STAFF ADD CONSTRAINT PAID CHECK (SALARY > 0);
SELECT * FROM STAFF ORDER BY ID;
```

```
OK
OK
OK
turborel: SQLCODE -201 (SQLSTATE 23000): CHECK ANN.PAID of ANN.STAFF is false for a row [ISO/IEC 9075:1992 §11.6 GR3]
OK
           ID | NAME                           |      SALARY | DEPT
--------------+--------------------------------+-------------+------
            1 | Ada                            |     7200.00 | ENG
            2 | Grace                          |     8100.00 | ENG
            3 | Edsger                         |     6900.00 | OPS
(3 rows)
```

The rows there took the default DEPT had when it was added, and the row
inserted after took the default set later. The first PAID was refused,
as Edsger's row breaks it.

PAID reads SALARY alone, so it goes with the column. A view that reads
SALARY does not go with it.

```sql
CREATE VIEW PAY AS SELECT NAME, SALARY FROM STAFF;
ALTER TABLE STAFF DROP COLUMN SALARY RESTRICT;
ALTER TABLE STAFF DROP COLUMN SALARY CASCADE;
SELECT * FROM PAY;
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): view ANN.PAY refers to ANN.STAFF.SALARY, so it is dropped only with CASCADE [ISO/IEC 9075:1992 §11.15 SR4]
OK
turborel: SQLCODE -103 (SQLSTATE 42000): table ANN.PAY is not defined [X3.135-1986 §5.4 SR5] (at character 14)
```

An identity column added to a table of rows numbers them, and is then
restarted.

```sql
ALTER TABLE STAFF ADD COLUMN BADGE INTEGER GENERATED ALWAYS AS IDENTITY (START WITH 500);
ALTER TABLE STAFF ALTER COLUMN BADGE RESTART WITH 900;
INSERT INTO STAFF (ID, NAME) VALUES (4, 'Barbara');
SELECT ID, BADGE FROM STAFF ORDER BY ID;
```

```
OK
OK
OK
           ID |        BADGE
--------------+--------------
            1 |          500
            2 |          501
            3 |          502
            4 |          900
(4 rows)
```

The table's storage is changed *(extension)*.

```sql
ALTER TABLE STAFF SET (STATISTICS.BUCKETS = 50);
ALTER TABLE STAFF USING ROWSTORE WITH (OUT_OF_LINE = 200);
SELECT OPTION_NAME, OPTION_VALUE FROM INFORMATION_SCHEMA.TABLE_OPTIONS
    WHERE TABLE_NAME = 'STAFF' AND OPTION_NAME IN ('OUT_OF_LINE', 'STATISTICS.BUCKETS') ORDER BY 1;
```

```
OK
OK
 OPTION_NAME                                                  | OPTION_VALUE
--------------------------------------------------------------+--------------------------------------------------------------
 OUT_OF_LINE                                                  | 200
 STATISTICS.BUCKETS                                           | 50
(2 rows)
```

Its rows are sealed again *(extension)*, through the encodings its
ENCODINGS names.

```sql
ALTER TABLE STAFF RESEAL;
```

```
OK
```

These actions are refused:

```sql
ALTER TABLE STAFF ADD COLUMN ID INTEGER;
ALTER TABLE STAFF ADD COLUMN HIRED DATE NOT NULL;
ALTER TABLE STAFF ALTER COLUMN NAME DROP DEFAULT;
ALTER TABLE NOPE ADD COLUMN X INTEGER;
ALTER TABLE STAFF DROP COLUMN DEPT;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.STAFF already has a column ID [ISO/IEC 9075:1992 §11.4 SR1] (at character 29)
turborel: SQLCODE -201 (SQLSTATE 23000): ANN.STAFF has rows, in which NOT NULL column HIRED would be null [ISO/IEC 9075:1992 §11.11 GR2]
turborel: SQLCODE -103 (SQLSTATE 42000): column NAME of ANN.STAFF has no default to drop [ISO/IEC 9075:1992 §11.14 SR2] (at character 31)
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.NOPE is not defined [ISO/IEC 9075:1992 §11.10 SR2] (at character 12)
turborel: SQLCODE -102 (SQLSTATE 42000): expected CASCADE or RESTRICT, found end of statement (at character 34)
```

A column is renamed, and then a view refuses a rename.

```sql
ALTER TABLE STAFF RENAME COLUMN NAME TO FULL_NAME;
CREATE VIEW WHO AS SELECT FULL_NAME FROM STAFF;
ALTER TABLE STAFF RENAME COLUMN FULL_NAME TO GIVEN;
SELECT ID, FULL_NAME FROM STAFF WHERE ID = 1;
```

```
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): view ANN.WHO names ANN.STAFF.FULL_NAME or GIVEN in its text, so the column is renamed only once nothing does (at character 32)
           ID | FULL_NAME
--------------+--------------------------------
            1 | Ada
(1 row)
```

Of a table STOCK, a column's nullability and type are changed, and
other changes are refused.

```sql
CREATE TABLE STOCK (SKU INTEGER PRIMARY KEY, LABEL VARCHAR(8), QTY SMALLINT);
INSERT INTO STOCK VALUES (1, 'bolt', 40), (2, NULL, 7);
ALTER TABLE STOCK ALTER COLUMN LABEL SET NOT NULL;
UPDATE STOCK SET LABEL = 'nut' WHERE SKU = 2;
ALTER TABLE STOCK ALTER COLUMN LABEL SET NOT NULL;
ALTER TABLE STOCK ALTER COLUMN QTY SET DATA TYPE INTEGER;
ALTER TABLE STOCK ALTER COLUMN LABEL SET DATA TYPE VARCHAR(20);
SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS
    WHERE TABLE_NAME = 'STOCK' ORDER BY ORDINAL_POSITION;
```

```
OK
OK
turborel: SQLCODE -201 (SQLSTATE 23000): column LABEL of ANN.STOCK is NOT NULL [X3.135-1986 §6.3 SR3, GR1]
OK
OK
OK
OK
 COLUMN_NAME                                                  | DATA_TYPE                                                    | IS_NULLABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 SKU                                                          | INTEGER                                                      | NO
 LABEL                                                        | CHARACTER VARYING                                            | NO
 QTY                                                          | INTEGER                                                      | YES
(3 rows)
```

The first SET NOT NULL was refused, as row 2 held a null. A type that
would not hold every value, or a column of the primary key, refuses
the change.

```sql
ALTER TABLE STOCK ALTER COLUMN LABEL SET DATA TYPE VARCHAR(4);
ALTER TABLE STOCK ALTER COLUMN QTY SET DATA TYPE CHAR(10);
ALTER TABLE STOCK ALTER COLUMN SKU DROP NOT NULL;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): column LABEL of ANN.STOCK is of CHARACTER VARYING(20), which CHARACTER VARYING(4) may not replace [ISO/IEC 9075-2:2023 §11.19 SR15a] (at character 31)
turborel: SQLCODE -103 (SQLSTATE 42000): column QTY of ANN.STOCK is of INTEGER, which CHARACTER(10) may not replace [ISO/IEC 9075-2:2023 §11.19 SR15c] (at character 31)
turborel: SQLCODE -103 (SQLSTATE 42000): column SKU of ANN.STOCK is in its PRIMARY KEY, so it stays NOT NULL [ISO/IEC 9075-2:2023 §11.16 SR4] (at character 31)
```

STOCK is renamed GOODS *(extension)* once no view names it.

```sql
CREATE VIEW LOW AS SELECT SKU FROM STOCK WHERE QTY < 10;
ALTER TABLE STOCK RENAME TO GOODS;
DROP VIEW LOW CASCADE;
ALTER TABLE STOCK RENAME TO GOODS;
SELECT * FROM GOODS ORDER BY SKU;
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): view ANN.LOW names ANN.STOCK in its text, so the table is renamed only once nothing does
OK
OK
          SKU | LABEL                |          QTY
--------------+----------------------+--------------
            1 | bolt                 |           40
            2 | nut                  |            7
(2 rows)
```

## STANDARD

ISO/IEC 9075:1992 §11.10 to §11.17. A column dropped takes a table
constraint that reads it alone, even with RESTRICT [§11.15 SR4]. SQL-86
has no ALTER TABLE.

The other actions are of ISO/IEC 9075-2:2023:

- The actions of an identity column and DROP EXPRESSION are §11.20 to
  §11.22, Features T178, F384, F385 and F386. The drop of a column a
  generation expression references is §11.23 SR7f and GR3.
- ADD PERIOD and DROP PERIOD are §11.27 and §11.28, Features T181 and
  T502. What a period keeps of its columns is §11.23 SR6 and §11.26
  SR10.
- ADD and DROP SYSTEM VERSIONING are §11.29 and §11.30, Feature T180.
  The start ADD PERIOD FOR SYSTEM_TIME gives the rows there are is the
  transaction timestamp [Annex B, IV181].
- SET NOT NULL and DROP NOT NULL are §11.15 and §11.16, Feature F383,
  and SET DATA TYPE is §11.19, Feature F382.
- ADD SCOPE and DROP SCOPE are §11.17 and §11.18.

SET, USING, RESEAL, RENAME COLUMN, RENAME TO, ATTACH PARTITION and
DETACH PARTITION are extensions, and SQL:2023 renames no column or
table.

## SEE ALSO

[CREATE TABLE](create-table.md), [DROP TABLE](drop-table.md),
[ALTER DOMAIN](alter-domain.md), [ALTER SEQUENCE](alter-sequence.md), [CREATE VIEW](create-view.md),
[Temporary Tables](../../user/09-temporary-tables.md),
[Appendix G](../../appendix/g-table-options.md),
[Partitioned Tables](../24-partitioning.md)
