# ALTER DATABASE

[Statements](README.md)

## NAME

ALTER DATABASE: hand the database on to another owner, change the replica group's members, or hand its primacy to a member *(extension)*

## SYNOPSIS

```
<alter database statement> ::=
    ALTER DATABASE OWNER TO <authorization identifier>
  | ALTER DATABASE REPLICATION MEMBERS <character string literal>
  | ALTER DATABASE REPLICATION PRIMARY TO <unsigned integer>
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
epoch. Naming one member alone shrinks the group to that member, which
goes on as a group of one.

Of a database kept by no group, which a server serves from its
directory, it makes the database a group in place
([Making a running database a
group](../../operator/09-replication.md#making-a-running-database-a-group)).
It names two members. The node takes the one of the lower number,
keeping its data and its clients' address, and becomes the primary of a
group of one. The other is then added as to any group, and the
statement returns once the group of one has committed that. Every
session of the database is ended as it is opened again in place, the
statement's own once it returns, and its clients connect again. The next epoch's primary, the first of the new members by
number, serves from then on. The statement is logged for the group's
replicas and told to the event log as `reconfigured`, with the user who
ran it. It is made at
once, apart from any transaction, so no ROLLBACK undoes it. Sessions of
the primary before go on only if it is the next epoch's primary too.
Otherwise they are ended as the service ends, as a view change ends
them.

ALTER DATABASE REPLICATION PRIMARY TO hands the group's primacy to the
member the `<unsigned integer>` numbers, by one view change, so the
member serves as primary in place of this node. It is run on the
primary. The primary takes no change more and waits until the member
holds every change it took, all committed, a view timeout at most. Then
it stops serving, before the member can serve, and starts the view
change. The statement returns then, and the member serves once the view
change completes, a few ticks later. Sessions of the primary are ended
as its service ends, and fail with SQLSTATE 08006, a lost connection,
as a view change ends them, so their clients connect again. A change
asked meanwhile fails the same way. A member that stops answering
before the view change completes is passed over, as in any view change,
and the next member by view serves. INFORMATION_SCHEMA.REPLICAS shows
which serves, and the statement may be run again there. The hand-over is
told to the event log as `handed_over`, with the member and the user who
ran it.

The owner runs ALTER DATABASE REPLICATION MEMBERS and PRIMARY TO, and
so does a user the owner granted the role REPLICATION_ADMIN
*(extension)*, so an operator changes the group without the owner's
password ([Managing replication without the
owner](../../operator/05-users.md#managing-replication-without-the-owner)).
The holder's power is read as each statement begins, so a revoke
refuses its next one. ALTER DATABASE OWNER TO stays the owner's alone.

## RULES

1. The session has no transaction open.
2. Its user is the database's owner, or of REPLICATION MEMBERS and
   PRIMARY TO a holder of REPLICATION_ADMIN, or of PRIMARY TO a holder of
   OPERATOR.
3. Of OWNER TO, the `<authorization identifier>` is a user.
4. Of REPLICATION MEMBERS, the literal names each member once, by a
   number above 0 and a host and port.
5. Of REPLICATION MEMBERS, the database is kept by a group of replicas,
   and this node is its primary, or it is kept by no group and a server
   serves it from its directory, its node given the settings its links
   need and able to listen at the address of the member of the lower
   number, and the list names at most two members.
6. Of REPLICATION MEMBERS, the list keeps at least half the members it
   names, rounded up, of the group's members, as a new member joins by
   the answers of that many.
7. Of REPLICATION MEMBERS, a member added is numbered above every number
   the group has given. A list naming exactly the members the group has,
   by number and address in any order, adds none and is done at once,
   changing nothing, so asking a change again after an outcome unknown
   is safe.
8. Of REPLICATION PRIMARY TO, the database is kept by a group of
   replicas, this node is its primary, and no change of the members or
   other hand-over is pending.
9. Of REPLICATION PRIMARY TO, the member is a member of the group other
   than this node, heard from within the last lease and holding every
   change committed, and it comes to hold every change within a view
   timeout.

## PRIVILEGES

The database's owner, of REPLICATION MEMBERS and PRIMARY TO a holder of
REPLICATION_ADMIN, a role the owner grants, and of REPLICATION PRIMARY TO
a user's granted the role OPERATOR
([Running the database without the owner](../../operator/05-users.md#running-the-database-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 25000 | -917 | The session has a transaction open, or, of REPLICATION MEMBERS or PRIMARY TO, this node is a backup replica |
| 08006 | -919 | Of REPLICATION PRIMARY TO, this node stopped serving as primary before it handed its primacy on. Of REPLICATION MEMBERS, the change was asked of the group and its outcome is not known, as the replica halted or its epoch ended first, so connect again and ask it again, which is done at once if it was made |
| 42000 | -102 | OWNER, TO or the identifier is not written, or REPLICATION, MEMBERS, PRIMARY, TO, the literal or the integer is not written |
| 42000 | -103 | There is no such user, or a member is named by no number, by 0, twice, or at no host and port |
| 42000 | -104 | Its user is not the database's owner, nor of REPLICATION MEMBERS or PRIMARY TO a holder of REPLICATION_ADMIN, nor of PRIMARY TO a holder of OPERATOR |
| 42T01 | -104 | Its user holds OPERATOR, and the statement is OWNER TO, or REPLICATION MEMBERS and it holds no REPLICATION_ADMIN |
| TB910 | -910 | REPLICATION MEMBERS of a database kept by no group that no server can make a group, as one embedded in a program, one whose node's links' TLS is not named, one named more than two members, or one whose replica does not serve in time; REPLICATION MEMBERS keeping fewer than half its members, rounded up, of the group's; PRIMARY TO of a database kept by no group of replicas; adding a member numbered no higher than every number the group has given; or PRIMARY TO while a change of the members or a hand-over is pending |
| TB915 | -915 | Of REPLICATION MEMBERS of a database kept by no group, its node cannot listen at the address of its member, or its directory cannot be changed |
| TBR03 | -910 | Of REPLICATION PRIMARY TO, the member is no member, is this node, or is not caught up |
| TBR04 | -917 | This node was removed from its group, so its database serves no statement |

## EXAMPLES

Run by ANN, the database's owner, beside the user BOB:

```sql
ALTER DATABASE OWNER TO NOPE;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): there is no user NOPE to own the database (at character 24)
```

This database is embedded, kept by no group with no server to make it
one, so a list of members is refused for that, and a malformed list for
its form, which is read first. On the primary of a group of three, with a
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

On the primary of a group of three, member 2 caught up, the first would
print OK as the primary stopped serving, and member 2 would serve a few
ticks later. This database is kept by no group, so it is refused for
that. A member is named by its number alone.

```sql
ALTER DATABASE REPLICATION PRIMARY TO 2;
```

```
turborel: SQLCODE -910 (SQLSTATE TB910): a database with no log is kept by no group (at character 38)
```

```sql
ALTER DATABASE REPLICATION PRIMARY TO 'db2';
```

```
turborel: SQLCODE -102 (SQLSTATE 42000): expected an <unsigned integer>, found 'db2' (at character 38)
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

Nor may it move the primary, as it holds neither REPLICATION_ADMIN nor OPERATOR:

```sql
ALTER DATABASE REPLICATION PRIMARY TO 2;
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): only the database's owner, a holder of REPLICATION_ADMIN and a holder of OPERATOR run ALTER DATABASE REPLICATION PRIMARY TO, and ANN is none of them
```

## STANDARD

An extension: no part of ISO/IEC 9075 has a statement of a database's
owner, or one of replication. Which identifiers are authorization
identifiers is implementation-defined [§5.4; Annex B, item 41]. The
role REPLICATION_ADMIN is an extension too.

## SEE ALSO

[CREATE USER](create-user.md), [DROP USER](drop-user.md),
[SET DATABASE](set-database.md),
[Users and Authentication](../../operator/05-users.md),
[Replication](../../operator/09-replication.md)
