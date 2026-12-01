# OPEN DATABASE

[Statements](README.md)

## NAME

OPEN DATABASE: open a database the server's configuration lists *(extension)*

## SYNOPSIS

```
<open database statement> ::= OPEN DATABASE <database name>

<database name> ::= <identifier>
```

## DESCRIPTION

OPEN DATABASE opens the database of the `<database name>`, which the
default's setting SERVER.DATABASES lists, from the directory it gives,
and serves it beside the default. A database that stopped without
closing is recovered as it opens, and OPEN DATABASE returns once it is
open and its clients are served, or with why it could not be opened. A
database that could not be opened is shown FAILED in
INFORMATION_SCHEMA.DATABASES, with why, and is served by none until it
is opened again. The other databases, and the default, are served
throughout.

A database open already is left so. The name is read as an
`<identifier>` is, a regular one folded to upper case. A client reaches
the database by naming it as it connects
([Connecting](../../client/04-library-connections.md)).

OPEN DATABASE changes nothing of the default and is not logged, so it
may run in a transaction, which goes on. The server keeps no record of
it, so a server started again opens what SERVER.DATABASES lists. It is
not the cursor statement [OPEN](open.md), which a cursor named DATABASE
still takes.

## RULES

1. Its user is the owner of the server's default database.
2. The session is of the server's default.
3. SERVER.DATABASES lists the `<database name>`.
4. The database is not being opened or closed.

## PRIVILEGES

The default's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -104 | Its user is not the default's owner |
| 08003 | -919 | The session is of a database served beside the default, or of no server |
| 08003 | -919 | SERVER.DATABASES lists no database of the name |
| 08003 | -919 | The database is being opened or closed |

A failure of the database's opening, as of its recovery, is told as it
is raised, as [Recovery after a crash](../../operator/03-databases.md#recovery-after-a-crash)
tells.

## EXAMPLES

Run by the default's owner, ANN, of a server whose SERVER.DATABASES lists
SALES, closed:

```sql
OPEN DATABASE SALES;
SELECT NAME, STATE, CONNECTIONS FROM INFORMATION_SCHEMA.DATABASES;
OPEN DATABASE HR;
```

```
OK
 NAME                                                         | STATE   |          CONNECTIONS
--------------------------------------------------------------+---------+----------------------
 SALES                                                        | OPEN    |                    0
(1 row)
turborel: SQLCODE -919 (SQLSTATE 08003): the server serves no database HR, and SERVER.DATABASES lists none (at character 14)
```

## STANDARD

An extension: no standard opens or closes a database of a server.

## SEE ALSO

[CLOSE DATABASE](close-database.md),
[INFORMATION_SCHEMA.DATABASES](../07-information-schema.md#this-implementations-own-views-extension),
[Several databases in one server](../../operator/03-databases.md#several-databases-in-one-server)
