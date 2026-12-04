# Roles

[Contents](README.md)

A role is a name that privileges are granted to, and that is granted in
turn to users. A user granted a role takes on its privileges once a
session of the user sets it. So the privileges of a kind of work are
granted once, to the role, and the role to each user who does that
work, and they change for all of them at once.

The examples are of the tables of [Getting Started](02-getting-started.md),
owned by ANN, the database's owner. BOB and CAROL are users of the
database too ([Users and Authentication](../operator/05-users.md)).
Each example is of one session, and its first line, a comment, names its
user.

## Making a role

The database's owner makes roles by
[CREATE ROLE](../sql/statements/create-role.md). Privileges are granted
to a role as to a user, and a role to a user by
[GRANT](../sql/statements/grant.md).

```sql
-- ANN
CREATE ROLE CLERK;
GRANT SELECT ON EMPLOYEES TO CLERK;
GRANT CLERK TO BOB;
COMMIT;
```

```
OK
OK
OK
OK
```

A role's name is an authorization identifier, as a user's is, so no
role has a user's name. No one signs in as a role.

## Setting a role

Until a session sets a role, the roles granted to its user bring it no
privileges. [SET ROLE](../sql/statements/set-role.md) sets one, from
outside any transaction, and CURRENT_ROLE then gives it.

```sql
-- BOB
SELECT NAME FROM ANN.EMPLOYEES;
ROLLBACK;
SET ROLE 'CLERK';
SELECT NAME FROM ANN.EMPLOYEES ORDER BY ID;
VALUES (CURRENT_USER, CURRENT_ROLE);
COMMIT;
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): BOB has no SELECT privilege on ANN.EMPLOYEES [X3.135-1986 §5.25 SR1; X3.135-1986 §6.6 SR3] (at character 24)
OK
OK
 NAME
--------------------------------
 Ada
 Grace
 Edsger
(3 rows)
     |
-----+-------
 BOB | CLERK
(1 row)
OK
```

The session runs with the privileges of its user and of its role
together. `SET ROLE NONE` sets no role again. A session sets only a role
granted to its user, or to PUBLIC.

A user may instead have a default role, which each of its sessions
begins with as if SET ROLE of it had run first *(extension)*. The
database's owner sets it with `ALTER USER BOB DEFAULT ROLE CLERK`, and
a user given its privileges through that role alone then uses them
from its first statement. A role revoked since is passed over, and the
session begins with no role and a warning. A client may also name the
role as it connects, with the connection option `role` or the program's
`--role` ([Default role](../operator/05-users.md#default-role)).

## Roles of roles

A role may be granted to another role. The privileges of the first are
then the second's too, and setting the second enables both.

```sql
-- ANN
CREATE ROLE MANAGER;
GRANT CLERK TO MANAGER;
GRANT UPDATE (SALARY) ON EMPLOYEES TO MANAGER;
GRANT MANAGER TO CAROL;
COMMIT;
```

```
OK
OK
OK
OK
OK
```

```sql
-- CAROL
SET ROLE 'MANAGER';
SELECT ROLE_NAME FROM INFORMATION_SCHEMA.ENABLED_ROLES ORDER BY ROLE_NAME;
UPDATE ANN.EMPLOYEES SET SALARY = SALARY + 100 WHERE ID = 3;
SELECT NAME, SALARY FROM ANN.EMPLOYEES WHERE ID = 3;
COMMIT;
```

```
OK
 ROLE_NAME
--------------------------------------------------------------
 CLERK
 MANAGER
(2 rows)
OK
 NAME                           |      SALARY
--------------------------------+-------------
 Edsger                         |     5500.00
(1 row)
OK
```

INFORMATION_SCHEMA.ENABLED_ROLES lists the roles the session has
enabled, and APPLICABLE_ROLES the grants of roles that reach its user
([The Information Schema](../sql/07-information-schema.md)). A grant
that would make a role its own, through other roles, is refused.

## Granting a role on

A role is granted WITH ADMIN OPTION to the user who made it. Its holder
may grant the role to others, revoke it and drop it. GRANT ... WITH
ADMIN OPTION lets the grantee do the same.

```sql
-- ANN
GRANT CLERK TO CAROL WITH ADMIN OPTION;
COMMIT;
```

```
OK
OK
```

```sql
-- BOB
GRANT CLERK TO CAROL;
ROLLBACK;
```

```
turborel: SQLCODE -104 (SQLSTATE 0P000): BOB holds CLERK WITH ADMIN OPTION by none of its applicable roles [ISO/IEC 9075-2:2023 §12.5 GR1] (at character 13)
OK
```

BOB holds CLERK, but not WITH ADMIN OPTION, so he may not grant it.

## Revoking and dropping

[REVOKE](../sql/statements/revoke.md) takes a role back from a grantee,
and [DROP ROLE](../sql/statements/drop-role.md) drops a role, revoked
from everyone it was granted to. RESTRICT refuses either if what it
takes away holds up something else, and CASCADE takes that too. MANAGER
granted nothing and holds up nothing, so RESTRICT drops it. CAROL holds
CLERK still, granted to her apart.

```sql
-- ANN
REVOKE CLERK FROM BOB RESTRICT;
DROP ROLE MANAGER RESTRICT;
COMMIT;
```

```
OK
OK
OK
```

## Who may make a role

The database's owner makes roles, and so does each user the owner
allows by [ALTER USER](../sql/statements/alter-user.md) ... CREATE ROLE.

```sql
-- ANN
ALTER USER BOB CREATE ROLE;
SELECT USER_NAME, CREATE_ROLE FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME;
```

```
OK
 USER_NAME                                                    | CREATE_ROLE
--------------------------------------------------------------+-------------
 ANN                                                          | YES
 BOB                                                          | YES
 CAROL                                                        | NO
(3 rows)
```

USER_ADMIN is a role every database has, which no one makes or drops.
Its holders, the users the owner grants it to, manage the users other
than the owner, the holders, the users the owner protects and those that
hold a role or privilege a holder lacks, and it gives them no right to
make a role ([Managing users without the
owner](../operator/05-users.md#managing-users-without-the-owner)).
REPLICATION_ADMIN is another, whose holders change the members of the
group of replicas and move its primary ([Managing replication without
the owner](../operator/05-users.md#managing-replication-without-the-owner)).
OPERATOR, MONITOR and BACKUP are roles every database has too. A holder
of OPERATOR runs the node's operations for the owner, a holder of
MONITOR sees what every session runs, and a holder of BACKUP takes the
backups ([Running the database without the
owner](../operator/05-users.md#running-the-database-without-the-owner)).

A role may own a schema too. A session that sets the role then uses
what the schema holds as its owner. A routine or trigger of such a
schema runs with the role's privileges alone.

## Errors

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | A role's name is taken, or a grant would make a role its own |
| 42000 | -104 | The user may not make a role |
| 0P000 | -104 | SET ROLE names a role not granted to the user or to PUBLIC, or a grantor holds a role not WITH ADMIN OPTION |
| 25001 | -917 | SET ROLE runs in a transaction |

## Standard

Roles are of ISO/IEC 9075-2:2023, CREATE ROLE §12.4, GRANT of roles
§12.5, DROP ROLE §12.6, REVOKE §12.7 and SET ROLE §19.3, Feature T331.
A session of the standard begins with no role (§4.45.2), and a default
role, a role a client names as it connects, and the roles of every
database, USER_ADMIN, REPLICATION_ADMIN, OPERATOR, MONITOR and BACKUP,
are extensions.
Who may make a role is implementation-defined, and here it is the
database's owner and the users it allows. SQL-86 and SQL-92 have no
roles.

## See also

- [CREATE ROLE](../sql/statements/create-role.md),
  [SET ROLE](../sql/statements/set-role.md),
  [GRANT](../sql/statements/grant.md),
  [REVOKE](../sql/statements/revoke.md) and
  [DROP ROLE](../sql/statements/drop-role.md)
- [Concepts](03-concepts.md#privileges), for privileges
- [Users and Authentication](../operator/05-users.md)

Previous, [Routines](14-routines.md).
