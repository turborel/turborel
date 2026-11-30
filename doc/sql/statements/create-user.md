# CREATE USER

[Statements](README.md)

## NAME

CREATE USER: define a user of the database *(extension)*

## SYNOPSIS

```
<user definition> ::=
    CREATE USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
```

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

CREATE USER is made at once, apart from any transaction, so no ROLLBACK
undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. No user has the identifier, and no role ([CREATE ROLE](create-role.md)).
4. The database has a credentials plug-in to make a verifier. A server
   always has one.

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -102 | PASSWORD, or its literal, is not written |
| 42000 | -103 | A user, or a role, has the identifier |
| 42000 | -104 | Its user is not the database's owner |
| TB910 | -910 | An embedded database has no credentials plug-in |

## EXAMPLES

Run by ANN, the database's owner, of users ANN and BOB and the role
CLERK:

```sql
CREATE USER CAROL WITH PASSWORD 'correct horse';
SELECT * FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME;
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

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
makes a user. Which identifiers are authorization identifiers is
implementation-defined [ISO/IEC 9075:1992 §5.4].

## SEE ALSO

[ALTER USER](alter-user.md), [DROP USER](drop-user.md),
[SET SESSION AUTHORIZATION](set-session-authorization.md),
[GRANT](grant.md), [CONNECT](connect.md),
[Users and Authentication](../../operator/05-users.md)
