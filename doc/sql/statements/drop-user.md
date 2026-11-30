# DROP USER

[Statements](README.md)

## NAME

DROP USER: drop a user of the database *(extension)*

## SYNOPSIS

```
<drop user statement> ::= DROP USER <authorization identifier>
```

## DESCRIPTION

DROP USER drops a user. No client may sign in as it by a password from
then on. What its authorization identifier owns stays, as do the
privileges granted to it. An identifier is a name, not a user, and a
user of the identifier made again has them. Each session signed in as
it ends at its next statement, refused (SQLSTATE 28000), its transaction
rolled back and its connection closed.

It is made at once, apart from any transaction, so no ROLLBACK undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. The user exists, and is not the database's owner. The owner is
   changed by [ALTER DATABASE](alter-database.md) OWNER TO, or by the
   operator with `turboreld user owner`
   ([Users and Authentication](../../operator/05-users.md)).

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -103 | There is no such user, or it is the database's owner |
| 42000 | -104 | Its user is not the database's owner |

## EXAMPLES

Run by ANN, the database's owner:

```sql
DROP USER CAROL;
DROP USER ANN;
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): ANN owns the database, so the user is dropped only once the database has another owner (at character 10)
```

## STANDARD

An extension: the standards define authorization identifiers, not
users who sign in.

## SEE ALSO

[CREATE USER](create-user.md), [ALTER USER](alter-user.md),
[ALTER DATABASE](alter-database.md), [REVOKE](revoke.md),
[Users and Authentication](../../operator/05-users.md)
