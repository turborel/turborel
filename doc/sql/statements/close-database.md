# CLOSE DATABASE

[Statements](README.md)

## NAME

CLOSE DATABASE: close a database the server serves beside its default *(extension)*

## SYNOPSIS

```
<close database statement> ::= CLOSE DATABASE <database name>

<database name> ::= <identifier>
```

## DESCRIPTION

CLOSE DATABASE closes the database of the `<database name>`, one the
server serves beside its default. The server first takes no new
connection to it. Then it ends each connection the database has, as
[END CONNECTION](end-connection.md) does, each rolled back, and its
client told at its next request:

```
turborel: SQLCODE -919 (SQLSTATE 08006): the server's operator ended the connection
```

Once every one has ended, the database is closed, cleanly, as a server
stopping closes its own. One whose log failed, as on a full disk, is
closed as a crash leaves it, and recovers as it is opened again. Either
way its directory's lock is let go by the time CLOSE DATABASE returns,
and so it is too when the close fails, the database then shown FAILED
with why. The other databases, and the default, are
served throughout. CLOSE DATABASE returns once the database is closed.

A database the default's setting SERVER.DATABASES lists stays listed,
closed, until [OPEN DATABASE](open-database.md) opens it again, and a
server started again opens it. One a program served of its own is
forgotten. A database closed already is left so. The name is read as an
`<identifier>` is, a regular one folded to upper case.

CLOSE DATABASE changes nothing of the default and is not logged, so it
may run in a transaction, which goes on. It is not the cursor statement
[CLOSE](close.md), which a cursor named DATABASE still takes.

## RULES

1. Its user is the owner of the server's default database.
2. The session is of the server's default.
3. SERVER.DATABASES lists the `<database name>`, or the server serves a
   database of that name.
4. The database is not being opened or closed.

## PRIVILEGES

The default's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -104 | Its user is not the default's owner |
| 08003 | -919 | The session is of a database served beside the default, or of no server |
| 08003 | -919 | No database of the name is listed or served |
| 08003 | -919 | The database is being opened or closed |

## EXAMPLES

Run by the default's owner, ANN, of a server whose SERVER.DATABASES lists
SALES, open:

```sql
CLOSE DATABASE SALES;
SELECT NAME, STATE, CONNECTIONS FROM INFORMATION_SCHEMA.DATABASES;
```

```
OK
 NAME                                                         | STATE   |          CONNECTIONS
--------------------------------------------------------------+---------+----------------------
 SALES                                                        | CLOSED  |                    0
(1 row)
```

## STANDARD

An extension: no standard opens or closes a database of a server.

## SEE ALSO

[OPEN DATABASE](open-database.md), [END CONNECTION](end-connection.md),
[INFORMATION_SCHEMA.DATABASES](../07-information-schema.md#this-implementations-own-views-extension),
[Several databases in one server](../../operator/03-databases.md#several-databases-in-one-server)
