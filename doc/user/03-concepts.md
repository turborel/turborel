# Concepts

[Contents](README.md)

## Catalogs and schemas

The words set in italics here are defined again in the
[Glossary](../appendix/glossary.md).

A database is one *catalog*, made of *schemas*. A server may serve
several databases, each of its own, which share nothing, and a session
is of the one its client named as it connected, or of the server's
*default database* ([Several databases in one server](../operator/03-databases.md#several-databases-in-one-server)). A schema is a named set
of tables, views, domains, assertions, sequences, routines, types and
other objects, of one owner. Each user's own schema is named as the
user, by `CREATE SCHEMA AUTHORIZATION ANN`, and a user may have others.

An object is named in its schema, as `ANN.EMPLOYEES`. A name written
without a schema is of the session's default schema. That is the user's
own unless [SET SCHEMA](../sql/statements/set-schema.md) sets another
([Names and Qualification](../sql/03-names.md)).

A database kept in a *store* may have *copies*, each a database of its
own made as of a point of the other's log. A copy holds what was
committed by then, and what either changes after is its own
([Stores and Copies](../operator/12-stores.md)).

## Tables and views

A *base table* holds rows, each of a value for every column, of the
column's type ([Data Types](../sql/02-data-types.md)). A *view* is a
query given a name. It holds no rows, but gives those of its query each
time it is read.

```sql
CREATE VIEW ENGINEERS AS SELECT ID, NAME FROM EMPLOYEES WHERE DEPT = 'ENG';
SELECT * FROM ENGINEERS ORDER BY ID;
```

```
OK
           ID | NAME
--------------+--------------------------------
            1 | Ada
            2 | Grace
(2 rows)
```

A view of one table's rows and columns, as this one is, may be changed
through. An UPDATE of ENGINEERS changes EMPLOYEES
([CREATE VIEW](../sql/statements/create-view.md)).

A view may read other views, and call functions whose bodies read views
in turn. Each is read where it is named, within the one that names it,
and views and routine bodies nest so at most 16 deep
([Limits](../appendix/d-limits.md#nesting)).

## Domains

A *domain* is a data type with a default and constraints, which many
columns may share. A column of the domain MONEY is of its type, takes
its default, and keeps its constraints
([CREATE DOMAIN](../sql/statements/create-domain.md)).

## Users and authorization identifiers

Every session acts as an *authorization identifier*. A server's client
acts as the user it connected as. A schema belongs to one authorization
identifier, and privileges are granted to them. One user is the
database's owner, who manages the users
([Users and Authentication](../operator/05-users.md)), and grants the
role USER_ADMIN to users who manage the others too, REPLICATION_ADMIN
to users who change the group of replicas, and OPERATOR to users who run
the node's operations for it. The owner may
also bound what one user takes of the database at once, its connections,
its statements and the workers serving them, so one user cannot crowd
out the others ([Limits of a user](../operator/05-users.md#limits-of-a-user)).

A *role* is a name privileges are granted to, which is then granted to
users or to other roles. A session whose user holds a role acts with
the role's privileges as well as its user's once SET ROLE sets it
([CREATE ROLE](../sql/statements/create-role.md),
[SET ROLE](../sql/statements/set-role.md), [Roles](15-roles.md)).

## Privileges

The owner of a schema may do anything to what it holds. Anyone else may
do only what they are granted. SELECT reads a table, and INSERT, UPDATE
and DELETE change it. REFERENCES names it in a constraint, and TRIGGER
defines a trigger on it. USAGE uses a domain, a sequence or a type, and
EXECUTE runs a routine. A privilege granted WITH GRANT OPTION may be
granted on, and REVOKE takes it back, with what it allowed
([GRANT](../sql/statements/grant.md),
[REVOKE](../sql/statements/revoke.md)).

BOB is a user the database's owner made
([CREATE USER](../sql/statements/create-user.md)).

```sql
GRANT SELECT ON ENGINEERS TO BOB;
```

```
OK
```

After the grant BOB may read ENGINEERS, and so the engineers' names, but
not EMPLOYEES itself, nor anyone's salary.

## See also

[Names and Qualification](../sql/03-names.md), [CREATE
SCHEMA](../sql/statements/create-schema.md),
[GRANT](../sql/statements/grant.md) and [Users and
Authentication](../operator/05-users.md).

Next, [Retrieving Data](04-queries.md).
