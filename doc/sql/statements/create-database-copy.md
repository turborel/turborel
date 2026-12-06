# CREATE DATABASE COPY

[Statements](README.md)

## NAME

CREATE DATABASE COPY: make a copy of the database as of a point, sharing its files *(extension)*

## SYNOPSIS

```
<create copy statement> ::=
    CREATE DATABASE COPY <character string literal> [ AS OF <copy point> ]

<copy point> ::=
    POSITION <unsigned integer>
  | TIMESTAMP <character string literal>
  | RESTORE POINT <identifier>
```

## DESCRIPTION

CREATE DATABASE COPY makes a copy of a database whose files are kept in
a store, STORAGE.STORE ([Stores and Copies](../../operator/12-stores.md)).
The literal is the copy's directory in the same store, and a relative
one is beside the database's directory, in its parent. The copy is the
database as it was at the point, holding every transaction committed by
it and none after, as the database would after a crash there.

The copy's files are those of a checkpoint the store keeps, shared with
the database and never written by either again, and the log's records
from that checkpoint to the point. So a copy of a large database is made
in about the time of a small one's, and opened so. Each later change of
the copy writes pages of its own, and the database's later changes do
not show through.

With no point, the copy is of the log's end, after a checkpoint. AS OF
POSITION is after the record at that position of the log. AS OF
TIMESTAMP is before the first commit after the time, a timestamp string
read in UTC unless it writes its time zone. AS OF RESTORE POINT is just
after the restore point ([CREATE RESTORE POINT](create-restore-point.md)).
A point before the newest checkpoint needs an older one kept, as
STORAGE.RETAIN_SECONDS keeps them.

The copy is a database of its own, opened as any is from its directory,
and its first opening recovers it to the point and begins its own
timeline. INFORMATION_SCHEMA.DATABASE_COPIES shows each copy of the
database, and DROP DATABASE COPY drops one.

On a cluster's compute node, a copy of its range whose directory names
a range, `range` and its number, beside the range's own, is that range,
made by the page node keeping the range and kept there, with a log group
of its own ([The Cluster](../../operator/14-cluster.md#copies-of-a-range)).
Any other copy is refused there, as the compute node keeps what it
writes in memory, over its page node's pages, so a copy made there would
be lost as the node stops.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or holds the role OPERATOR.
3. The database's files are kept in a store.
4. Nothing is at the copy's directory in the store.
5. A checkpoint kept and the log after it reach the point.
6. A timestamp string writes a timestamp.
7. The database is not a range a cluster's compute node writes, or the
   copy's directory names a range no node keeps.

## PRIVILEGES

The database's owner's, or a user's granted the role OPERATOR
([Running the database without the owner](../../operator/05-users.md#running-the-database-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 0A000 | -900 | The database is a range a cluster's compute node writes, and the copy's directory names no range |
| 22007 | -301 | The timestamp string writes no timestamp |
| 25000 | -917 | The session has a transaction open |
| 42000 | -104 | Its user is neither the database's owner nor a holder of OPERATOR |
| TB910 | -910 | The database is not kept in a store, something is at the copy's directory, or a node keeps the range it names |
| TBB02 | -910 | No checkpoint kept and the log after it reach the point |
| TB915 | -915 | The store cannot be read or written |

## EXAMPLES

Run by ANN, the database's owner, of a database kept in a store. The
copy `copies/monday` is beside the database's directory.

```sql
CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE ACCOUNTS (ID INTEGER PRIMARY KEY, BALANCE DECIMAL(10,2));
INSERT INTO ACCOUNTS VALUES (1, 100.00), (2, 250.00);
COMMIT;
CREATE DATABASE COPY 'copies/monday';
SELECT TIMELINE, SETTLED FROM INFORMATION_SCHEMA.DATABASE_COPIES;
CREATE DATABASE COPY 'copies/tuesday';
COMMIT;
CREATE DATABASE COPY 'copies/never' AS OF POSITION 0;
```

```
OK
OK
OK
OK
             TIMELINE | SETTLED
----------------------+---------
                    2 | NO
(1 row)
turborel: SQLCODE -917 (SQLSTATE 25000): CREATE DATABASE COPY runs outside a transaction: commit or roll back first
OK
turborel: SQLCODE -910 (SQLSTATE TBB02): no checkpoint kept and the log after it reach position 0 (at character 21)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
copies a database.

## SEE ALSO

[DROP DATABASE COPY](drop-database-copy.md),
[CREATE RESTORE POINT](create-restore-point.md),
[Stores and Copies](../../operator/12-stores.md),
[The Cluster](../../operator/14-cluster.md)
