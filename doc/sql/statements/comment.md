# COMMENT

[Statements](README.md)

## NAME

COMMENT: set or take away the remark on a named object *(extension)*

## SYNOPSIS

```
<comment statement> ::=
    COMMENT ON <commented object> IS <comment text>

<comment text> ::= <character string literal> | NULL

<commented object> ::=
      SCHEMA <schema name>
    | TABLE <table name>
    | VIEW <table name>
    | COLUMN <table name> <period> <column name>
    | CONSTRAINT <constraint name> ON <table name>
    | CONSTRAINT <constraint name> ON DOMAIN <domain name>
    | ASSERTION <constraint name>
    | DOMAIN <domain name>
    | COLLATION <collation name>
    | SEQUENCE <sequence generator name>
    | TYPE <schema-resolved user-defined type name>
    | <specific routine designator>
    | TRIGGER <trigger name>
    | MODULE <SQL-server module name>
    | INDEX <index name>
    | PROPERTY GRAPH <property graph name>
    | GRAPH TYPE <graph type name>
    | GRAPH <graph name>
    | [ EMBEDDING | EXTERNAL ] MODEL <model name>
    | VECTOR PIPELINE <pipeline name>
    | EXTENSION <extension name>
    | XML SCHEMA <registered XML Schema name>
    | XQUERY MODULE <XQuery module name>
    | ROLE <role name>
    | USER <authorization identifier>
    | DATABASE <catalog name>
```

A `<specific routine designator>` names a function, a procedure or a
method, by its name and parameter types or by its specific name, as DROP
ROUTINE names one ([DROP ROUTINE](drop-routine.md)).

## DESCRIPTION

COMMENT ON keeps a remark on an object, a text that says what the object
is for. A remark NULL, or an empty one, takes the remark away. An object
has one remark at most, so a second one replaces the first.

The view of the Information Schema that lists an object shows its remark
in its last column, REMARKS, null where it has none. TABLES and VIEWS show
those of tables and views, COLUMNS those of columns, and so on for
schemas, domains and their constraints, table constraints, assertions,
collations, sequence generators, user-defined types, routines, triggers,
modules, indexes, property graphs, graph types, GQL graphs and registered
XML Schemas. ENABLED_ROLES and APPLICABLE_ROLES show a role's, USERS a
user's, EXTENSIONS an extension's, EMBEDDING_MODELS and VECTOR_PIPELINES
those of models and pipelines, and INFORMATION_SCHEMA_CATALOG_NAME the
database's. A remark on an XQuery module is kept, though no view lists
the modules.

A remark is a part of the definitions. It runs in the session's
transaction and is kept as the definitions are, through a crash, a
checkpoint, a backup, an export and each replica. It goes with its
object, so an object dropped and made again has none. A table renamed
keeps its remark and those of its columns and constraints, and a column
renamed keeps its own.

## RULES

1. The object exists. A name of a schema object written without its
   schema is of the session's default schema.
2. A schema named with its catalog is of this catalog, and DATABASE names
   this catalog, as the setting CATALOG.NAME names it.
3. TABLE names a base table or a view, and VIEW a view.
4. No remark is on a declared local temporary table, nor on one of its
   columns.
5. A remark is of at most 32767 characters.
6. The transaction is not READ ONLY.

## PRIVILEGES

The right to set a remark is the right to alter its object. The remark on
an object of a schema, a column or a constraint among them, is set by the
schema's owner, and that on an index by the owner of its table's schema.
That on a role is set by a holder of the role WITH ADMIN OPTION, and that
on a user by the database's owner or a holder of USER_ADMIN that manages
the user. Those on the database and on an extension are set by the
database's owner, or by any user of a database that has none.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | The statement is not one |
| 42000 | -103 | A rule above is broken |
| 42000 | -103 | The object named is not there, as DROP and ALTER refuse it |
| 3F000 | -103 | The schema named is not there, or is of another catalog |
| 22001 | -301 | The text is longer than 32767 characters |
| 42000 | -104 | Its user lacks the right to set the remark |
| 42T01 | -104 | A holder of USER_ADMIN named a user it does not manage |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

```sql
CREATE TABLE ORDERS (ID INTEGER PRIMARY KEY, TOTAL DECIMAL(9,2));
COMMENT ON TABLE ORDERS IS 'One row of each order taken';
COMMENT ON COLUMN ORDERS.TOTAL IS 'The amount due';
COMMIT;
SELECT COLUMN_NAME, REMARKS FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_NAME = 'ORDERS' ORDER BY ORDINAL_POSITION;
COMMENT ON COLUMN ORDERS.TOTAL IS NULL;
SELECT COUNT(REMARKS) FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_NAME = 'ORDERS';
COMMENT ON TABLE INVOICES IS 'Not there';
```

```
OK
OK
OK
OK
 COLUMN_NAME                                                  | REMARKS
--------------------------------------------------------------+--------------------------------------------------------------
 ID                                                           | NULL
 TOTAL                                                        | The amount due
(2 rows)
OK

----------------------
                    0
(1 row, with a warning: SQLSTATE 01003)
turborel: SQLCODE -103 (SQLSTATE 42000): there is no table ANN.INVOICES (at character 17)
```

## STANDARD

An extension: neither SQL-86, SQL-92 nor SQL:2023 has remarks. See
[CONFORMANCE.md](../../../CONFORMANCE.md#remarks).

## SEE ALSO

[The Information Schema](../07-information-schema.md#remarks),
[ALTER TABLE](alter-table.md)
