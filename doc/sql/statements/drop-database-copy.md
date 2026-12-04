# DROP DATABASE COPY

[Statements](README.md)

## NAME

DROP DATABASE COPY: drop a copy of the database and every file of its own *(extension)*

## SYNOPSIS

```
<drop copy statement> ::=
    DROP DATABASE COPY <character string literal>
```

## DESCRIPTION

DROP DATABASE COPY drops a copy made of the database by
[CREATE DATABASE COPY](create-database-copy.md). The literal is the
copy's directory, a relative one beside the database's. Every object of the copy's own goes from the store, and
the checkpoint it was made of is no longer kept for it, so the files the
database no longer reads are swept at its next checkpoint. The files of
the database the copy shared stay the database's.

A copy cut short as it was made, or as it was dropped, is dropped
whole. A copy that has copies of its own is not dropped until they are,
nor one open in the same process.

DROP DATABASE COPY is made at once, apart from any transaction, so no
ROLLBACK undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or holds the role OPERATOR.
3. The database's files are kept in a store.
4. The directory is of a copy of the database.
5. The copy has no copy of its own, and is not open in the same process.

## PRIVILEGES

The database's owner's, or a user's granted the role OPERATOR
([Running the database without the owner](../../operator/05-users.md#running-the-database-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -104 | Its user is neither the database's owner nor a holder of OPERATOR |
| TB910 | -910 | The database is not kept in a store, the directory is of no copy of it, or the copy has copies or is open |
| TB915 | -915 | The store cannot be written |

## EXAMPLES

Run by ANN, the database's owner, of a database kept in a store:

```sql
CREATE DATABASE COPY 'copies/friday';
DROP DATABASE COPY 'copies/friday';
SELECT COUNT(*) AS COPIES FROM INFORMATION_SCHEMA.DATABASE_COPIES WHERE COPY_LOCATION LIKE '%friday';
DROP DATABASE COPY 'copies/friday';
```

```
OK
OK
               COPIES
----------------------
                    0
(1 row)
turborel: SQLCODE -917 (SQLSTATE 25000): DROP DATABASE COPY runs outside a transaction: commit or roll back first
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
drops a copy of a database.

## SEE ALSO

[CREATE DATABASE COPY](create-database-copy.md),
[Stores and Copies](../../operator/12-stores.md)
