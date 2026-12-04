# END CONNECTION

[Statements](README.md)

## NAME

END CONNECTION: end a connection of the server *(extension)*

## SYNOPSIS

```
<end connection statement> ::= END CONNECTION <connection identifier>

<connection identifier> ::= <unsigned integer>
```

## DESCRIPTION

END CONNECTION ends the connection of the `<connection identifier>`,
its ID in INFORMATION_SCHEMA.CONNECTIONS. The statement it runs, if any,
is canceled. Then the connection is closed and its session rolled
back, as one lost is. Its client is told:

```
turborel: SQLCODE -919 (SQLSTATE 08006): the server's operator ended the connection
```

It returns at once, and the connection ends as soon as what it runs
stops. It changes no definition and is not logged, so it may run in a
transaction, which goes on. A session that ends its own connection is
ended so too.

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
*(extension)*, ends the connections of the users it manages ([Managing
users without the owner](../../operator/05-users.md#managing-users-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -104 | Its user is neither the database's owner nor a holder of USER_ADMIN |
| 42T01 | -104 | Its user is a holder of USER_ADMIN, and the connection is of a user it does not manage or reach, or still logging in |
| 42T01 | -104 | Its user holds OPERATOR and not USER_ADMIN |
| 08003 | -919 | No connection of that ID is served, or, to a holder, the server tells no user of it |

The connection running END CONNECTION is not lost by an 08003, as the
connection it names is another.

## EXAMPLES

Run by the database's owner, ANN, connected as connection 1, beside
BOB's, connection 2:

```sql
END CONNECTION 2;
END CONNECTION 9;
```

```
OK
turborel: SQLCODE -919 (SQLSTATE 08003): no connection 9 is served (at character 15)
```

## STANDARD

An extension: no standard has a statement that ends another session's
connection.

## SEE ALSO

[CANCEL CONNECTION](cancel-connection.md), [DISCONNECT](disconnect.md),
[Connections](../../operator/06-network.md#ending-a-connection)
