# ALTER DATABASE

[Statements](README.md)

## NAME

ALTER DATABASE: hand the database on to another owner, or change the replica group's members *(extension)*

## SYNOPSIS

```
<alter database statement> ::=
    ALTER DATABASE OWNER TO <authorization identifier>
  | ALTER DATABASE REPLICATION MEMBERS <character string literal>
```

## DESCRIPTION

ALTER DATABASE OWNER TO makes a user the database's owner, in place of
the session's own. The owner hands the database on, so a running
server's owner is changed without stopping it. The new owner manages the
users and sets the database's settings from its next statement on.

Sessions go on as they are, and none is ended. A session of the
owner handed on runs as the owner until its next statement, and not
from then on.

It is made at once, apart from any transaction, so no ROLLBACK undoes
it. It is kept with the definitions, so it holds when the database is
opened again. It is told to the event log as `owner_changed`.

ALTER DATABASE REPLICATION MEMBERS changes the members of the group of
replicas keeping the database
([Replication](../../operator/09-replication.md)). The `<character
string literal>` names every member of the group from then on, as the
node setting [REPLICATION.MEMBERS](../../appendix/c-settings.md) does.
Each member is written as its number, `=`, and the host and port its
replica listens at, and the members are separated by commas, as in
`'1=db1.example.com:7423,2=db2.example.com:7423,4=db4.example.com:7423'`.
A member not named leaves the group. One named for the first time joins
it, once its server is started with settings naming the new members and
itself. A member's number names it for the life of the group, and a
number is never given again to another node. A member added takes a
number higher than every number the group has given.

It is run on the primary, and returns once the group has committed it.
The change is a record of the database's log, the last of the group's
epoch. The next epoch's primary, the first of the new members by
number, serves from then on. The statement is logged for the group's
replicas and told to the event log as `reconfigured`. It is made at
once, apart from any transaction, so no ROLLBACK undoes it. Sessions of
the primary before go on only if it is the next epoch's primary too.
Otherwise they are ended as the service ends, as a view change ends
them.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner.
3. Of OWNER TO, the `<authorization identifier>` is a user.
4. Of REPLICATION MEMBERS, the literal names each member once, by a
   number above 0 and a host and port.
5. Of REPLICATION MEMBERS, the database is kept by a group of replicas,
   and this node is its primary.
6. Of REPLICATION MEMBERS, a member added is numbered above every number
   the group has given.

## PRIVILEGES

The database's owner alone.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open, or, of REPLICATION MEMBERS, this node is a backup replica or was removed from the group |
| 42000 | -102 | OWNER, TO or the identifier is not written, or REPLICATION, MEMBERS or the literal is not written |
| 42000 | -103 | There is no such user, or a member is named by no number, by 0, twice, or at no host and port |
| 42000 | -104 | Its user is not the database's owner |
| TB910 | -910 | REPLICATION MEMBERS of a database kept by no group of replicas, or adding a member numbered no higher than every number the group has given |

## EXAMPLES

Run by ANN, the database's owner, beside the user BOB:

```sql
ALTER DATABASE OWNER TO NOPE;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): there is no user NOPE to own the database (at character 24)
```

This database is kept by no group, so a list of members is refused for
that, and a malformed list for its form, which is read first. On the primary of a group of three, with a
fourth node started with settings naming the four and the member 3 to
leave, the first would print OK once the group had committed it.

```sql
ALTER DATABASE REPLICATION MEMBERS '1=db1.example.com:7423,2=db2.example.com:7423,4=db4.example.com:7423';
```

```
turborel: SQLCODE -910 (SQLSTATE TB910): a database with no log is kept by no group (at character 35)
```

```sql
ALTER DATABASE REPLICATION MEMBERS '1=db1.example.com,2=db2.example.com:7423';
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): in REPLICATION MEMBERS, '1=db1.example.com' has no host:port (at character 35)
```

Handed on to BOB, ANN owns it no more:

```sql
ALTER DATABASE OWNER TO BOB;
```

```
OK
```

ANN, no longer the owner, cannot take it back:

```sql
ALTER DATABASE OWNER TO ANN;
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): only the database's owner runs ALTER DATABASE, and ANN is not it
```

## STANDARD

An extension: no part of ISO/IEC 9075 has a statement of a database's
owner, or one of replication. Which identifiers are authorization
identifiers is implementation-defined [§5.4; Annex B, item 41].

## SEE ALSO

[CREATE USER](create-user.md), [DROP USER](drop-user.md),
[SET DATABASE](set-database.md),
[Users and Authentication](../../operator/05-users.md),
[Replication](../../operator/09-replication.md)
