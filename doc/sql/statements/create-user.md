# CREATE USER

[Statements](README.md)

## NAME

CREATE USER: define a user of the database *(extension)*

## SYNOPSIS

```
<user definition> ::=
    CREATE USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
    [ <user limit>... ]

<user limit> ::=
      <limited resource> LIMIT <unsigned integer>
    | NO <limited resource> LIMIT

<limited resource> ::= CONNECTION | STATEMENT | WORKER
```

STATEMENT, WORKER and LIMIT are non-reserved words, and CONNECTION and
NO are key words ([Appendix B](../../appendix/b-key-words.md)).

## DESCRIPTION

CREATE USER makes a user. A user is an authorization identifier that a client of
the server may prove it is, by the password given. The database keeps
no password, only a verifier made of it, from which the password cannot
be found sooner than by guessing.

A user is a name a client signs in as. What it may do is the privileges
granted to its authorization identifier, as to any. A session the host
program of an embedded database starts may be of any identifier, a user
or not. Every client of a server proves it is a user, unless the
server's setting [SERVER.TRUST_LOCAL](../../appendix/c-settings.md) is
ON, not its default, which trusts a client of its own machine as whoever
it says it is ([Users and Authentication](../../operator/05-users.md)).

The authorization identifier is an identifier. A regular one, such as
`carol`, is folded to upper case, CAROL. A delimited one, such as
`"carol"`, is taken as written. INFORMATION_SCHEMA.USERS lists the users
to the owner, and to any other user itself alone.

A `<user limit>` gives the user a limit *(extension)*. CONNECTION LIMIT
is the most connections of a server it may hold at once, STATEMENT LIMIT
the most statements its sessions may run at once, and WORKER LIMIT the
most of the executor's workers that may serve its statements at once. A
limit may be 0. NO names a resource with no limit, as one not named has
none. Each is kept with the user, logged and replicated, and shown in
INFORMATION_SCHEMA.USERS and in a server's CONNECTIONS. [ALTER
USER](alter-user.md) changes them, and [Limits of a
user](../../operator/05-users.md#limits-of-a-user) says how each is
enforced.

CREATE USER is made at once, apart from any transaction, so no ROLLBACK
undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. No user has the identifier, and no role ([CREATE ROLE](create-role.md)).
4. The database has a credentials plug-in to make a verifier. A server
   always has one.
5. A `<user limit>` names each resource once, and its number is at most
   4294967295.

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 0A000 | -900 | A limit is past 4294967295 |
| 25000 | -917 | The session has a transaction open |
| 42000 | -102 | PASSWORD, or its literal, is not written, or a `<user limit>` is not whole |
| 42000 | -103 | A user, or a role, has the identifier, or a `<user limit>` names a resource twice |
| 42000 | -104 | Its user is not the database's owner |
| TB910 | -910 | An embedded database has no credentials plug-in |

## EXAMPLES

Run by ANN, the database's owner, of users ANN and BOB and the role
CLERK:

```sql
CREATE USER CAROL WITH PASSWORD 'correct horse';
SELECT USER_NAME, IS_OWNER, CREATE_ROLE FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME;
COMMIT;
CREATE USER BOB PASSWORD 'x';
CREATE USER DAVE;
CREATE USER CLERK PASSWORD 'x';
```

```
OK
 USER_NAME                                                    | IS_OWNER | CREATE_ROLE
--------------------------------------------------------------+----------+-------------
 ANN                                                          | YES      | YES
 BOB                                                          | NO       | NO
 CAROL                                                        | NO       | NO
(3 rows)
OK
turborel: SQLCODE -103 (SQLSTATE 42000): a user BOB exists already (at character 12)
turborel: SQLCODE -102 (SQLSTATE 42000): expected PASSWORD, found end of statement (at character 16)
turborel: SQLCODE -103 (SQLSTATE 42000): CLERK is a role's name, which no user takes (at character 12)
```

Run by BOB:

```sql
CREATE USER DAVE PASSWORD 'x';
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): only the database's owner runs a user statement, and BOB is not it
```

Run by ANN, a user of limits:

```sql
CREATE USER EVE PASSWORD 'x' CONNECTION LIMIT 4 STATEMENT LIMIT 2;
SELECT USER_NAME, CONNECTION_LIMIT, STATEMENT_LIMIT, WORKER_LIMIT FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'EVE';
COMMIT;
CREATE USER FRED PASSWORD 'x' WORKER LIMIT 1 WORKER LIMIT 2;
```

```
OK
 USER_NAME                                                    |     CONNECTION_LIMIT |      STATEMENT_LIMIT |         WORKER_LIMIT
--------------------------------------------------------------+----------------------+----------------------+----------------------
 EVE                                                          |                    4 |                    2 |                 NULL
(1 row)
OK
turborel: SQLCODE -103 (SQLSTATE 42000): [EXTENSION] RULES.md D1485: a <user limit> names each resource once (at character 45)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
makes a user, nor a limit of one. Which identifiers are authorization identifiers is
implementation-defined [ISO/IEC 9075:1992 §5.4].

## SEE ALSO

[ALTER USER](alter-user.md), [DROP USER](drop-user.md),
[SET SESSION AUTHORIZATION](set-session-authorization.md),
[GRANT](grant.md), [CONNECT](connect.md),
[Users and Authentication](../../operator/05-users.md)
