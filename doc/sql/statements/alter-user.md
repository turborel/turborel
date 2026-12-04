# ALTER USER

[Statements](README.md)

## NAME

ALTER USER: give a user a new password, new limits, a default role, a new way of signing in or a certificate cutoff, allow it to create roles, protect it, or turn a log of its statements on or off *(extension)*

## SYNOPSIS

```
<alter user statement> ::=
      ALTER USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
    | ALTER USER <authorization identifier> SIGN IN BY <sign-in mechanisms>
    | ALTER USER <authorization identifier> [ NO ] CREATE ROLE
    | ALTER USER <authorization identifier> [ NOT ] PROTECTED
    | ALTER USER <authorization identifier> <user property>...
    | ALTER USER <authorization identifier> <certificate cutoff>
    | ALTER USER <authorization identifier> SET STATEMENT LOG { ON | OFF }

<sign-in mechanisms> ::=
      PASSWORD [ <character string literal> ] [ OR CERTIFICATE ]
    | CERTIFICATE

<certificate cutoff> ::=
      REFUSE CERTIFICATES ISSUED BEFORE <cutoff time>
    | REFUSE NO CERTIFICATES

<cutoff time> ::= TIMESTAMP <timestamp string> | CURRENT_TIMESTAMP
```

A `<user property>`, a `<user limit>` or a `<default role>`, is as
[CREATE USER](create-user.md) gives it. SIGN, CERTIFICATE, REFUSE,
CERTIFICATES, ISSUED, BEFORE, PROTECTED, STATEMENT, LOG and OFF are
non-reserved words, and IN, BY, OR, NO, NOT, TIMESTAMP,
CURRENT_TIMESTAMP, SET and ON key words.

## DESCRIPTION

ALTER USER gives a user a new password. The clients that sign in as it
from then on prove it by that one. Sessions already signed in go on, as
they proved who they are as they signed in.

ALTER USER ... SIGN IN BY changes how the user signs in *(extension)*,
by password alone, by certificate alone, or by either, as [CREATE
USER](create-user.md) names it. CERTIFICATE drops the user's password,
so no password signs it in again unless one is given it later. A way
that takes passwords takes the literal written as the user's new
password. Without a literal the user keeps its own password, which it
has only if it signed in by password before. So a user that signs in by
certificate alone is given a password in the same statement that lets
it sign in by one, or the statement is refused. A user that signs in by
certificate alone takes no password by ALTER USER ... PASSWORD either.
INFORMATION_SCHEMA.USERS shows the way in SIGN_IN ([How a user signs
in](../../operator/05-users.md#how-a-user-signs-in)).

ALTER USER ... REFUSE CERTIFICATES ISSUED BEFORE sets the user's
certificate cutoff *(extension)*. A certificate of the user issued
before it, by its notBefore, signs the user in no more, and one issued
at the cutoff or after does as before. So when a certificate is lost or
its key leaks, a cutoff of CURRENT_TIMESTAMP refuses every certificate
of the user issued until then, with no authority revoked, and the
certificates issued after sign it in. A timestamp string is read in UTC
unless it writes its time zone, and CURRENT_TIMESTAMP is the database
clock's instant as the statement runs. A new cutoff takes the place of
the old, one later or earlier, and REFUSE NO CERTIFICATES takes it away.
INFORMATION_SCHEMA.USERS shows it in CERTIFICATE_CUTOFF, in UTC
([Certificates issued before a
time](../../operator/05-users.md#certificates-issued-before-a-time)).
A user that signs in by password alone may keep one, which holds once
it signs in by certificate. Sessions already signed in go on, and the
connection controls end them ([Ending a
connection](../../operator/06-network.md#ending-a-connection)).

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

ALTER USER with a `<default role>` sets the role the user's sessions
begin with, and NO DEFAULT ROLE takes it away. Sessions of the user
already begun keep the role they have. Those begun after take the new
one, where it is granted to the user or to PUBLIC
([Default role](../../operator/05-users.md#default-role)).
INFORMATION_SCHEMA.USERS shows it in DEFAULT_ROLE. A role named with
limits is checked first, so a role that is no role changes nothing.

ALTER USER ... PROTECTED puts the user out of every USER_ADMIN holder's
reach, and NOT PROTECTED takes it back in *(extension)*. Only the
database's owner runs either. INFORMATION_SCHEMA.USERS shows it in
PROTECTED ([Protected users](../../operator/05-users.md#protected-users)).

ALTER USER ... SET STATEMENT LOG ON turns on a log of the user's
statements, and OFF turns it off. While it is on, each statement the
user's sessions send is kept whole, with its begin and end times, its
SQLSTATE and the rows it changed or fetched, refused and failed
statements among them. Turned off, the log takes no more entries and
keeps those it has until STATEMENT_LOG.RETAIN_DAYS or
STATEMENT_LOG.RETAIN_BYTES removes them. INFORMATION_SCHEMA.STATEMENT_LOG
shows the entries, and INFORMATION_SCHEMA.USERS shows in STATEMENT_LOG
whose log is on ([A user's log of
statements](../../operator/05-users.md#a-users-log-of-statements)).

A holder of USER_ADMIN, a role the owner grants *(extension)*, alters
any user but the owner, the holders, itself, a user the owner protects,
and a user that holds BACKUP, MONITOR or a role, a schema, the right to
create roles or a privilege the holder does not hold. It gives CREATE
ROLE only if it may create roles itself, and a default role only of a
role granted to the user or to PUBLIC, never USER_ADMIN ([Managing users
without the owner](../../operator/05-users.md#managing-users-without-the-owner)).

Of a user the node's USERS.PINNED names *(extension)*, no session
changes the password, the sign-in or the certificate cutoff, nor runs
NOT PROTECTED, the owner's included. Its limits, default role, CREATE
ROLE, PROTECTED and log of statements change as before ([Pinned
users](../../operator/05-users.md#pinned-users)). Turborel renames no
user, so ALTER USER has no RENAME.

It is made at once, apart from any transaction, so no ROLLBACK undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or a holder of USER_ADMIN.
3. The user exists.
4. Of a password, the database has a credentials plug-in to make a
   verifier. A server always has one.
5. A `<user limit>` names each resource once.
6. Of a password, the user does not sign in by certificate alone, and
   neither does it of SIGN IN BY a way that takes passwords with no
   literal. Such a user has no password to keep.
7. A `<default role>` is written once, and names a role.
8. A `<timestamp string>` of a `<cutoff time>` writes a timestamp.
9. Of a holder of USER_ADMIN, the user is not the owner, a holder, nor
   the holder itself. CREATE ROLE is given only by a holder that may
   create roles, and a `<default role>` names a role granted to the user
   or to PUBLIC and not USER_ADMIN.
10. Of a holder of USER_ADMIN, the owner does not protect the user, and
    the user holds neither BACKUP nor MONITOR, nor a role, a schema, the
    right to create roles or a privilege the holder does not hold.
11. PROTECTED and NOT PROTECTED are run by the database's owner.
12. Of SET STATEMENT LOG, the switch is ON or OFF.
13. Of a password, SIGN IN BY, a `<certificate cutoff>` or NOT
    PROTECTED, the node's USERS.PINNED does not name the user.

## PRIVILEGES

The database's owner, or a holder of USER_ADMIN, the role the owner
grants, of a user it manages ([Managing users without the
owner](../../operator/05-users.md#managing-users-without-the-owner)).
PROTECTED and NOT PROTECTED, the owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 0A000 | -900 | A limit is past 4294967295 |
| 22007 | -301 | The timestamp string of a cutoff writes no timestamp |
| 25000 | -917 | The session has a transaction open |
| 42000 | -102 | PASSWORD, its literal, SIGN IN BY and a mechanism, CREATE ROLE, PROTECTED after NOT, a whole `<user property>`, a whole `<certificate cutoff>`, or STATEMENT LOG and ON or OFF after SET is not written |
| 42000 | -103 | There is no such user, a `<user limit>` names a resource twice, a `<default role>` is written twice or names no role, a password is kept or given that rule 6 refuses, or of a holder a `<default role>` names a role granted neither to the user nor to PUBLIC |
| 42000 | -104 | Its user is neither the database's owner nor a holder of USER_ADMIN, a holder gives CREATE ROLE it may not use or makes USER_ADMIN or OPERATOR a default role, or PROTECTED or NOT PROTECTED is run by other than the owner |
| 42T01 | -104 | Its user is a holder of USER_ADMIN, and the user is the owner, a holder, a holder of OPERATOR, itself, protected, or holds BACKUP, MONITOR or what rule 10 names |
| 42T01 | -104 | Its user holds OPERATOR and not USER_ADMIN |
| 42T03 | -104 | A password, SIGN IN BY or a `<certificate cutoff>` names a user the node's USERS.PINNED pins |
| 42T04 | -104 | NOT PROTECTED names a user the node's USERS.PINNED pins |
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
turborel: SQLCODE -102 (SQLSTATE 42000): expected CREATE ROLE, DEFAULT ROLE or a <limited resource>, found end of statement (at character 17)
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

How CAROL signs in, changed to certificates alone and back:

```sql
ALTER USER CAROL SIGN IN BY CERTIFICATE;
ALTER USER CAROL PASSWORD 'x';
ALTER USER CAROL SIGN IN BY PASSWORD OR CERTIFICATE;
ALTER USER CAROL SIGN IN BY PASSWORD 'tarot' OR CERTIFICATE;
SELECT USER_NAME, SIGN_IN FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): CAROL signs in by certificate alone, so it takes a password only by SIGN IN BY PASSWORD (at character 11)
turborel: SQLCODE -103 (SQLSTATE 42000): CAROL has no password, so SIGN IN BY PASSWORD OR CERTIFICATE gives it one (at character 11)
OK
 USER_NAME                                                    | SIGN_IN
--------------------------------------------------------------+-------------------------
 CAROL                                                        | PASSWORD OR CERTIFICATE
(1 row)
OK
```

BOB's default role set, shown, then taken away:

```sql
CREATE ROLE CLERK;
COMMIT;
ALTER USER BOB DEFAULT ROLE CLERK;
SELECT USER_NAME, DEFAULT_ROLE FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'BOB';
COMMIT;
ALTER USER BOB NO DEFAULT ROLE;
ALTER USER BOB DEFAULT ROLE CLERK NO DEFAULT ROLE;
```

```
OK
OK
OK
 USER_NAME                                                    | DEFAULT_ROLE
--------------------------------------------------------------+--------------------------------------------------------------
 BOB                                                          | CLERK
(1 row)
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): a <default role> is written once (at character 34)
```

CAROL's certificates issued before December 2026 refused, then all of
them taken again:

```sql
ALTER USER CAROL REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2026-12-01 00:00:00';
SELECT USER_NAME, CERTIFICATE_CUTOFF FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
ALTER USER CAROL REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP 'tomorrow';
ALTER USER CAROL REFUSE NO CERTIFICATES;
```

```
OK
 USER_NAME                                                    | CERTIFICATE_CUTOFF
--------------------------------------------------------------+----------------------------------
 CAROL                                                        | 2026-12-01 00:00:00.000000+00:00
(1 row)
OK
turborel: SQLCODE -301 (SQLSTATE 22007): 'tomorrow' is no timestamp string [ISO/IEC 9075:1992 §5.3 SR22] (at character 61)
OK
```

CAROL protected, shown, then protected no more:

```sql
ALTER USER CAROL PROTECTED;
SELECT USER_NAME, PROTECTED FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
ALTER USER CAROL NOT PROTECTED;
ALTER USER CAROL NOT;
```

```
OK
 USER_NAME                                                    | PROTECTED
--------------------------------------------------------------+-----------
 CAROL                                                        | YES
(1 row)
OK
OK
turborel: SQLCODE -102 (SQLSTATE 42000): expected PROTECTED, found end of statement (at character 20)
```

BOB's log of statements turned on, shown, and turned off:

```sql
ALTER USER BOB SET STATEMENT LOG ON;
SELECT USER_NAME, STATEMENT_LOG FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'BOB';
COMMIT;
ALTER USER BOB SET STATEMENT LOG OFF;
ALTER USER NOPE SET STATEMENT LOG ON;
ALTER USER BOB SET STATEMENT LOG;
```

```
OK
 USER_NAME                                                    | STATEMENT_LOG
--------------------------------------------------------------+---------------
 BOB                                                          | YES
(1 row)
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): there is no user NOPE (at character 11)
turborel: SQLCODE -102 (SQLSTATE 42000): expected ON or OFF, found end of statement (at character 32)
```

The node's configuration file giving `USERS.PINNED = 'BOB'`, BOB's
password and protection kept and its limits changed:

```sql
ALTER USER BOB PASSWORD 'x';
ALTER USER BOB NOT PROTECTED;
ALTER USER BOB CONNECTION LIMIT 3;
```

```
turborel: SQLCODE -104 (SQLSTATE 42T03): the node's USERS.PINNED pins the user BOB, so its password, its sign-in and its certificate cutoff are kept (at character 11)
turborel: SQLCODE -104 (SQLSTATE 42T04): the node's USERS.PINNED pins the user BOB, so it stays protected (at character 11)
OK
```

## STANDARD

An extension: no part of ISO/IEC 9075 has a statement that changes a
user, nor a limit, a default role or a certificate cutoff of one, nor
how it signs in, nor one that protects a user, nor a log of its
statements. Which identifiers are authorization identifiers is
implementation-defined [ISO/IEC 9075:1992 §5.4].

## SEE ALSO

[CREATE USER](create-user.md), [DROP USER](drop-user.md),
[CREATE ROLE](create-role.md), [SET ROLE](set-role.md),
[GRANT](grant.md), [ALTER DATABASE](alter-database.md),
[Users and Authentication](../../operator/05-users.md)
