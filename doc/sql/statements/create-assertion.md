# CREATE ASSERTION

[Statements](README.md)

## NAME

CREATE ASSERTION: define an assertion

## SYNOPSIS

```
<assertion definition> ::=
    CREATE ASSERTION <constraint name> CHECK ( [ WITH <XML lexically scoped options> ] <search condition> )
    [ <constraint attributes> ]
```

The `<constraint attributes>` are those of [CREATE TABLE](create-table.md).

## DESCRIPTION

CREATE ASSERTION defines an assertion. That is a constraint of its
schema, on no one table, which holds while its condition is not false.
It is checked as it is made, and so it is made only if it holds. Then
it is checked at the end of each statement that changes a table it
reads, or, if it is deferred, at commit.

Its XML options, XMLNAMESPACES and XMLBINARY, are in scope of its
condition, and kept with its text
([XML Values](../19-xml.md#xml-options-of-a-scope)).

CREATE ASSERTION runs within the session's transaction, so ROLLBACK undoes
it.

### How an assertion is checked

After a statement that changes a table it reads, an assertion is
checked from the rows the statement changed if every conjunct has one
of the forms below. Otherwise it is checked whole. Whichever way, a
statement fails exactly when the condition is false after it, with the
same error and warning.

Of each form, `p` and `x` are made of columns, constants, arithmetic,
comparisons, IS NULL, LIKE and CASE alone. They are of the one table's
row, through the filters and columns of views of it.

- `NOT EXISTS (SELECT ... FROM T WHERE p)` is checked from the rows the
  statement inserted or updated.
- `(SELECT MAX(x) FROM T WHERE p)` less than a constant, or not greater,
  and MIN greater than one, or not less, are checked the same way. These
  are called bounded.
- MAX greater than a constant, or not less, and MIN less, or not greater,
  hold if a row the statement inserted or updated reaches the constant,
  or if the statement changed none of the rows. Otherwise they are
  checked whole. MAX equal to a constant is both MAX not greater and MAX
  not less, and MIN alike.
- MAX unequal to a constant holds if a row the statement inserted or
  updated is greater, or if the statement only brought in rows less
  than it, and MIN alike. Otherwise it is checked whole.
- `(SELECT COUNT(*) FROM T WHERE p)` compared with a constant, and
  COUNT(x), are judged of a count the assertion keeps, with how many
  rows the statement brought into the count or took out of it.
- COUNT(DISTINCT x) is checked from how many values the statement
  brought in or took out, and a row that keeps its value changes
  nothing. It is checked whole only if the change may move the count
  toward breaking the comparison, or if the transaction reads at a
  snapshot of each statement.
- `(SELECT SUM(x) FROM T WHERE p)` compared with a constant, and AVG
  compared with an exact one, of exact numbers `x`, are judged of totals
  the assertion keeps. The totals are the values counted, the nulls and
  their sum, as each transaction sees them, with what the statement
  changed. Out of range, the sum raises 22003 as it would checked whole.
  SUM and AVG of approximate numbers, or of DISTINCT, are checked whole.
  INFORMATION_SCHEMA.ASSERTION_TOTALS shows the totals.

Where `x` may be null, the warning of a null eliminated depends on
every row. `x` may be null unless it is a column NOT NULL or of the
PRIMARY KEY, not DEFERRABLE, or one `p` is not true of when null. Then
the assertion is checked from the change only if a row of it has `x`
null or a warning was raised already, and otherwise whole. Of a count
kept, and of the other forms, the nulls of `x` are judged from the
totals in the same way.

Two transactions conflict at commit (SQLCODE -911) only if both move a
sum, a mean or a count the same way. A sum conflicts moved either way,
a mean and a count moved toward their bound, and an equality or
inequality moved any way by both.

`NOT EXISTS`, and MAX or MIN bounded, may also be of inner joins of
tables, a table joined to itself among them. The rows the statement
inserted or updated of each table are joined to the others as they are,
through an index where there is one. They may also be of a grouping of
one table's rows, with `HAVING` of the group. Then only the groups of
the rows the statement changed, as they are and as they were, are made
again, of their whole rows. That is not done of SUM or AVG of
approximate numbers. Where a set function's argument may be null, the
grouping is checked whole unless a warning is raised.

These are always checked whole:

- an outer join, UNION, EXCEPT or INTERSECT
- a grouping of a join
- COUNT, or a greatest reached, of a join
- a change of more rows than the lesser of
  [MEMORY.WORK_BYTES](../../appendix/c-settings.md) and 4 MiB holds

A deferred assertion is checked once, however many statements of the
transaction changed a table it reads. One of a single `NOT EXISTS`, or
of conjuncts each `NOT EXISTS` or MAX or MIN bounded whose conditions
raise no error and whose `x` is never null, is checked from each row
the transaction wrote while it was deferred. One of any other of the
forms above, of joins and groupings too, is checked from all those rows
together once it is checked. Each row is taken as it is and as it was
before the transaction first changed it while the assertion was
deferred, and a count at one snapshot as for an immediate one. Any
other deferred assertion is checked whole.

## RULES

1. The assertion's schema exists, and its user owns it. An assertion
   named without a schema is of the session's default schema.
2. No constraint of the schema has the name.
3. Its condition holds as it is made.
4. Its condition contains no USER, CURRENT_USER, SESSION_USER or
   SYSTEM_USER, no CURRENT_DATE, CURRENT_TIME or CURRENT_TIMESTAMP, is
   not possibly non-deterministic, and reads no temporary table.
5. The transaction is not READ ONLY.

## PRIVILEGES

REFERENCES on each column the condition names of a table it reads, or,
if it names none, on one column of each table it reads.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 3F000 | -103 | The schema does not exist |
| 42000 | -103 | A rule above is broken |
| 42000 | -104 | Its user does not own the schema, or lacks the REFERENCES it needs |
| 23000 | -201 | The condition is false as it is made |
| 25000 | -917 | The transaction is READ ONLY |

Once it is made, a statement that leaves the assertion false fails with
SQLSTATE 23000, SQLCODE -201. A COMMIT at which a deferred one is false
fails with SQLSTATE 40002, SQLCODE -913, and the transaction is rolled
back.

## EXAMPLES

These use the table LEDGER of [CREATE DOMAIN](create-domain.md).

```sql
CREATE ASSERTION BALANCED CHECK (NOT EXISTS (SELECT * FROM LEDGER WHERE AMOUNT > 1000));
INSERT INTO LEDGER VALUES (3, 5000);
CREATE ASSERTION LATER CHECK (NOT EXISTS (SELECT * FROM LEDGER WHERE ENTRY < 0)) INITIALLY DEFERRED;
INSERT INTO LEDGER VALUES (-1, 1);
COMMIT;
```

```
OK
turborel: SQLCODE -201 (SQLSTATE 23000): assertion ANN.BALANCED is false [ISO/IEC 9075:1992 §11.34 GR2]
OK
OK
turborel: SQLCODE -913 (SQLSTATE 40002): the transaction is rolled back: assertion ANN.LATER is false [ISO/IEC 9075:1992 §11.34 GR2] [ISO/IEC 9075:1992 §14.3 GR5a]
```

## STANDARD

ISO/IEC 9075:1992 §11.34. Its XML options are ISO/IEC 9075-14:2006
draft §12.4, Features X083 and X133. How an assertion is checked after
a statement is Turborel's own, and a statement fails exactly when the
standard says it does. SQL-86 has no assertions.

## SEE ALSO

[DROP ASSERTION](drop-assertion.md), [SET CONSTRAINTS](set-constraints.md),
[COMMIT](commit.md), [Constraints](../../user/07-constraints.md)
