# DROP TYPE

[Statements](README.md)

## NAME

DROP TYPE: drop a distinct or structured type

## SYNOPSIS

```
<drop data type statement> ::= DROP TYPE <user-defined type name> <drop behavior>

<drop behavior> ::= CASCADE | RESTRICT
```

## DESCRIPTION

DROP TYPE drops a user-defined type, a distinct type's two functions,
a structured type's observers, mutators and constructor, the type's
methods, and the privileges on them. RESTRICT refuses the drop if a
column is of the type, an array of it or a type based on it, if another
type's source is based on it, or if a view, a constraint, an assertion,
a generated column or a routine names it or invokes one of its functions, or a routine's parameter or
result is of it. A structured type is held, too, by a subtype, a typed
table or view of it, an attribute or reference of it, and a cast or a
transform group that names it.

CASCADE drops it all the same, with every type based on it. Each column
of one of those types, and each generated column that names one, is
dropped first, as [ALTER TABLE](alter-table.md) DROP COLUMN with
CASCADE drops it, and
the views, constraints and assertions that name one are dropped, and
the routines of one or that use one, with what invokes them. A
structured type's subtypes go with it, with their typed tables and
views, and the casts, orderings and transform groups of each. A drop
that would drop every column of a table is refused before it drops any.

DROP TYPE runs within the session's transaction, so ROLLBACK undoes it.

## RULES

1. The type exists, and its user owns the type's schema.
2. With RESTRICT, nothing is based on the type, names it or invokes its
   functions.
3. With CASCADE, no table would lose every column.
4. The transaction is not READ ONLY.

## PRIVILEGES

The type's schema is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | No `<drop behavior>` is written |
| 42000 | -103 | A rule above is broken |
| 42000 | -104 | Its user does not own the type's schema |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

Of the types and table of [CREATE TYPE](create-type.md):

```sql
CREATE VIEW HEAVY AS SELECT ID FROM PARCELS WHERE MASS > GRAMS(300);
DROP TYPE GRAMS CASCADE;
SELECT * FROM PARCELS;
SELECT COUNT(*) FROM INFORMATION_SCHEMA.VIEWS WHERE TABLE_NAME = 'HEAVY';
DROP TYPE MONEY RESTRICT;
```

```
OK
OK
           ID |        PRICE
--------------+--------------
            1 |        12.50
            2 |         8.00
(2 rows)

----------------------
                    0
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): column ANN.PARCELS.PRICE is of a type based on ANN.MONEY, so it is dropped only with CASCADE [ISO/IEC 9075-2:2023 §11.59 SR4b] (at character 10)
```

```sql
DROP TYPE NOPE CASCADE;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): there is no type ANN.NOPE [ISO/IEC 9075-2:2023 §11.59 SR3] (at character 10)
```

## STANDARD

ISO/IEC 9075-2:2023 §11.59, Feature S011. A transform group that
[CREATE TRANSFORM](create-transform.md) made for the type counts against
RESTRICT. SQL-86 and SQL-92 have no user-defined types. See
[CONFORMANCE.md](../../../CONFORMANCE.md#distinct-types).

## SEE ALSO

[CREATE TYPE](create-type.md), [ALTER TYPE](alter-type.md),
[ALTER TABLE](alter-table.md), [DROP CAST](drop-cast.md),
[DROP ORDERING](drop-ordering.md), [DROP TRANSFORM](drop-transform.md)
