# Temporary Tables

[Contents](README.md)

## Global and created local temporary tables

A temporary table is defined as any table is, but each session has rows
of its own of it. No other session sees them, and they are gone when the
session ends. CREATE GLOBAL TEMPORARY TABLE or CREATE LOCAL TEMPORARY
TABLE defines one, in a schema, for every session ([CREATE
TABLE](../sql/statements/create-table.md)).

## Declared local temporary tables

A session may declare a table of its own, named MODULE.T, in no schema,
gone when the session ends ([DECLARE LOCAL TEMPORARY
TABLE](../sql/statements/declare-local-temporary-table.md)).

## ON COMMIT

ON COMMIT DELETE ROWS, the default, empties a session's rows as each
transaction ends. ON COMMIT PRESERVE ROWS keeps them until the session
ends.

```sql
CREATE GLOBAL TEMPORARY TABLE CART (ITEM VARCHAR(20), QTY INTEGER);
CREATE GLOBAL TEMPORARY TABLE NOTES (TEXT VARCHAR(40)) ON COMMIT PRESERVE ROWS;
COMMIT;
INSERT INTO CART VALUES ('bolt', 10);
INSERT INTO NOTES VALUES ('kept');
SELECT COUNT(*) FROM CART;
COMMIT;
SELECT COUNT(*) FROM CART;
SELECT TEXT FROM NOTES;
```

```
OK
OK
OK
OK
OK

----------------------
                    1
(1 row)
OK

----------------------
                    0
(1 row)
 TEXT
------------------------------------------
 kept
(1 row)
```

Another session, at the same time, finds NOTES empty, since its rows are
its own.

## Changing a temporary table

ALTER TABLE ADD COLUMN and DROP COLUMN change every session's rows of a
temporary table, the column added taking its default in each. Another
change, of a constraint or a default, changes no row, and is every
session's at once. The table's constraints, one added among them, are
checked of each session's rows. That session sees the other temporary
tables a constraint reads as its own rows of them.

Until the transaction altering the table ends, other sessions neither
read nor write their rows of it. The altering statement waits for none
of them. It is refused (SQLSTATE TB911, [Appendix
A](../appendix/a-sqlstate.md)) in two cases, and may be run again once
the other transaction ends, or in a new transaction ([ALTER
TABLE](../sql/statements/alter-table.md)).

- Another session's transaction has its rows of the table open.
- Another session committed rows of it after the altering transaction
  began.

CREATE INDEX on a temporary table gives each session an index of its own
rows, made as its next statement begins. A session whose transaction had
its rows open uses it once that transaction ends
([CREATE INDEX](../sql/statements/create-index.md)).

## Where the rows are kept

A session's rows of a temporary table are read and written through a
buffer pool. So are its indexes' entries, and the earlier versions of
the committed rows a transaction updates or deletes, kept until the
transaction ends. The pool is the lesser of the session's
MEMORY.WORK_BYTES ([Appendix C](../appendix/c-settings.md)) and 4 MiB.
It is reserved of the database's MEMORY.BUDGET_BYTES as a transaction of
the session first reads or writes the table.

What the pool does not hold is written to a spill file in the database's
`tmp/` directory, so a session's rows may be many times the budget. The
file is encrypted while the database encrypts anything, as other spill
files are. A page written once anything is encrypted is encrypted, even
though the file was made before. The file is removed as ON COMMIT DELETE
ROWS empties the rows and when the session ends. One a crash leaves is
removed as the database opens.

No change to the rows is logged, and none is recovered. A database kept
in memory keeps the file in memory too, out of its budget.

## See also

[CREATE TABLE](../sql/statements/create-table.md), [DECLARE LOCAL
TEMPORARY TABLE](../sql/statements/declare-local-temporary-table.md),
[ALTER TABLE](../sql/statements/alter-table.md) and
[Databases](../operator/03-databases.md).

Next, [Errors and Diagnostics](10-errors.md).
