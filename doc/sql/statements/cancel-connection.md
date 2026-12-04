# CANCEL CONNECTION

[Statements](README.md)

## NAME

CANCEL CONNECTION: cancel what a connection of the server runs *(extension)*

## SYNOPSIS

```
<cancel connection statement> ::= CANCEL CONNECTION <connection identifier>

<connection identifier> ::= <unsigned integer>
```

## DESCRIPTION

CANCEL CONNECTION cancels the statement that the connection of the
`<connection identifier>` runs, as its client's own cancel does. That
statement fails (SQLCODE -920, SQLSTATE TB920) and is undone, and its
session, its transaction among it, goes on. A connection running
nothing is not changed. The identifier is the connection's ID in
INFORMATION_SCHEMA.CONNECTIONS.

It changes no definition and is not logged, so it may run in a
transaction, which goes on.

CANCEL is a non-reserved word ([Appendix B](../../appendix/b-key-words.md)).

## RULES

1. Its user is the database's owner, or a holder of USER_ADMIN.
2. A server serving the database serves a connection of that ID.
3. Of a holder of USER_ADMIN, the connection is of a user it manages,
   neither the owner, a holder nor itself, and is past logging in. The
   user is not protected by the owner, and holds neither BACKUP nor
   MONITOR, nor a role, a schema, the right to create roles or a
   privilege the holder does not hold.

## PRIVILEGES

The database's owner. A holder of USER_ADMIN, the role the owner grants
*(extension)*, cancels the connections of the users it manages ([Managing
users without the owner](../../operator/05-users.md#managing-users-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -104 | Its user is neither the database's owner nor a holder of USER_ADMIN |
| 42T01 | -104 | Its user is a holder of USER_ADMIN, and the connection is of a user it does not manage or reach, or still logging in |
| 42T01 | -104 | Its user holds OPERATOR and not USER_ADMIN |
| 08003 | -919 | No connection of that ID is served, or, to a holder, the server tells no user of it |

## EXAMPLES

Run by the database's owner, ANN, connected as connection 1, beside
BOB's, connection 2:

```sql
SELECT ID, USER_NAME FROM INFORMATION_SCHEMA.CONNECTIONS ORDER BY ID;
CANCEL CONNECTION 2;
```

```
                   ID | USER_NAME
----------------------+--------------------------------------------------------------
                    1 | ANN
                    2 | BOB
(2 rows)
OK
```

## STANDARD

An extension: no part of ISO/IEC 9075 has a statement that cancels
what another connection runs.

## SEE ALSO

[END CONNECTION](end-connection.md),
[Connections](../../operator/06-network.md#ending-a-connection)
