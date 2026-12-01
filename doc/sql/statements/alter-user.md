# ALTER USER

[Statements](README.md)

## NAME

ALTER USER: give a user a new password or new limits, or allow it to create roles *(extension)*

## SYNOPSIS

```
<alter user statement> ::=
      ALTER USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
    | ALTER USER <authorization identifier> [ NO ] CREATE ROLE
    | ALTER USER <authorization identifier> <user limit>...
```

A `<user limit>` is as [CREATE USER](create-user.md) gives it.

## DESCRIPTION

ALTER USER gives a user a new password. The clients that sign in as it
from then on prove it by that one. Sessions already signed in go on, as
they proved who they are as they signed in.

ALTER USER ... CREATE ROLE allows the user to create roles (see
[CREATE ROLE](create-role.md)), and NO CREATE ROLE allows it no more.
The database's owner may always. INFORMATION_SCHEMA.USERS shows who may,
in CREATE_ROLE. The roles a user created stay when it is allowed no
more, and when it is dropped.

ALTER USER with a `<user limit>` sets each limit it names, and NO takes
one away. The limits it does not name stay. INFORMATION_SCHEMA.USERS
shows them, in CONNECTION_LIMIT, STATEMENT_LIMIT and WORKER_LIMIT.

A limit lowered below what the user holds takes nothing away. Its
connections stay open and its statements run on to their end, each
using the workers it has. What it opens or starts from then on is
refused, or for workers waits for a place, until it holds less than the
new limit ([Limits of a user](../../operator/05-users.md#limits-of-a-user)).

It is made at once, apart from any transaction, so no ROLLBACK undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. The user exists.
4. Of a password, the database has a credentials plug-in to make a
   verifier. A server always has one.
5. A `<user limit>` names each resource once.

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 0A000 | -900 | A limit is past 4294967295 |
| 25000 | -917 | The session has a transaction open |
| 42000 | -102 | PASSWORD, its literal, CREATE ROLE or a whole `<user limit>` is not written |
| 42000 | -103 | There is no such user, or a `<user limit>` names a resource twice |
| 42000 | -104 | Its user is not the database's owner |
| TB910 | -910 | An embedded database has no credentials plug-in |

## EXAMPLES

Run by ANN, the database's owner:

```sql
ALTER USER CAROL PASSWORD 'battery staple';
ALTER USER NOPE PASSWORD 'x';
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): there is no user NOPE (at character 11)
```

Who may create roles:

```sql
ALTER USER BOB CREATE ROLE;
ALTER USER CAROL NO CREATE ROLE;
ALTER USER BOB NO;
```

```
OK
OK
turborel: SQLCODE -102 (SQLSTATE 42000): expected CREATE ROLE or a <limited resource>, found end of statement (at character 17)
```

BOB's limits set, then changed:

```sql
ALTER USER BOB CONNECTION LIMIT 2 STATEMENT LIMIT 1;
ALTER USER BOB WORKER LIMIT 0 NO CONNECTION LIMIT;
SELECT USER_NAME, CONNECTION_LIMIT, STATEMENT_LIMIT, WORKER_LIMIT FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'BOB';
COMMIT;
ALTER USER BOB STATEMENT LIMIT;
```

```
OK
OK
 USER_NAME                                                    |     CONNECTION_LIMIT |      STATEMENT_LIMIT |         WORKER_LIMIT
--------------------------------------------------------------+----------------------+----------------------+----------------------
 BOB                                                          |                 NULL |                    1 |                    0
(1 row)
OK
turborel: SQLCODE -102 (SQLSTATE 42000): expected an <unsigned integer>, found end of statement (at character 30)
```

## STANDARD

An extension: no part of ISO/IEC 9075 has a statement that changes a
user, nor a limit of one. Which identifiers are authorization identifiers is
implementation-defined [ISO/IEC 9075:1992 §5.4].

## SEE ALSO

[CREATE USER](create-user.md), [DROP USER](drop-user.md),
[CREATE ROLE](create-role.md),
[ALTER DATABASE](alter-database.md),
[Users and Authentication](../../operator/05-users.md)
