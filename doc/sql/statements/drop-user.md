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

A holder of USER_ADMIN, a role the owner grants *(extension)*, drops
any user but the owner, the holders, itself, a user the owner protects,
and a user that holds BACKUP, MONITOR or a role, a schema, the right to
create roles or a privilege the holder does not hold. It makes no user of the
dropped user's name again, since what the name owns stays with it, and
the owner alone does ([Managing users without the
owner](../../operator/05-users.md#managing-users-without-the-owner)).

No session drops a user the node's USERS.PINNED names *(extension)*,
the owner's included ([Pinned
users](../../operator/05-users.md#pinned-users)). Turborel renames no
user either, so a pinned user keeps its name.

It is made at once, apart from any transaction, so no ROLLBACK undoes it.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or a holder of USER_ADMIN.
3. The user exists, and is not the database's owner. The owner is
   changed by [ALTER DATABASE](alter-database.md) OWNER TO, or by the
   operator with `turboreld user owner`
   ([Users and Authentication](../../operator/05-users.md)).
4. Of a holder of USER_ADMIN, the user is not a holder, nor the holder
   itself, nor protected by the owner, and holds neither BACKUP nor
   MONITOR, nor a role, a schema, the right to create roles or a
   privilege the holder does not hold.
5. The node's USERS.PINNED does not name the user.

## PRIVILEGES

The database's owner, or a holder of USER_ADMIN, the role the owner
grants, of a user it manages ([Managing users without the
owner](../../operator/05-users.md#managing-users-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open |
| 42000 | -103 | There is no such user, or it is the database's owner |
| 42000 | -104 | Its user is neither the database's owner nor a holder of USER_ADMIN |
| 42T01 | -104 | Its user is a holder of USER_ADMIN, and the user is the owner, a holder, a holder of OPERATOR, itself, protected, or holds BACKUP, MONITOR or what rule 4 names |
| 42T01 | -104 | Its user holds OPERATOR and not USER_ADMIN |
| 42T05 | -104 | The node's USERS.PINNED pins the user |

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

Run by ANN, the node's configuration file giving `USERS.PINNED = 'BOB'`:

```sql
DROP USER BOB;
```

```
turborel: SQLCODE -104 (SQLSTATE 42T05): the node's USERS.PINNED pins the user BOB, so it is not dropped (at character 10)
```

## STANDARD

An extension: the standards define authorization identifiers, not
users who sign in.

## SEE ALSO

[CREATE USER](create-user.md), [ALTER USER](alter-user.md),
[ALTER DATABASE](alter-database.md), [GRANT](grant.md), [REVOKE](revoke.md),
[Users and Authentication](../../operator/05-users.md)
