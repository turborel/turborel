# DROP COLLATION

[Statements](README.md)

## NAME

DROP COLLATION: drop a collation

## SYNOPSIS

```
<drop collation statement> ::=
    DROP COLLATION <collation name> { RESTRICT | CASCADE }
```

## DESCRIPTION

DROP COLLATION drops a collation CREATE COLLATION made. Its columns and
domains go back to the default collation, each table's rows copied and its
indexes built again. That can take as long as ALTER TABLE, and it fails if a
constraint no longer holds, as when strings become duplicates. If it fails on
one table after another is done, the transaction can only roll back. A
table whose foreign key references one reverted after it is checked again,
so a key holds by the collation its referenced columns end with. The tables
reverted may be anyone's.

With RESTRICT it is refused while a view, a constraint or a generated
column's generation expression names the collation. With CASCADE the views
and constraints go too, and each such generated column is dropped first, as
ALTER TABLE DROP COLUMN with CASCADE drops it.

## RULES

1. It names a collation a definition made, not a built-in.
2. The transaction is not READ ONLY.

## PRIVILEGES

The collation's schema is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | No such collation, or, with RESTRICT, a view, constraint or generation expression names it |
| 42000 | -104 | Its user does not own the collation's schema |
| 23000 | -201 | A constraint no longer holds of a table's rows |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

```sql
CREATE COLLATION TIGHT FOR SQL_TEXT FROM CASE_INSENSITIVE NO PAD;
CREATE TABLE T (C VARCHAR(9) COLLATE ANN.TIGHT);
CREATE VIEW V AS SELECT C FROM T WHERE C COLLATE ANN.TIGHT = 'x';
INSERT INTO T VALUES ('Bob');
DROP COLLATION ANN.TIGHT RESTRICT;
DROP COLLATION ANN.TIGHT CASCADE;
SELECT COUNT(*) FROM T WHERE C = 'BOB';
SELECT COUNT(*) FROM T WHERE C = 'Bob';
DROP COLLATION ANN.TIGHT CASCADE;
```

```
OK
OK
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): view ANN.V names collation ANN.TIGHT, so it is dropped only with CASCADE [ISO/IEC 9075-2:2023 §11.44 SR4] (at character 15)
OK

----------------------
                    0
(1 row)

----------------------
                    1
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): no collation ANN.TIGHT that a definition made [ISO/IEC 9075-2:2023 §10.7 SR1] (at character 15)
```

## STANDARD

ISO/IEC 9075-2:2023 §11.44, Feature F690.

## SEE ALSO

[CREATE COLLATION](create-collation.md), [ALTER TABLE](alter-table.md), [REVOKE](revoke.md), [DROP SCHEMA](drop-schema.md)
