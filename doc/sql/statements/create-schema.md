# CREATE SCHEMA

[Statements](README.md)

## NAME

CREATE SCHEMA: define a schema

## SYNOPSIS

```
<schema definition> ::=
    CREATE SCHEMA <schema name clause>
    [ DEFAULT CHARACTER SET SQL_TEXT ]
    [ <schema element>... ]

<schema name clause> ::=
      <schema name>
    | AUTHORIZATION <authorization identifier>
    | <schema name> AUTHORIZATION <authorization identifier>

<schema name> ::= [ <catalog name> . ] <identifier>

<schema element> ::=
      <table definition>
    | <view definition>
    | <domain definition>
    | <assertion definition>
    | <SQL-invoked routine>
    | <SQL-server module definition>
    | <role definition>
    | <grant statement>
```

A `<grant statement>` grants privileges or roles (see [GRANT](grant.md)),
and a `<role definition>` is [CREATE ROLE](create-role.md).

Each element is the statement of its own page. They are [CREATE TABLE](create-table.md),
[CREATE VIEW](create-view.md), [CREATE DOMAIN](create-domain.md),
[CREATE ASSERTION](create-assertion.md), [CREATE FUNCTION](create-function.md),
[CREATE PROCEDURE](create-procedure.md), [CREATE MODULE](create-module.md)
and [GRANT](grant.md). The routines are made after the tables, views and
assertions, the modules after the routines, and a GRANT of EXECUTE on
one of them is applied once they are made.

## DESCRIPTION

CREATE SCHEMA defines a schema, and the tables, views, domains,
assertions and privileges written in it. Without a name, the schema is
named as its authorization identifier. Its owner is its AUTHORIZATION,
or, written without one, the session's authorization identifier. A
session creates only its own schemas, and those of the role it has set
([SET ROLE](set-role.md)) or of a role applicable for it. A schema a
role owns is used by each session that has set the role. Its roles are
created and granted first, by its owner.

A name written without a schema in an element is of this schema. The
elements are made together. A view may read a table written after it,
and a CHECK may read a view of the schema. The domains are made before
the tables whose columns are of them. A schema definition is made
whole, or not at all, so if an element breaks a rule, none is made.

Run by a session, CREATE SCHEMA is part of the session's transaction,
and begins one if none is active. The session uses the schema at once,
other sessions once the transaction commits, and ROLLBACK undoes it.
Until the transaction ends, it holds the schema's name. Another
transaction creating a schema of the name waits under LOCKS.WAIT ON,
or is refused under LOCKS.WAIT OFF. LOCKS.WAIT is ON in a database a
server serves, and OFF in one a program embeds. It is refused in a READ ONLY
transaction, or when SET TRANSACTION has made the next one READ ONLY.

## RULES

1. No schema of the name exists, and the name is not MODULE, even
   delimited, as MODULE names a session's declared temporary tables
   ([Names and Qualification](../03-names.md#module)).
2. A catalog named is the one catalog.
3. Run by a session, its AUTHORIZATION, if written, is the session's
   authorization identifier, its current role, or a role applicable for
   that role.
4. Each element names its objects in this schema, if it names their
   schema.
5. Each element follows its own statement's rules.
6. The transaction, active or next, is not READ ONLY.

A GRANT of a privilege the owner does not hold with grant option grants
nothing. The schema is made, with the warning SQLSTATE 01007.

## PRIVILEGES

None beyond rule 3, and each element's own.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | A schema of the name exists, or the name is MODULE; an element names an object in another schema; an element breaks a rule of its own |
| 3D000 | -103 | It names a catalog other than the one there is |
| 42000 | -104 | Run by a session, its AUTHORIZATION is another's, not a role the session has enabled |
| 25000 | -917 | The transaction, active or next, is READ ONLY |
| TB911 | -911 | Another transaction holds the schema's name, under LOCKS.WAIT OFF, or a wait for it would deadlock or passed LOCKS.TIMEOUT_MS |
| 0A000 | -900 | It names a character set other than SQL_TEXT |
| 01007 | 0 | Not an error: a privilege granted was not held with grant option |

## EXAMPLES

```sql
CREATE SCHEMA SHOP
    CREATE DOMAIN MONEY AS DECIMAL(9,2) CHECK (VALUE >= 0)
    CREATE TABLE ITEMS (ID INTEGER PRIMARY KEY, PRICE MONEY)
    CREATE VIEW CHEAP AS SELECT ID FROM ITEMS WHERE PRICE < 10
    GRANT SELECT ON CHEAP TO PUBLIC;
COMMIT;
SELECT SCHEMA_NAME, SCHEMA_OWNER FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'SHOP';
```

```
OK
OK
 SCHEMA_NAME                                                  | SCHEMA_OWNER
--------------------------------------------------------------+--------------------------------------------------------------
 SHOP                                                         | ANN
(1 row)
```

Run so with ROLLBACK in place of COMMIT, the schema is undone, and the
query finds no row.

Of a session whose transaction has created a schema HELD, not yet
committed, another creating it under LOCKS.WAIT OFF:

```
turborel: SQLCODE -911 (SQLSTATE TB911): schema HELD is locked by another transaction; locking is no-wait, so the statement is rejected and undone [X3.135-1986 §7.3 GR3b]
```

Schemas refused, run by ANN:

```sql
CREATE SCHEMA SHOP;
CREATE SCHEMA OTHER AUTHORIZATION BOB;
CREATE SCHEMA Y CREATE TABLE Z.T (K INTEGER);
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): a schema SHOP already exists [X3.135-1986 §6.1 SR1; ISO/IEC 9075:1992 §11.1 SR3, §21.2.1, §21.3.2]
turborel: SQLCODE -104 (SQLSTATE 42000): ANN may create its own schema only, not BOB's [ISO/IEC 9075:1992 §11.1 AR1]
turborel: SQLCODE -103 (SQLSTATE 42000): table Z.T is not in schema Y [X3.135-1986 §6.2 SR1] (at character 29)
```

## STANDARD

ISO/IEC 9075:1992 §11.1, and X3.135-1986 §6.1, whose `<schema>` is
CREATE SCHEMA AUTHORIZATION with tables, views and privileges. Which
privileges a schema definition needs is implementation-defined [§11.1
AR1], and here a session's schema is its own. A `<schema definition>` run directly
is part of the transaction [§20.1 GR6b ii, iii].

## SEE ALSO

[DROP SCHEMA](drop-schema.md), [SET SCHEMA](set-schema.md),
[CREATE TABLE](create-table.md), [Concepts](../../user/03-concepts.md)
