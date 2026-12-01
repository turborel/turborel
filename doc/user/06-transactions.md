# Transactions

[Contents](README.md)

## When a transaction begins and ends

A transaction is the statements whose changes are made together, or not
at all. The first statement that reads or changes data begins one.
[COMMIT](../sql/statements/commit.md) ends it, its changes made lasting
and seen by all. [ROLLBACK](../sql/statements/rollback.md) ends it, its
changes undone. A statement that fails is undone alone, and the
transaction goes on.

A COMMIT once done survives a crash, with two exceptions.

- The session set LOG.COMMIT_SYNC OFF, so as not to wait for the log.
  The commit then survives only once the log is next synced, within
  LOG.SYNC_AFTER_MS ([Settings](../operator/04-settings.md#a-sessions-own)).
- The database's LOG.DURABILITY is NONE. A failure of the system may
  then lose it ([Databases](../operator/03-databases.md#recovery-after-a-crash)).

Definitions, as CREATE SCHEMA and CREATE TABLE, run within the
transaction too, and are undone by ROLLBACK. The statements of users and
indexes are made at once, apart from any transaction.

## Savepoints

A savepoint is a named place in a transaction.
[SAVEPOINT](../sql/statements/savepoint.md) establishes one, and
[ROLLBACK TO SAVEPOINT](../sql/statements/rollback.md) cancels every
change made since, to data and to definitions, while the transaction
goes on. The savepoint stays, to be gone back to again, and those
established after it are destroyed.
[RELEASE SAVEPOINT](../sql/statements/release-savepoint.md) destroys a
savepoint and those after it, keeping the changes. COMMIT and ROLLBACK
destroy them all. Here only the first row is committed:

```sql
CREATE TABLE PARCELS (ID INTEGER, STATUS VARCHAR(10));
INSERT INTO PARCELS VALUES (1, 'new');
SAVEPOINT FIRST_PARCEL;
INSERT INTO PARCELS VALUES (2, 'new');
ROLLBACK TO SAVEPOINT FIRST_PARCEL;
COMMIT;
SELECT ID, STATUS FROM PARCELS;
```

```
OK
OK
OK
OK
OK
OK
           ID | STATUS
--------------+------------
            1 | new
(1 row)
```

Going back also closes the session's open cursors, and the locks taken
since stay held until the transaction ends
([ROLLBACK](../sql/statements/rollback.md)). A routine, an ATOMIC
compound statement or a trigger may keep savepoints of its own, apart
from its caller's ([SAVEPOINT](../sql/statements/savepoint.md)).

## Isolation levels

A transaction is READ COMMITTED unless [SET
TRANSACTION](../sql/statements/set-transaction.md) or the setting
TRANSACTION.ISOLATION says otherwise
([Appendix C](../appendix/c-settings.md)). Each of its statements reads
a snapshot, the database as of when that statement began, so readers
never wait for writers, nor writers for readers. While the session has a
cursor open, a statement reads the snapshot it has instead.

SERIALIZABLE reads and writes as if no other transaction ran at the same
time. It reads one snapshot, taken as it began, and checks that snapshot
again as it commits. It is the level the SQL standard makes the default,
and `SET DATABASE TRANSACTION.ISOLATION = 'SERIALIZABLE'` makes it this
database's. REPEATABLE READ reads one snapshot and checks nothing as it
commits, and READ UNCOMMITTED reads as READ COMMITTED does.

## Conflicts

Two transactions that would change one row are not both let at once. On
a server the second waits for the first to end. If the first rolled back,
the second changes the row as it found it. If the first committed, at READ
COMMITTED the second checks its WHERE clause against the row the first
left, and changes that row, its new values computed from it, or leaves it.
At REPEATABLE READ and SERIALIZABLE it is refused instead, SQLSTATE TB911
([Appendix A](../appendix/a-sqlstate.md)), and the statement may run
again in a new transaction.

```
-- in one session, SALARY being 7200:
UPDATE EMPLOYEES SET SALARY = SALARY + 100 WHERE ID = 1;
-- in another, before the first commits; it waits:
UPDATE EMPLOYEES SET SALARY = SALARY + 1 WHERE ID = 1;
-- in the first:
COMMIT;
-- in the second, its UPDATE done:
COMMIT;
SELECT SALARY FROM EMPLOYEES WHERE ID = 1;
```

```
      SALARY
-------------
     7301.00
(1 row)
```

`SET LOCKS.WAIT = 'OFF'` refuses the second at once instead
([SET](../sql/statements/set-setting.md),
[Appendix C](../appendix/c-settings.md)). A database no server serves
does so by default, since a program driving its sessions from one thread
could never let the first end.

```
turborel: SQLCODE -911 (SQLSTATE TB911): a row it would change was changed by a transaction this one does not see, or is being changed; run the transaction again
```

Two transactions each waiting for a row the other changed would wait
forever. So the second to wait is refused at once, SQLSTATE TB911, and
only its statement is undone. LOCKS.TIMEOUT_MS bounds any wait. A
positioned UPDATE or DELETE, and a referential action, waits too, but is
refused if the first committed. A commit that could not keep the
transactions serializable is refused, SQLSTATE 40001, the transaction
rolled back, to be run again.

A transaction one of whose statements a conflict refused (TB911), or
failed with a rollback (class 40), is taken for failed. Its session's end
rolls it back, whatever SESSION.COMMIT_AT_END says. A transaction can
also be left able only to roll back. That is so when a statement of it
failed and could not be undone whole, as a DROP COLLATION that had
changed one table after another before it failed. Its COMMIT then rolls
it back, SQLCODE -913. One that wrote a table to which an index was
added since cannot commit either. It is refused, SQLCODE -911, and runs
again in a new transaction.

A SERIALIZABLE commit is checked against what the transaction read, and
refused if a transaction that committed meanwhile changed it. A row read
by its key counts as itself. A read through an index counts as every row
its condition could find, those added or changed to match since
included. A read through an `rtree` index of a spatial relationship
counts as the rows whose geometries' envelopes meet the window it
searched, with a distance's window widened by its limit, and a row moved
into it or out of it included
([Spatial Data](../sql/10-spatial.md#the-rtree-index-method)). A scan of a
whole table counts as every row. Past the table option
TRANSACTIONS.TRACKED_ROWS ([Appendix G](../appendix/g-table-options.md)),
a transaction's rows and conditions in a table count as the whole table,
and its windows as one rectangle holding them all. Either may refuse a
commit that need not be, and neither lets through one that must not be.

## Transactions on replicas

A database kept by a group of replicas commits on its primary. A
session on a backup replica reads what the backup has applied, which
may not yet hold a commit just made on the primary.
REPLICATION.READ_AFTER makes the session wait for it
([Replication](../operator/09-replication.md#serving)).

The primary may change, after a failure or because the operator moved
it ([Moving the primary](../operator/09-replication.md#moving-the-primary)).
A transaction open on the old primary is then lost, and its session
fails with SQLSTATE 08006, a lost connection. One whose COMMIT had not
returned may have committed or not, and is looked for once connected
again. The client connects again and finds the new primary.

A query may read parts of its tables on the other members of the group
as well ([Spreading Queries](../operator/12-spreading.md)). Each member
reads them at the query's own snapshot, so the query sees what it would
see read on its own node alone, and nothing its transaction does not.

## Read-only transactions

`SET TRANSACTION READ ONLY` makes the next transaction read only. A
change, or a definition, is refused.

```sql
SET TRANSACTION READ ONLY;
UPDATE EMPLOYEES SET SALARY = 1 WHERE ID = 2;
```

```
OK
turborel: SQLCODE -917 (SQLSTATE 25000): the transaction is READ ONLY [ISO/IEC 9075:1992 §13.10 GR1]
```

The database's operator may make the whole database read only for a
while, by DATABASE.READ_ONLY. Every change is then refused, with SQLSTATE
25006, queries go on, and each session's status SERVER_READ_ONLY is YES
until the operator turns it off
([A read-only database](../operator/03-databases.md#a-read-only-database)).
A transaction that changed the database before is refused at its COMMIT,
and rolled back.

## See also

[COMMIT](../sql/statements/commit.md),
[ROLLBACK](../sql/statements/rollback.md),
[SAVEPOINT](../sql/statements/savepoint.md), [SET
TRANSACTION](../sql/statements/set-transaction.md) and
[Replication](../operator/09-replication.md).

Next, [Constraints](07-constraints.md).
