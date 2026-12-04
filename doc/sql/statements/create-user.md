# CREATE USER

[Statements](README.md)

## NAME

CREATE USER: define a user of the database *(extension)*

## SYNOPSIS

```
<user definition> ::=
    CREATE USER <authorization identifier> [ WITH ]
    { PASSWORD <character string literal> [ OR CERTIFICATE ] | CERTIFICATE }
    [ <user property>... ]

<user property> ::= <user limit> | <default role>

<user limit> ::=
      <limited resource> LIMIT <unsigned integer>
    | NO <limited resource> LIMIT

<limited resource> ::= CONNECTION | STATEMENT | WORKER

<default role> ::=
      DEFAULT ROLE <role name>
    | NO DEFAULT ROLE
```

STATEMENT, WORKER, LIMIT, CERTIFICATE and ROLE are non-reserved words,
and CONNECTION, DEFAULT, NO and OR are key words ([Appendix B](../../appendix/b-key-words.md)).

## DESCRIPTION

CREATE USER makes a user. A user is an authorization identifier that a client of
the server may prove it is, by the password given, or by a certificate.
The database keeps no password, only a verifier made of it, from which
the password cannot be found sooner than by guessing.

How the user signs in is named *(extension)*. PASSWORD and its literal
make a user that signs in by password alone, which no certificate signs
into, even one whose common name names it. CERTIFICATE makes a user
that signs in by a certificate alone. It has no password, and every
mechanism of passwords refuses it as it refuses a user not there.
PASSWORD and its literal OR CERTIFICATE make a user that signs in by
either. INFORMATION_SCHEMA.USERS shows the choice in SIGN_IN, and [ALTER
USER](alter-user.md) changes it ([How a user signs
in](../../operator/05-users.md#how-a-user-signs-in)).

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
to the owner, to a holder of USER_ADMIN itself and the users it manages
and reaches, and to any other user itself alone.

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

A `<default role>` names the role the user's sessions begin with
*(extension)*, as if [SET ROLE](set-role.md) of it ran first. It must
be a role, though it need not be granted to the user yet. A session
begins with it only where it is granted to the user or to PUBLIC then,
and otherwise with no role, told by a warning ([Default
role](../../operator/05-users.md#default-role)). NO DEFAULT ROLE, as
leaving it out, gives the user none. INFORMATION_SCHEMA.USERS shows it
in DEFAULT_ROLE.

The owner makes users, and so does a holder of USER_ADMIN, a role the
owner grants *(extension)*. A holder makes no user of a name the
database knows already, as a schema's owner or a grantee of a privilege
or a role, so no user it makes takes over what such a name holds
([Managing users without the
owner](../../operator/05-users.md#managing-users-without-the-owner)).

CREATE USER is made at once, apart from any transaction, so no ROLLBACK
undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or a holder of USER_ADMIN.
3. No user has the identifier, and no role ([CREATE ROLE](create-role.md)).
4. Of a password, the database has a credentials plug-in to make a
   verifier. A server always has one.
5. A `<user limit>` names each resource once, and its number is at most
   4294967295.
6. A `<default role>` is written once, and names a role.
7. Of a holder of USER_ADMIN, the identifier is none the database knows
   already, as a schema's owner or a grantor or grantee of a privilege or
   a role, and a `<default role>` names a role granted to PUBLIC and not
   USER_ADMIN.

## PRIVILEGES

The database's owner, or a holder of USER_ADMIN, the role the owner
grants ([Managing users without the
owner](../../operator/05-users.md#managing-users-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 0A000 | -900 | A limit is past 4294967295 |
| 25000 | -917 | The session has a transaction open |
| 42000 | -102 | Neither PASSWORD nor CERTIFICATE is written, PASSWORD's literal is not, OR is not followed by CERTIFICATE, or a `<user limit>` or `<default role>` is not whole |
| 42000 | -103 | A user, or a role, has the identifier, a `<user limit>` names a resource twice, a `<default role>` is written twice, or it names no role, or of a holder a role not granted to PUBLIC |
| 42000 | -104 | Its user is neither the database's owner nor a holder of USER_ADMIN, or a holder makes USER_ADMIN or OPERATOR the default role |
| 42T01 | -104 | Its user is a holder of USER_ADMIN, and the identifier is one the database knows already |
| 42T01 | -104 | Its user holds OPERATOR and not USER_ADMIN |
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
turborel: SQLCODE -102 (SQLSTATE 42000): expected PASSWORD or CERTIFICATE, found end of statement (at character 16)
turborel: SQLCODE -103 (SQLSTATE 42000): CLERK is a role's name, which no user takes (at character 12)
```

Run by BOB:

```sql
CREATE USER DAVE PASSWORD 'x';
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): only the database's owner and a holder of USER_ADMIN run a user statement, and BOB is neither (at character 12)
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
turborel: SQLCODE -103 (SQLSTATE 42000): a <user limit> names each resource once (at character 45)
```

Run by ANN, users of certificates:

```sql
CREATE USER GUS CERTIFICATE;
CREATE USER HAL PASSWORD 'x' OR CERTIFICATE;
SELECT USER_NAME, SIGN_IN FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME IN ('CAROL', 'GUS', 'HAL') ORDER BY USER_NAME;
COMMIT;
CREATE USER IAN PASSWORD 'x' OR;
```

```
OK
OK
 USER_NAME                                                    | SIGN_IN
--------------------------------------------------------------+-------------------------
 CAROL                                                        | PASSWORD
 GUS                                                          | CERTIFICATE
 HAL                                                          | PASSWORD OR CERTIFICATE
(3 rows)
OK
turborel: SQLCODE -102 (SQLSTATE 42000): expected CERTIFICATE, found end of statement (at character 31)
```

Run by ANN, a user of a password or a certificate whose sessions begin
with the role CLERK:

```sql
CREATE USER GINA PASSWORD 'x' OR CERTIFICATE DEFAULT ROLE CLERK;
SELECT USER_NAME, SIGN_IN, DEFAULT_ROLE FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'GINA';
COMMIT;
CREATE USER JAN PASSWORD 'x' DEFAULT ROLE NOBODY;
```

```
OK
 USER_NAME                                                    | SIGN_IN                 | DEFAULT_ROLE
--------------------------------------------------------------+-------------------------+--------------------------------------------------------------
 GINA                                                         | PASSWORD OR CERTIFICATE | CLERK
(1 row)
OK
turborel: SQLCODE -103 (SQLSTATE 42000): there is no role NOBODY to be the default role of JAN (at character 42)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has a statement that
makes a user, nor a limit or a default role of one, nor a choice of how
it signs in. SQL:2023 begins every session with no role
[ISO/IEC 9075-2:2023 §4.45.2]. Which identifiers are authorization identifiers is
implementation-defined [ISO/IEC 9075:1992 §5.4].

## SEE ALSO

[ALTER USER](alter-user.md), [DROP USER](drop-user.md),
[SET SESSION AUTHORIZATION](set-session-authorization.md),
[GRANT](grant.md), [SET ROLE](set-role.md), [CONNECT](connect.md),
[Users and Authentication](../../operator/05-users.md)
