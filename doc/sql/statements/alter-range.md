# ALTER RANGE

[Statements](README.md)

## NAME

ALTER RANGE: restore a cluster's range in place as of a point *(extension)*

## SYNOPSIS

```
<restore range statement> ::=
    ALTER RANGE <unsigned integer> RESTORE AS OF <copy point>

<copy point> ::=
    POSITION <unsigned integer>
  | TIMESTAMP <character string literal>
  | RESTORE POINT <identifier>
```

## DESCRIPTION

ALTER RANGE restores a range of a cluster in place, as it was at the
point, holding every transaction committed by it and none after
([The Cluster](../../operator/14-cluster.md#restoring-a-range-in-place)).
It is run on the compute node writing the range, and the number is that
range's. The range keeps its number, its log group, its page node and
its bounds. Its later history is undone.

The point is written as a copy's is
([CREATE DATABASE COPY](create-database-copy.md)). AS OF POSITION is
after the record at that position of the range's log, AS OF TIMESTAMP
before the first commit after the time, a timestamp string read in UTC
unless it writes its time zone, and AS OF RESTORE POINT just after the
restore point ([CREATE RESTORE POINT](create-restore-point.md)). A
point before the range's newest checkpoint needs an older one kept, as
CLUSTER.KEEP_SECONDS or CLUSTER.RANGE_KEEP_SECONDS keeps them. There is
no restore to the log's end, which would undo nothing.

The page node keeping the range does the restore, and it is whole or not
done. Once it is decided, it is finished, even after a crash of the
page node, whose next start finishes it before the range opens. Before
that the range is as it was.

The range's writer is fenced as the restore begins, so no commit lands
while it runs. When ALTER RANGE completes, the compute node writes the
restored range. Every session of the compute node and of the range's
followers, the one that ran ALTER RANGE among them, is ended. Its next
statement is refused with SQLSTATE 08006, and a transaction it had open
is rolled back, as a lost connection's is. Clients connect again. A
transaction of several ranges is undone only in the range restored.

A restore to a point before a split or a merge changed the range's
bounds is refused, as the range would then hold keys another range now
holds, or lack keys it now holds. The refusal names the position of the
change, and a restore to that position or later is allowed. A point the
log reaches only across an earlier restore of the range, or that an
earlier restore undid, is refused too, as the range's history since that
restore does not include it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or holds the role OPERATOR.
3. The database is a range a cluster's compute node writes, and the
   number is its range's.
4. A checkpoint kept and the log after it reach the point, and the point
   is no later than the log's end and now.
5. The range's bounds did not change after the point.
6. No restore of the range undid the point or lies between it and the
   checkpoint it is reached from.
7. A timestamp string writes a timestamp.

## PRIVILEGES

The database's owner's, or a user's granted the role OPERATOR
([Running the database without the owner](../../operator/05-users.md#running-the-database-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 0A000 | -900 | The database is no cluster's range |
| 08006 | -919 | A later statement of a session the restore ended |
| 22007 | -301 | The timestamp string writes no timestamp |
| 25000 | -917 | The session has a transaction open |
| 40003 | -919 | The page node's answer was lost, so whether the range was restored is not known until the compute node writes it again |
| 42000 | -104 | Its user is neither the database's owner nor a holder of OPERATOR |
| TB910 | -910 | The number is not the range the compute node writes, or the page node refused the restore |
| TBB02 | -910 | No checkpoint kept and the log after it reach the point, the point is past the log's end or now, the range's bounds changed after it, or a restore of the range undid it or lies before it |

## EXAMPLES

Run by ANN, the owner of a database that is no cluster's range, so the
statement is refused once it is run outside a transaction. The
cluster's own example is in
[The Cluster](../../operator/14-cluster.md#restoring-a-range-in-place).

```sql
CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE ORDERS (ID INTEGER PRIMARY KEY);
INSERT INTO ORDERS VALUES (1);
ALTER RANGE 1 RESTORE AS OF POSITION 40;
COMMIT;
ALTER RANGE 1 RESTORE AS OF POSITION 40;
```

```
OK
OK
turborel: SQLCODE -917 (SQLSTATE 25000): ALTER RANGE runs outside a transaction: commit or roll back first
OK
turborel: SQLCODE -900 (SQLSTATE 0A000): range 1 is restored on the compute node of a cluster's range, and this database is none (at character 12)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
restores a database or a part of one. The sessions it ends are refused
as after a lost connection, whose transaction is rolled back [ISO/IEC
9075-2:2023 §4.43.5], and a lost answer is SQLSTATE 40003, statement
completion unknown [ISO/IEC 9075-2:2023 §4.44].

## SEE ALSO

[CREATE DATABASE COPY](create-database-copy.md),
[CREATE RESTORE POINT](create-restore-point.md),
[The Cluster](../../operator/14-cluster.md)
