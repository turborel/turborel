# EXECUTE

[Statements](README.md)

## NAME

EXECUTE: run a statement prepared *(in a program)*

## SYNOPSIS

```
<execute statement> ::=
    EXECUTE <SQL statement name>
    [ <result using clause> ]
    [ <parameter using clause> ]

<result using clause> ::=
      INTO <target specification> [ { , <target specification> }... ]
    | INTO SQL DESCRIPTOR <descriptor name>

<parameter using clause> ::=
      USING <target specification> [ { , <target specification> }... ]
    | USING SQL DESCRIPTOR <descriptor name>

<descriptor name> ::= [ GLOBAL | LOCAL ] <simple value specification>
```

The `<SQL statement name>` is [PREPARE](prepare.md)'s, the `<target
specification>` [FETCH](fetch.md)'s.

## DESCRIPTION

EXECUTE runs the statement prepared by the name, with values for its
dynamic parameters, the `?`s, in order. The values are the parameters
of the USING clause, each with its indicator if written, a negative one
giving the null value. Or they are the items of an SQL descriptor area,
each its DATA, or the null value if its INDICATOR is negative
([SET DESCRIPTOR](set-descriptor.md)). Each value is cast to its
parameter's type, as CAST does.

A query prepared that is a single SELECT, with no ORDER BY, UNION or FOR
clause, is run as SELECT ... INTO runs one. Its one row is put where the
INTO clause says. That is into the targets, as FETCH assigns them, or
into the items of a descriptor area, as
[GET DESCRIPTOR](get-descriptor.md) tells. No row is no data, SQLSTATE
02000, and more than one is an exception. Any other query is read by a
cursor ([ALLOCATE CURSOR](allocate-cursor.md)), not executed.

A CALL whose `?`s are arguments of OUT or INOUT parameters
([CALL](call.md)) puts their values, once it has run, where the INTO
clause says, as a single SELECT puts its row.

Any other statement runs as it would run written there. EXECUTE is a
statement of its own. The diagnostics area names EXECUTE, and the
statement prepared as its DYNAMIC_FUNCTION, `DYNAMIC UPDATE CURSOR` and
`DYNAMIC DELETE CURSOR` of a positioned UPDATE and DELETE. It begins a
transaction if the statement prepared does.

EXECUTE runs only in a program, through the [embedded library](../../client/06-embedding.md), as
[PREPARE](prepare.md) does.

## RULES

1. A statement of the name is prepared.
2. A query executed is a single SELECT, and has an INTO clause, as has
   a CALL whose `?`s take outputs.
3. A statement of dynamic parameters has a USING clause, and one of
   none has no USING clause.
4. The USING clause gives one value for each parameter, of a type cast
   to the parameter's, a string no longer than the parameter's type but
   by spaces. A descriptor area's COUNT is from 0 to its
   occurrences, and its items each describe a valid type, DATA a value
   of it if INDICATOR is not negative.
5. The INTO clause has a target for each column, or a descriptor area
   whose COUNT is the number of columns, each item of a type the column's
   values are cast to.
6. The INTO clause comes first, the USING clause after.

## PRIVILEGES

Those the statement prepared needs.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 26000 | -921 | No statement of the name is prepared (rule 1) |
| 07003 | -921 | A query that is not a single SELECT (rule 2) |
| 07007 | -921 | A single SELECT, or a CALL whose `?`s take outputs, and no INTO clause (rule 2) |
| 07004 | -921 | Dynamic parameters and no USING clause (rule 3) |
| 07001 | -921 | The USING clause does not give one valid value for each parameter (rules 3, 4) |
| 07002 | -921 | The INTO clause does not match the columns (rule 5) |
| 07008 | -921 | A descriptor area's COUNT is less than 0 or more than its occurrences (rules 4, 5) |
| 07006 | -921 | A value's type is not cast to its parameter's or item's (rules 4, 5) |
| 22001 | -301 | A string is longer than its parameter's type by more than spaces (rule 4) |
| 33000 | -921 | No descriptor area of the name is allocated |
| 42000 | -103 | INTO in the USING clause, or USING in the INTO clause (rule 6) |
| 21000 | -811 | A single SELECT gives more than one row |
| 02000 | 100 | Not an error: no data, the single SELECT gave no row |

## EXAMPLES

In a program, of the statements [PREPARE](prepare.md) prepares,
RAISE_ONE and the GLOBAL statement NAME_OF, and the parameters it
declares:

```rust
s.execute("EXECUTE RAISE_ONE USING RAISE, MY_ID", &mut p)?;    // Ada's SALARY 7300.00
p.set("MY_ID", Value::Exact(Decimal::new(3, 0)));
s.execute("EXECUTE GLOBAL STMT INTO MY_NAME INDICATOR NAME_IND USING MY_ID", &mut p)?;  // NAME_IND = -1
p.set("MY_ID", Value::Exact(Decimal::new(9, 0)));
s.execute("EXECUTE GLOBAL STMT INTO MY_NAME INDICATOR NAME_IND USING MY_ID", &mut p)?;  // no data
```

Refused, MANY prepared of `SELECT NAME FROM STAFF WHERE ID >= ?`,
ORDERED of `SELECT NAME FROM STAFF ORDER BY NAME`, and MY_ID 1:

```
EXECUTE GONE
turborel: SQLCODE -921 (SQLSTATE 26000): no statement GONE is prepared [ISO/IEC 9075:1992 §17.10 GR1]
EXECUTE RAISE_ONE
turborel: SQLCODE -921 (SQLSTATE 07004): the statement has dynamic parameters, and no <using clause> [ISO/IEC 9075:1992 §17.10 GR4]
EXECUTE RAISE_ONE USING RAISE
turborel: SQLCODE -921 (SQLSTATE 07001): 1 values for 2 <dynamic parameter specification>s [ISO/IEC 9075:1992 §17.9 GR5a]
EXECUTE GLOBAL STMT USING MY_ID
turborel: SQLCODE -921 (SQLSTATE 07007): a <dynamic single row select statement> needs a <result using clause> [ISO/IEC 9075:1992 §17.10 GR5]
EXECUTE MANY INTO MY_NAME INDICATOR NAME_IND USING MY_ID
turborel: SQLCODE -811 (SQLSTATE 21000): the result has more than one row [ISO/IEC 9075:1992 §13.5 GR2a]
EXECUTE ORDERED INTO MY_NAME INDICATOR NAME_IND
turborel: SQLCODE -921 (SQLSTATE 07003): a <cursor specification> of more than a <query specification> is opened, not executed [ISO/IEC 9075:1992 §17.10 GR2]
```

Of a descriptor area, see [DESCRIBE](describe.md).

## STANDARD

ISO/IEC 9075:1992 §17.10, of the `<using clause>` of §17.9. SQL-92 makes
it no `<directly executable statement>` [ISO/IEC 9075:1992 §20.1].
SQL-86 has no dynamic SQL.

## SEE ALSO

[PREPARE](prepare.md), [EXECUTE IMMEDIATE](execute-immediate.md),
[DESCRIBE](describe.md), [GET DESCRIPTOR](get-descriptor.md),
[SET DESCRIPTOR](set-descriptor.md), [SELECT](select.md),
[The Embedded Library](../../client/06-embedding.md)
