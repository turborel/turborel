# DROP SCHEMA

[Statements](README.md)

## NAME

DROP SCHEMA: drop a schema

## SYNOPSIS

```
<drop schema statement> ::= DROP SCHEMA <schema name> <drop behavior>

<schema name> ::= [ <catalog name> . ] <identifier>

<drop behavior> ::= CASCADE | RESTRICT
```

## DESCRIPTION

DROP SCHEMA drops a schema. RESTRICT refuses the drop if the schema
holds anything at all. CASCADE drops what it holds first, each kind as
its own statement drops it with CASCADE, and the schema last.

| What the schema holds | CASCADE drops it as |
|---|---|
| A vector pipeline or an embedding model | [DROP VECTOR PIPELINE](drop-vector-pipeline.md), [DROP EMBEDDING MODEL](drop-embedding-model.md) |
| A GQL graph or a graph type | [DROP GRAPH](drop-graph.md), [DROP GRAPH TYPE](drop-graph-type.md) |
| A property graph | [DROP PROPERTY GRAPH](drop-property-graph.md) |
| A module | [DROP MODULE](drop-module.md) |
| A table, and so the views, constraints and assertions of other schemas that refer to it | [DROP TABLE](drop-table.md) |
| A view left | [DROP VIEW](drop-view.md) |
| A domain | [DROP DOMAIN](drop-domain.md) |
| An assertion left | [DROP ASSERTION](drop-assertion.md) |
| A trigger left | [DROP TRIGGER](drop-trigger.md) |
| A routine left, a distance function among them, with what of other schemas invokes it | [DROP ROUTINE](drop-routine.md) |
| A registered XQuery module or XML Schema | [DROP XQUERY MODULE](drop-xquery-module.md), [DROP XML SCHEMA](drop-xml-schema.md) |
| A collation | [DROP COLLATION](drop-collation.md) |
| A sequence generator | [DROP SEQUENCE](drop-sequence.md) |
| A user-defined type, once the tables of it are gone | [DROP TYPE](drop-type.md) |

The rows are in the order of the drops. A column of one of the schema's
collations in another schema's table is made of the default collation.
Its rows are copied, and that can fail if a constraint no longer holds.

Either way, a module of another schema whose SCHEMA or PATH names it is
dropped too ([CREATE MODULE](create-module.md)). CASCADE also drops a
constraint named in the schema of a table or a domain of another schema
*(extension)*, as [ALTER TABLE](alter-table.md) or
[ALTER DOMAIN](alter-domain.md) DROP CONSTRAINT drops it. So is a view,
a routine or a trigger of another schema whose text maps the schema by
`XMLMAP(SCHEMA ...)` ([XML Values](../19-xml.md)). RESTRICT refuses the
drop while there is any of these.

Before all that, CASCADE drops each generated column of another schema's
table whose generation expression names one of the schema's domains or
collations, as ALTER TABLE DROP COLUMN with CASCADE drops it.

DROP SCHEMA runs within the session's transaction, so ROLLBACK undoes
it.

## RULES

1. The schema exists, and a catalog named is the one catalog.
2. Its user owns the schema.
3. With RESTRICT, the schema holds nothing, names no constraint of a
   table or domain of another schema, and no view, routine or trigger of
   another schema maps it by XMLMAP.
4. The transaction is not READ ONLY.

## PRIVILEGES

The schema is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | No `<drop behavior>` is written |
| 3F000 | -103 | There is no such schema, or a catalog other than the one there is is named |
| 42000 | -103 | RESTRICT, and the schema holds something |
| 42000 | -104 | Its user does not own the schema |
| 23000 | -201 | A constraint no longer holds of the rows of a table reverted |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

Run by ANN, of a schema SHOP of a table ITEMS and a view of it:

```sql
DROP SCHEMA SHOP RESTRICT;
DROP SCHEMA SHOP CASCADE;
ROLLBACK;
SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'SHOP';
DROP SCHEMA NOPE CASCADE;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): schema SHOP holds SHOP.ITEMS, so it is dropped only with CASCADE [ISO/IEC 9075:1992 §11.2 SR3] (at character 12)
OK
OK
 SCHEMA_NAME
--------------------------------------------------------------
 SHOP
(1 row)
turborel: SQLCODE -103 (SQLSTATE 3F000): there is no schema NOPE [ISO/IEC 9075:1992 §11.2 SR2] (at character 12)
```

Run by BOB:

```sql
DROP SCHEMA ANN CASCADE;
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): schema ANN is owned by ANN, not BOB [ISO/IEC 9075:1992 §11.2 AR1] (at character 12)
```

## STANDARD

ISO/IEC 9075:1992 §11.2, and of its collations ISO/IEC 9075-2:2023 §11.2 GR5.
SQL-86 has no DROP SCHEMA. Dropping the
constraints named in the schema of another schema's tables and domains,
which SQL-92 leaves, is an extension.

## SEE ALSO

[CREATE SCHEMA](create-schema.md), [DROP TABLE](drop-table.md),
[DROP VIEW](drop-view.md), [DROP DOMAIN](drop-domain.md),
[DROP ROUTINE](drop-routine.md), [DROP MODULE](drop-module.md),
[DROP SEQUENCE](drop-sequence.md), [DROP TYPE](drop-type.md),
[DROP COLLATION](drop-collation.md), [DROP XML SCHEMA](drop-xml-schema.md)
