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
The literal is the copy's directory in the same store. The copy is the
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

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. The database's files are kept in a store.
4. Nothing is at the copy's directory in the store.
5. A checkpoint kept and the log after it reach the point.
6. A timestamp string writes a timestamp.

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 22007 | -301 | The timestamp string writes no timestamp |
| 25000 | -917 | The session has a transaction open |
| 42000 | -104 | Its user is not the database's owner |
| TB910 | -910 | The database is not kept in a store, or something is at the copy's directory |
| TBB02 | -910 | No checkpoint kept and the log after it reach the point |
| TB915 | -915 | The store cannot be read or written |

## EXAMPLES

Run by ANN, the database's owner, of a database kept in a store:

```sql
CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE ACCOUNTS (ID INTEGER PRIMARY KEY, BALANCE DECIMAL(10,2));
INSERT INTO ACCOUNTS VALUES (1, 100.00), (2, 250.00);
COMMIT;
CREATE DATABASE COPY 'copies/monday';
SELECT COPY_LOCATION, TIMELINE, SETTLED FROM INFORMATION_SCHEMA.DATABASE_COPIES;
COMMIT;
CREATE DATABASE COPY 'copies/monday';
CREATE DATABASE COPY 'copies/never' AS OF POSITION 0;
```

```
OK
OK
OK
OK
 COPY_LOCATION                                                | TIMELINE | SETTLED
--------------------------------------------------------------+----------+---------
 copies/monday                                                |        2 | NO
(1 row)
OK
turborel: SQLCODE -910 (SQLSTATE TB910): something is at copies/monday already (at character 21)
turborel: SQLCODE -910 (SQLSTATE TBB02): no checkpoint kept and the log after it reach position 0 (at character 21)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
copies a database.

## SEE ALSO

[DROP DATABASE COPY](drop-database-copy.md),
[CREATE RESTORE POINT](create-restore-point.md),
[Stores and Copies](../../operator/12-stores.md)
