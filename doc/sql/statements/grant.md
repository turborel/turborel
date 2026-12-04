# GRANT

[Statements](README.md)

## NAME

GRANT: give privileges, or roles

## SYNOPSIS

```
<grant statement> ::= <grant privilege statement> | <grant role statement>
    | <grant schema privilege statement>

<grant privilege statement> ::=
    GRANT <privileges> ON <object name>
    TO <grantee> [ { , <grantee> }... ]
    [ WITH HIERARCHY OPTION ]
    [ WITH GRANT OPTION ]
    [ GRANTED BY <grantor> ]

<grant role statement> ::=
    GRANT <role name> [ { , <role name> }... ]
    TO <grantee> [ { , <grantee> }... ]
    [ WITH ADMIN OPTION ]
    [ GRANTED BY <grantor> ]

<grant schema privilege statement> ::=
    GRANT <privileges> ON <schema object set>
    TO <grantee> [ { , <grantee> }... ]
    [ WITH GRANT OPTION ]
    [ GRANTED BY <grantor> ]

<schema object set> ::= { ALL | FUTURE } { TABLES | VIEWS | SEQUENCES } IN <schema scope>

<schema scope> ::=
    SCHEMA <schema name>
  | ALL SCHEMAS
  | SCHEMAS OWNED BY <authorization identifier>

<grantor> ::= CURRENT_USER | CURRENT_ROLE

<privileges> ::= ALL PRIVILEGES | <action> [ { , <action> }... ]

<action> ::=
      SELECT | DELETE
    | INSERT [ ( <column name list> ) ]
    | UPDATE [ ( <column name list> ) ]
    | REFERENCES [ ( <column name list> ) ]
    | SELECT ( <method name> [ ( [ <data type> [ { , <data type> }... ] ] ) ] [ { , ... }... ] )
    | TRIGGER
    | USAGE
    | UNDER
    | EXECUTE
    | DEBUG

<object name> ::=
      [ TABLE ] <table name>
    | DOMAIN <domain name>
    | COLLATION <collation name>
    | CHARACTER SET <character set name>
    | SEQUENCE <sequence generator name>
    | TYPE <user-defined type name>
    | SPECIFIC METHOD <specific method name>
    | [ INSTANCE | STATIC | CONSTRUCTOR ] METHOD <method name> ( [ <data type> [ { , <data type> }... ] ] ) FOR <user-defined type name>
    | MODULE <SQL-server module name>
    | SPECIFIC <routine type> <specific name>
    | <routine type> <routine name> [ ( [ <data type> [ { , <data type> }... ] ] ) ]
    | XML SCHEMA <registered XML Schema name>
    | XQUERY MODULE <XQuery module name>

<routine type> ::= ROUTINE | FUNCTION | PROCEDURE

<grantee> ::= PUBLIC | <authorization identifier>
```

## DESCRIPTION

GRANT gives each grantee privileges on a table, a view, a domain, a
collation CREATE COLLATION made, the character set SQL_TEXT, a sequence generator, a user-defined
type, a function a distinct type's definition made, a method, a function or procedure
CREATE FUNCTION or CREATE PROCEDURE made, a module CREATE MODULE
made, a registered XML Schema *(extension)*, or a registered XQuery
module *(extension)*:

| Privilege | Lets its holder |
|---|---|
| SELECT | read the table |
| INSERT | insert rows; on columns, insert rows naming only those columns |
| UPDATE | update the table; on columns, set only those columns |
| DELETE | delete rows |
| REFERENCES | name the table, or the columns, in a constraint: a foreign key that references them, a CHECK or an assertion that reads them |
| SELECT (methods) | invoke those methods of the typed table's type through a reference whose scope is the table, `r -> m()` |
| UNDER | define a subtype of the type, or a subtable or subview of the typed table or view |
| TRIGGER | define a trigger on the table, in a schema of its own (see [CREATE TRIGGER](create-trigger.md)) |
| USAGE | use the domain: define a column of it, CAST to it; use the collation: name it in COLLATE; use the character set: name it in CHARACTER SET, as a literal's introducer or in CREATE COLLATION; use the sequence generator: take its values by NEXT VALUE FOR; use the distinct type: name it as a column's type or a CAST's; use the registered XML Schema: name it in a type of XMLSCHEMA, XMLVALIDATE or IS VALID, validate by it without naming it, or import it in CREATE XML SCHEMA; use the registered XQuery module: import it in a query or in CREATE XQUERY MODULE |
| EXECUTE | invoke the function, by name or by a CAST to or from its distinct type; run the procedure by CALL; invoke the method; invoke each routine of the module |
| DEBUG | *(extension)* debug the function's or the procedure's executions in another session (see [GRANT DEBUG](grant-debug.md)) |

SELECT WITH HIERARCHY OPTION on a typed table is SELECT on each of its
subtables too, present and to come, and lets its holder name the table
with ONLY, as `FROM ONLY (t)`. REVOKE HIERARCHY OPTION FOR SELECT takes
the option back and leaves SELECT. SELECT on a typed table is SELECT on
each method of its type whose EXECUTE its grantor holds with grant
option.

A routine is named by its specific name, or by its name and, if more
than one routine of the schema has it, its parameters' types. A
distinct type's functions have the specific names of the type's name
and _TO_DISTINCT or _TO_SOURCE. ROUTINE names a function or a
procedure, FUNCTION only a function and PROCEDURE only a procedure.
EXECUTE on an attribute's observer lets its holder read the attribute,
and on its mutator set it. Their specific names are the type's name,
the attribute's and _OBSERVER or _MUTATOR, as POINT_X_OBSERVER, or they
are named as
`METHOD x () FOR t` and `METHOD x (type) FOR t`, of the type that
defines the attribute. A subtype's inherited attribute is read and set
by the same grants.
INSERT, UPDATE or REFERENCES without columns is the privilege on the
table and on each of its columns, and on each column added to it later.
ALL PRIVILEGES is every privilege its user may grant on the object, of
a routine EXECUTE alone ([GRANT DEBUG](grant-debug.md)).
PUBLIC is every authorization identifier, present and to come.

The privileges granted are those its user holds with grant option. The
owner of the object's schema holds these:

- every privilege on a base table, with grant option
- EXECUTE on a routine or a module of it, with grant option if the
  routine's body, or each of the module's, needs only privileges it
  holds with grant option
- USAGE on a registered XML Schema of it, with grant option
- the privileges of a view as the tables below give them, with TRIGGER
  on its own views too, but without grant option

An INSTEAD OF trigger gives the owner of its schema the privilege of its
event on its view, with grant option. Every user holds USAGE on the
permanently registered XML Schemas,
INFORMATION_SCHEMA.XS, XSI and SQLXML, and on the character set
INFORMATION_SCHEMA.SQL_TEXT, the one there is, each without grant
option. So no user holds USAGE on SQL_TEXT to grant, and a GRANT of it
grants nothing.
A privilege it does not hold with grant option is not granted, and the
statement completes with the warning SQLSTATE 01007. WITH GRANT OPTION
lets the grantees grant the privileges in turn.

The grantor is the session's user, or, with GRANTED BY CURRENT_ROLE,
the role it has set ([SET ROLE](set-role.md)). Without a user, as in a
trigger of a schema a role owns, the grantor is the role. The privileges a grantor
holds are its own, and, of a role, those of each role applicable for it.
A privilege a role granted stands while the role holds it with grant
option, through its roles too.

GRANT of roles grants each role to each grantee, a user, a role or
PUBLIC. The grantor holds each role WITH ADMIN OPTION, granted so to it
or to a role applicable for it. WITH ADMIN OPTION lets the grantees grant
the role, revoke it and drop it in turn. A role granted to a user brings
its privileges once the user's session sets it. A role granted to a role
is applicable for that role, so its privileges are the role's too.

USER_ADMIN is a role of every database *(extension)*, whose holders
manage the users other than the owner, the holders, the users the owner
protects and those that hold more than they do ([Managing users
without the owner](../../operator/05-users.md#managing-users-without-the-owner)).
Only the database's owner grants it, to users alone, without the admin
option, so the holders are the users it is granted to. A holder that
grants a role it holds WITH ADMIN OPTION grants it as any user does.
REPLICATION_ADMIN is another role of every database *(extension)*,
whose holders change the members of the group of replicas and move its
primary ([Managing replication without the
owner](../../operator/05-users.md#managing-replication-without-the-owner)).
It is granted as USER_ADMIN is, by the owner alone.
OPERATOR, MONITOR and BACKUP are roles of every database too, granted
so. The owner alone grants OPERATOR ([Running the database without the
owner](../../operator/05-users.md#running-the-database-without-the-owner)), and a holder of
USER_ADMIN grants MONITOR and BACKUP to the users it manages ([Monitoring
and backup users](../../operator/05-users.md#monitoring-and-backup-users)).

GRANT on a schema object set *(extension)* names the tables, views or
sequence generators of a schema. ON ALL grants on each the schema holds
now, as a GRANT naming it does, and passes over one on which the grantor
holds nothing. ON FUTURE grants on each created in the schema from then
on, by whoever creates it. The object is granted the privileges in the
statement that creates it, by the grantor of the GRANT ON FUTURE, so
REVOKE takes them as any it granted. The schema's owner, and a grantee
of the privilege on its future objects WITH GRANT OPTION, may grant
them. A grant on future objects is logged as other definitions are, so
it holds on every member of a replica group and after recovery.
INFORMATION_SCHEMA.FUTURE_PRIVILEGES shows those grants.

IN ALL SCHEMAS takes the objects of every schema, and IN SCHEMAS OWNED
BY those of every schema the identifier owns, schemas made after the
grant among them *(extension)*. Whose schema it is counts as each object
is created. The database's owner grants on them, and so does the
identifier on the future objects of its own schemas, and a grantee WITH
GRANT OPTION. An object takes a privilege the database's owner granted
as granted by the object's owner, the owner of its schema, so that owner
may revoke it from the object as any it granted.
INFORMATION_SCHEMA.FUTURE_PRIVILEGES shows the scope in SCHEMA_SCOPE,
SCHEMA, ALL SCHEMAS or SCHEMAS OWNED BY, the schema in OBJECT_SCHEMA and
the owner in SCHEMA_OWNER. When the database passes to another owner,
the grants of every schema the former owner made pass with it.

GRANT runs within the session's transaction, so ROLLBACK undoes it.
INFORMATION_SCHEMA.TABLE_PRIVILEGES, COLUMN_PRIVILEGES,
USAGE_PRIVILEGES, UDT_PRIVILEGES, ROUTINE_PRIVILEGES and
MODULE_PRIVILEGES show the privileges.

## RULES

1. The object exists. A table named without a schema is of the
   session's default schema.
2. Of a domain, a collation, a character set, a sequence generator, a type, a
   registered XML Schema or a registered XQuery module, USAGE alone is
   granted, of a routine EXECUTE or DEBUG alone, and of a
   module EXECUTE alone. Neither is granted of a table. No privilege is granted of a module's routine.
3. A routine's name designates exactly one routine of its routine type,
   counting the functions of distinct types. A name alone of overloads
   designates none, so one is named by its parameters' types or its
   specific name.
4. Each column named is the table's.
5. Of a temporary table, ALL PRIVILEGES alone is granted.
6. Of GRANTED BY CURRENT_USER, the session has a current user. Of
   GRANTED BY CURRENT_ROLE, it has set a role.
7. Each role granted exists, and no grantee is the role or a role
   applicable for it, so no role is granted to itself in a cycle.
8. The transaction is not READ ONLY.
9. USER_ADMIN, REPLICATION_ADMIN, OPERATOR, MONITOR and BACKUP are
   granted to no role and not to PUBLIC, and not WITH ADMIN OPTION.
10. Of a schema object set, the schema exists, if it names one. The privileges are
    SELECT, INSERT, UPDATE, DELETE, REFERENCES and TRIGGER of tables and
    views, and USAGE of sequence generators, with no column list. ALL
    PRIVILEGES names each of the kind. A GRANT on one is a statement of
    its own, not an element of CREATE SCHEMA.
11. A temporary table takes ALL PRIVILEGES alone, so ON ALL and ON
    FUTURE pass one over unless every privilege of a table is granted.

## PRIVILEGES

Each privilege granted is held by its grantor with grant option, or it
is not granted (SQLSTATE 01007). Each role granted is held by its
grantor WITH ADMIN OPTION (SQLSTATE 0P000). USER_ADMIN,
REPLICATION_ADMIN and OPERATOR are granted by the database's owner
alone, its grantor its user identifier (SQLSTATE 0P000), and MONITOR and
BACKUP by the owner and by a holder of USER_ADMIN to the users it
manages (SQLSTATE 42T01 of another). A privilege on a schema's future
objects is granted by the schema's owner, or by a grantee of it WITH
GRANT OPTION (SQLSTATE 42000, SQLCODE -104, if the grantor holds no
privilege on them). One on every schema's future objects is granted by
the database's owner, and one on those of the schemas an identifier
owns by the database's owner or that identifier, or by a grantee WITH
GRANT OPTION. A holder of USER_ADMIN grants neither. A future object takes a privilege only if its
grantor then holds it on the object with grant option.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | The statement is not written as the synopsis shows: a column list of SELECT, among others |
| 42000 | -103 | A rule above is broken |
| 3F000 | -103 | The schema of a schema object set does not exist |
| 42000 | -104 | The grantor neither owns the schema of an ON FUTURE grant, nor the database of one IN ALL SCHEMAS or IN SCHEMAS OWNED BY, nor is the identifier of the latter, nor holds a privilege on those future objects |
| 0A000 | -900 | The object is a character set other than SQL_TEXT, or a translation |
| 0P000 | -104 | The grantor holds a role granted not WITH ADMIN OPTION, or grants USER_ADMIN, REPLICATION_ADMIN or OPERATOR and is not the database's owner, or MONITOR or BACKUP and is neither the owner nor a holder of USER_ADMIN |
| 42T01 | -104 | A holder of USER_ADMIN grants MONITOR or BACKUP to a user it does not manage |
| 25000 | -917 | The transaction is READ ONLY |
| 01007 | 0 | Not an error: a privilege was not held with grant option, and is not granted |

## EXAMPLES

Of a table STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(30), SALARY
DECIMAL(9,2)), run by its owner ANN:

```sql
GRANT SELECT, UPDATE (SALARY) ON STAFF TO BOB WITH GRANT OPTION;
GRANT INSERT ON TABLE STAFF TO PUBLIC;
COMMIT;
```

```
OK
OK
OK
```

Then by BOB:

```sql
SELECT NAME FROM ANN.STAFF;
UPDATE ANN.STAFF SET NAME = 'x';
UPDATE ANN.STAFF SET SALARY = 7300;
GRANT SELECT ON ANN.STAFF TO CAROL;
GRANT DELETE ON ANN.STAFF TO CAROL;
COMMIT;
```

```
 NAME
--------------------------------
 Ada
(1 row)
turborel: SQLCODE -104 (SQLSTATE 42000): BOB has no UPDATE(NAME) privilege on ANN.STAFF [X3.135-1986 §8.12 SR1; X3.135-1986 §6.6 SR3] (at character 7)
OK
OK
OK, with a warning: SQLSTATE 01007
OK
```

BOB holds no DELETE to grant, so CAROL is given none. The privileges,
as the Information Schema shows them, ANN's own left out:

```sql
SELECT GRANTOR, GRANTEE, PRIVILEGE_TYPE, IS_GRANTABLE FROM INFORMATION_SCHEMA.TABLE_PRIVILEGES
    WHERE TABLE_NAME = 'STAFF' AND GRANTEE <> 'ANN' ORDER BY 2, 3;
```

```
 GRANTOR                                                      | GRANTEE                                                      | PRIVILEGE_TYPE                                               | IS_GRANTABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 ANN                                                          | BOB                                                          | SELECT                                                       | YES
 ANN                                                          | PUBLIC                                                       | INSERT                                                       | NO
(2 rows)
```

BOB's UPDATE is on SALARY alone, so it is a column privilege, in
COLUMN_PRIVILEGES. Grants refused:

```sql
GRANT SELECT ON NOPE TO BOB;
GRANT USAGE ON STAFF TO BOB;
GRANT SELECT (NAME) ON STAFF TO BOB;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): table ANN.NOPE is not defined [X3.135-1986 §5.4 SR5] (at character 16)
turborel: SQLCODE -103 (SQLSTATE 42000): USAGE is granted on a domain, not on table ANN.STAFF [ISO/IEC 9075:1992 §11.36 SR1] (at character 15)
turborel: SQLCODE -102 (SQLSTATE 42000): expected a <privilege method list>, found NAME (at character 14)
```

EXECUTE on the observer and the mutator of an attribute of a type
POINT, by ANN, the type's owner. Y has both, so METHOD Y names neither
without its types:

```sql
CREATE TYPE POINT AS (X INTEGER, Y INTEGER) NOT FINAL;
GRANT EXECUTE ON SPECIFIC FUNCTION POINT_X_OBSERVER TO BOB;
GRANT EXECUTE ON METHOD X (INTEGER) FOR POINT TO BOB;
GRANT EXECUTE ON METHOD Y FOR POINT TO BOB;
COMMIT;
```

```
OK
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): METHOD Y FOR ANN.POINT designates both the observer and the mutator of its attribute [ISO/IEC 9075-2:2023 §10.6 SR3c] (at character 24)
OK
```

Roles, by ANN, who may create them:

```sql
CREATE ROLE CLERK;
CREATE ROLE SENIOR;
GRANT CLERK TO SENIOR;
GRANT SENIOR TO BOB WITH ADMIN OPTION;
GRANT SENIOR TO CLERK;
COMMIT;
```

```
OK
OK
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): CLERK is SENIOR or a role applicable for it, a cycle [ISO/IEC 9075-2:2023 §12.5 SR1] (at character 6)
OK
```

Then by BOB, who holds SENIOR WITH ADMIN OPTION but not CLERK, though
CLERK is applicable for SENIOR:

```sql
GRANT SENIOR TO CAROL;
GRANT CLERK TO CAROL;
COMMIT;
```

```
OK
turborel: SQLCODE -104 (SQLSTATE 0P000): BOB holds CLERK WITH ADMIN OPTION by none of its applicable roles [ISO/IEC 9075-2:2023 §12.5 GR1] (at character 6)
OK
```

### USAGE on the character set

Run by ANN, who holds USAGE on SQL_TEXT as every user does, but not
to grant:

```sql
GRANT USAGE ON CHARACTER SET SQL_TEXT TO BOB WITH GRANT OPTION;
GRANT ALL PRIVILEGES ON CHARACTER SET INFORMATION_SCHEMA.SQL_TEXT TO CAROL;
GRANT USAGE ON CHARACTER SET LATIN1 TO BOB;
COMMIT;
SELECT GRANTOR, GRANTEE, IS_GRANTABLE FROM INFORMATION_SCHEMA.USAGE_PRIVILEGES
    WHERE OBJECT_TYPE = 'CHARACTER SET' ORDER BY 1, 2;
```

```
OK, with a warning: SQLSTATE 01007
OK, with a warning: SQLSTATE 01007
turborel: SQLCODE -900 (SQLSTATE 0A000): a privilege on the character set LATIN1 is valid SQL, but a character set other than SQL_TEXT and a translation are never implemented (at character 15)
OK
 GRANTOR                                                      | GRANTEE                                                      | IS_GRANTABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 _SYSTEM                                                      | PUBLIC                                                       | NO
(1 row)
```

### Privileges on a schema's future objects

Run by ANN, who owns schema ANN *(extension)*:

```sql
GRANT SELECT ON FUTURE TABLES IN SCHEMA ANN TO BOB WITH GRANT OPTION;
GRANT SELECT, INSERT ON ALL TABLES IN SCHEMA ANN TO CAROL;
COMMIT;
```

```
OK
OK
OK
```

Then by BOB, who holds SELECT on ANN's future tables to grant, but no
DELETE:

```sql
GRANT SELECT ON FUTURE TABLES IN SCHEMA ANN TO CAROL;
GRANT DELETE ON FUTURE TABLES IN SCHEMA ANN TO CAROL;
COMMIT;
SELECT GRANTOR, GRANTEE, OBJECT_TYPE, PRIVILEGE_TYPE, IS_GRANTABLE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES
    ORDER BY 1;
```

```
OK
OK, with a warning: SQLSTATE 01007
OK
 GRANTOR                                                      | GRANTEE                                                      | OBJECT_TYPE                                                  | PRIVILEGE_TYPE                                               | IS_GRANTABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 ANN                                                          | BOB                                                          | TABLE                                                        | SELECT                                                       | YES
 BOB                                                          | CAROL                                                        | TABLE                                                        | SELECT                                                       | NO
(2 rows)
```

Then by ANN, a table made after the grants:

```sql
CREATE TABLE PROJECTS (ID INTEGER PRIMARY KEY, TITLE VARCHAR(40));
INSERT INTO PROJECTS VALUES (1, 'Atlas');
COMMIT;
SELECT GRANTOR, GRANTEE, PRIVILEGE_TYPE, IS_GRANTABLE FROM INFORMATION_SCHEMA.TABLE_PRIVILEGES
    WHERE TABLE_NAME = 'PROJECTS' AND GRANTEE <> 'ANN' ORDER BY 2;
```

```
OK
OK
OK
 GRANTOR                                                      | GRANTEE                                                      | PRIVILEGE_TYPE                                               | IS_GRANTABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 ANN                                                          | BOB                                                          | SELECT                                                       | YES
(1 row)
```

PROJECTS took SELECT for BOB from ANN, and then for CAROL from BOB, with
no further statement. ANN sees the grant it made, and BOB's to CAROL is
BOB's to see. CAROL's INSERT was granted ON ALL, so it is on STAFF
alone. Then by CAROL:

```sql
SELECT TITLE FROM ANN.PROJECTS;
INSERT INTO ANN.PROJECTS VALUES (2, 'Borealis');
```

```
 TITLE
------------------------------------------
 Atlas
(1 row)
turborel: SQLCODE -104 (SQLSTATE 42000): CAROL has no INSERT(ID) privilege on ANN.PROJECTS [X3.135-1986 §8.7 SR1; X3.135-1986 §6.6 SR3] (at character 12)
```

### Privileges on every schema's future objects

Run by ANN, who owns the database *(extension)*:

```sql
GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO CAROL;
GRANT INSERT ON FUTURE TABLES IN SCHEMAS OWNED BY BOB TO CAROL;
COMMIT;
SELECT GRANTEE, SCHEMA_SCOPE, SCHEMA_OWNER, PRIVILEGE_TYPE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES
    ORDER BY 4 DESC;
```

```
OK
OK
OK
 GRANTEE                                                      | SCHEMA_SCOPE                                                 | SCHEMA_OWNER                                                 | PRIVILEGE_TYPE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 CAROL                                                        | ALL SCHEMAS                                                  | NULL                                                         | SELECT
 CAROL                                                        | SCHEMAS OWNED BY                                             | BOB                                                          | INSERT
(2 rows)
```

Then by BOB, a schema made after the grants, and a table in it:

```sql
CREATE SCHEMA LEDGER AUTHORIZATION BOB;
CREATE TABLE LEDGER.ORDERS (ID INTEGER PRIMARY KEY, ITEM VARCHAR(30));
COMMIT;
```

```
OK
OK
OK
```

Then by CAROL, who holds SELECT and INSERT on ORDERS with no further
statement:

```sql
INSERT INTO LEDGER.ORDERS VALUES (1, 'Lamp');
SELECT ITEM FROM LEDGER.ORDERS;
COMMIT;
```

```
OK
 ITEM
--------------------------------
 Lamp
(1 row)
OK
```

## STANDARD

ISO/IEC 9075:1992 §11.36, and X3.135-1986 §6.6 (the `<privilege
definition>` of a `<schema>`), whose privileges are on tables, with
UPDATE alone of a column list. Outside a `<schema definition>`, GRANT is
SQL-92's `<SQL schema statement>` [ISO/IEC 9075:1992 §20.1]. Of a collation, a character
set or a sequence generator, ISO/IEC 9075-2:2023 §12.2 and §12.3.
PUBLIC's USAGE on SQL_TEXT is not grantable, as ISO/IEC 9075-2:2023
§10.5 SR2 has it. ISO/IEC 9075:1992 §10.4 SR2 granted it WITH GRANT
OPTION, and the newer text prevails. Of a registered XML
Schema, ISO/IEC 9075-14:2006 draft leaves how USAGE is granted to the
implementation [§4.7.1]. XML SCHEMA is Turborel's, granted as on a
sequence generator, and so is XQUERY MODULE, of the XQuery modules
Turborel registers. GRANT of roles is
ISO/IEC 9075-2:2023 §12.5 (Feature T331), and GRANTED BY §12.8 (T332).
DEBUG is an extension ([GRANT DEBUG](grant-debug.md)), and so are the
roles of every database, USER_ADMIN, REPLICATION_ADMIN, OPERATOR,
MONITOR and BACKUP. SQL:2023 grants on one object at a time, so GRANT on
a schema object set, ALL or FUTURE, is an extension (RULES.md D3030),
and so are its scopes ALL SCHEMAS and SCHEMAS OWNED BY (RULES.md
D3250) and INFORMATION_SCHEMA.FUTURE_PRIVILEGES.

## SEE ALSO

[REVOKE](revoke.md), [GRANT DEBUG](grant-debug.md), [CREATE SCHEMA](create-schema.md),
[CREATE USER](create-user.md), [CREATE ROLE](create-role.md),
[SET ROLE](set-role.md), [Users and Authentication](../../operator/05-users.md)
