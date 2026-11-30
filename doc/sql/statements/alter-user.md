# ALTER USER

[Statements](README.md)

## NAME

ALTER USER: give a user a new password, or allow it to create roles *(extension)*

## SYNOPSIS

```
<alter user statement> ::=
      ALTER USER <authorization identifier> [ WITH ] PASSWORD <character string literal>
    | ALTER USER <authorization identifier> [ NO ] CREATE ROLE
```

## DESCRIPTION

ALTER USER gives a user a new password. The clients that sign in as it
from then on prove it by that one. Sessions already signed in go on, as
they proved who they are as they signed in.

ALTER USER ... CREATE ROLE allows the user to create roles (see
[CREATE ROLE](create-role.md)), and NO CREATE ROLE allows it no more.
The database's owner may always. INFORMATION_SCHEMA.USERS shows who may,
in CREATE_ROLE. The roles a user created stay when it is allowed no
more, and when it is dropped.

It is made at once, apart from any transaction, so no ROLLBACK undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. The user exists.
4. Of a password, the database has a credentials plug-in to make a
   verifier. A server always has one.

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -102 | PASSWORD, its literal, or CREATE ROLE is not written |
| 42000 | -103 | There is no such user |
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
turborel: SQLCODE -102 (SQLSTATE 42000): expected CREATE ROLE, found end of statement (at character 17)
```

## STANDARD

An extension: no part of ISO/IEC 9075 has a statement that changes a
user. Which identifiers are authorization identifiers is
implementation-defined [ISO/IEC 9075:1992 §5.4].

## SEE ALSO

[CREATE USER](create-user.md), [DROP USER](drop-user.md),
[CREATE ROLE](create-role.md),
[ALTER DATABASE](alter-database.md),
[Users and Authentication](../../operator/05-users.md)
