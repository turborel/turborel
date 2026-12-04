# CREATE PROCEDURE

[Statements](README.md)

## NAME

CREATE PROCEDURE: define an SQL-invoked procedure

## SYNOPSIS

```
<SQL-invoked procedure> ::=
    CREATE PROCEDURE <schema qualified routine name>
    ( [ <SQL parameter declaration> [ , <SQL parameter declaration> ]... ] )
    [ <routine characteristic> ]...
    <SQL procedure statement>

<SQL parameter declaration> ::=
    [ IN | OUT | INOUT ] <parameter name> <data type> [ DEFAULT <parameter default> ]

<parameter default> ::= <value expression> | NULL

<routine characteristic> ::=
      LANGUAGE SQL
    | SPECIFIC <specific name>
    | [ NOT ] DETERMINISTIC
    | CONTAINS SQL | READS SQL DATA | MODIFIES SQL DATA
    | DYNAMIC RESULT SETS 0
    | NEW SAVEPOINT LEVEL | OLD SAVEPOINT LEVEL
```

PROCEDURE is a key word. INOUT, SPECIFIC, DETERMINISTIC, CONTAINS, READS
and MODIFIES are non-reserved words
([Appendix B](../../appendix/b-key-words.md)).

## DESCRIPTION

CREATE PROCEDURE defines a procedure of an SQL routine body, run by
[CALL](call.md). Its body is a single statement. That is an INSERT,
UPDATE, DELETE, MERGE, SELECT INTO, GET DIAGNOSTICS or a CALL of another
procedure. It may be a program too, a compound statement
([BEGIN](begin.md)) or another control statement, whose variables,
cursors, handlers and loops hold any number of those statements. Each
statement of a program that fails is undone alone, so a handler finds
the changes before it kept.

A parameter's mode says how it passes its value. IN, the default,
takes its argument's value. OUT starts null, and its value at the end
is assigned to its argument, a target. INOUT does both. In the body, a
parameter is named by its name, or by the procedure's name and its
name, and SELECT INTO, GET DIAGNOSTICS and a nested CALL may assign one
of OUT or INOUT.

An IN or INOUT parameter may have a default value, `DEFAULT 5`, a value
expression or NULL. A CALL that writes DEFAULT for it, leaves it out
past the arguments it writes, or names no argument for it gives it that
value. The default is bound as the procedure is defined, as its body is,
and evaluated as the CALL's arguments are. It sees none of the
procedure's parameters. A table, column or routine it names is dropped
only with CASCADE, which drops the procedure. INFORMATION_SCHEMA.PARAMETERS
shows its text as PARAMETER_DEFAULT.

A target of SELECT INTO, or the argument of a nested CALL's OUT or
INOUT parameter, may be one element of a parameter's array, `P[i]`. Its
position is an integer literal or a parameter of an exact numeric type
of scale 0. The element is assigned as UPDATE's `SET A[i] = v` assigns
it. Past the array's cardinality the array grows, nulls filling the
elements between. A position below 1 or past the maximum cardinality
is SQLSTATE 2202E, and an element of a null array SQLSTATE 2200E.

The body runs as the owner of the procedure's schema, of that schema.
CURRENT_USER in it is that owner, and it uses the owner's privileges,
whoever calls it. It is bound as it is defined, and sees the tables and
routines there were when it was made. It has a diagnostics area of its
own, so GET DIAGNOSTICS in it reads what its own statement did.

The SQL-data access, always written, says what the body may do.
CONTAINS SQL reads and changes no table, READS SQL DATA reads them, and
MODIFIES SQL DATA changes them too. A BEFORE trigger may call only a
procedure that does not change SQL-data.

The owner holds EXECUTE on the procedure from the system, grantable if
each privilege the body needs is held grantable. A procedure has a
specific name, given by SPECIFIC, else its name, an underscore and a
number. The number is drawn as the statement runs, apart from its
transaction, so no other transaction is given it and the name never
changes once given. A CALL prepared in the transaction names the
procedure by it before the transaction commits and after. A number a
statement or transaction that failed or rolled back took is skipped.

A procedure of NEW SAVEPOINT LEVEL runs at a savepoint level of its own.
Its body names none of its caller's savepoints, and its own are
destroyed as it returns, while what it changed stays. One of OLD SAVEPOINT
LEVEL, the default, runs at its caller's level, so its body may go back
to a savepoint its caller established, and one it establishes outlives
the CALL (see [SAVEPOINT](savepoint.md)).

CREATE PROCEDURE runs within the session's transaction, so ROLLBACK undoes
it.

## RULES

1. The procedure's schema exists and its user owns it. A procedure
   named without a schema is of the session's default schema. In CREATE
   SCHEMA, it is of the schema made.
2. No other procedure of the name in the schema has as many
   parameters. Procedures of one name, overloads, are told apart by
   their number of parameters alone, and CALL invokes the one of as many
   parameters that takes its arguments, the one of fewest if several do,
   whatever their defaults.
3. The specific name, if written, is of the procedure's schema, and no
   routine of the schema has it.
4. Each characteristic is written at most once, and the SQL-data access
   is written. The parameters are named, no two the same, and no
   parameter is of a domain or a row type. A procedure has no RETURNS
   and no null-call clause. NEW SAVEPOINT LEVEL needs MODIFIES SQL DATA.
5. The body is no schema, connection, session or dynamic statement, no
   COMMIT and no ROLLBACK but ROLLBACK TO SAVEPOINT, has no host or
   dynamic parameter, and is no RETURN, nor holds one. A body of
   CONTAINS SQL reads no table, and one of READS SQL DATA changes none,
   counting every statement a program holds.
6. A parameter's default is of IN or INOUT, of a type its parameter
   takes as a stored value, and holds no host or dynamic parameter.
7. LANGUAGE is SQL. Any other language, SQL SECURITY and DYNAMIC RESULT
   SETS above 0 are not supported.
8. The transaction is not READ ONLY.

## PRIVILEGES

The schema is its user's. The owner holds the privileges the body needs,
and EXECUTE on each routine it invokes.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 3F000 | -103 | The schema does not exist |
| 42000 | -102 | The definition is not well formed |
| 42000 | -103 | A rule above is broken |
| 42000 | -104 | Its user does not own the schema, or the owner lacks a privilege the body needs |
| 0A000 | -900 | A feature not supported is used, or the body nests views and routine bodies more than 16 deep with its own ([Limits](../../appendix/d-limits.md#nesting)) |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

A procedure that records an order and one that reads a count back:

```sql
CREATE TABLE ORDERS (ID INTEGER, QUANTITY INTEGER);
CREATE PROCEDURE PLACE (IN ID INTEGER, IN QUANTITY INTEGER) MODIFIES SQL DATA
  INSERT INTO ORDERS VALUES (ID, QUANTITY);
CREATE PROCEDURE PLACED (OUT N INTEGER) READS SQL DATA
  SELECT COUNT(*) INTO N FROM ORDERS;
CALL PLACE(1, 5);
CALL PLACE(2, 7);
SELECT * FROM ORDERS ORDER BY ID;
```

```
OK
OK
OK
OK
OK
           ID |     QUANTITY
--------------+--------------
            1 |            5
            2 |            7
(2 rows)
```

A program for a body, which caps each order's quantity and moves what
is over the cap into a backlog:

```sql
CREATE TABLE BACKLOG (ID INTEGER, SHORT INTEGER);
CREATE PROCEDURE CAP_ORDERS (IN MOST INTEGER) MODIFIES SQL DATA
BEGIN
  FOR O AS SELECT ID, QUANTITY FROM ORDERS DO
    IF O.QUANTITY > MOST THEN
      INSERT INTO BACKLOG VALUES (O.ID, O.QUANTITY - MOST);
      UPDATE ORDERS SET QUANTITY = MOST WHERE ID = O.ID;
    END IF;
  END FOR;
END;
CALL CAP_ORDERS(6);
SELECT * FROM ORDERS ORDER BY ID;
SELECT * FROM BACKLOG;
```

```
OK
OK
OK
           ID |     QUANTITY
--------------+--------------
            1 |            5
            2 |            6
(2 rows)
           ID |        SHORT
--------------+--------------
            2 |            1
(1 row)
```

Rules refused:

```sql
CREATE PROCEDURE SNEAKY (IN ID INTEGER) READS SQL DATA
  DELETE FROM ORDERS WHERE ORDERS.ID = ID;
CREATE PROCEDURE PLACE (IN ITEM INTEGER, IN AMOUNT DECIMAL(5,2)) MODIFIES SQL DATA
  DELETE FROM ORDERS;
CREATE PROCEDURE ENDED () MODIFIES SQL DATA COMMIT;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): the body of ANN.SNEAKY possibly modifies SQL-data, and it is READS SQL DATA (IA075) [ISO/IEC 9075-2:2023 §11.60 SR23c]
turborel: SQLCODE -103 (SQLSTATE 42000): schema ANN has procedure PLACE of 2 parameters already, of specific name ANN.PLACE_14 [ISO/IEC 9075-2:2023 §11.60 SR20a] (at character 17)
turborel: SQLCODE -103 (SQLSTATE 42000): an SQL routine body is an INSERT, UPDATE, DELETE, MERGE, SELECT INTO, CALL, GET DIAGNOSTICS, SQL control statement, SIGNAL, RESIGNAL, savepoint's statement, a statement of a PTF data area or a function's RETURN (IA078) [ISO/IEC 9075-2:2023 §11.60 SR23f, SR23g; ISO/IEC 9075-4:2006 draft §11.60 SR23]
```

A procedure of defaults, and defaults refused:

```sql
CREATE PROCEDURE ORDER_ONE (IN ID INTEGER, IN QUANTITY INTEGER DEFAULT 1) MODIFIES SQL DATA
  INSERT INTO ORDERS VALUES (ID, QUANTITY);
CALL ORDER_ONE(3);
SELECT * FROM ORDERS WHERE ID = 3;
CREATE PROCEDURE WRONG (IN ID INTEGER DEFAULT 'one') CONTAINS SQL DELETE FROM ORDERS;
CREATE PROCEDURE NONE_OUT (OUT N INTEGER DEFAULT 0) READS SQL DATA
  SELECT COUNT(*) INTO N FROM ORDERS;
```

```
OK
OK
           ID |     QUANTITY
--------------+--------------
            3 |            1
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): the <parameter default> of parameter ID (INTEGER) is a CHARACTER(3), which cannot be stored in it [ISO/IEC 9075-2:2023 §11.60 SR16e i, §9.2 SR3]
turborel: SQLCODE -103 (SQLSTATE 42000): an output SQL parameter has no <parameter default> [ISO/IEC 9075-2:2023 §11.60 SR16e ii] (at character 41)
```

## STANDARD

ISO/IEC 9075-2:2023 §11.60, §9.18, §4.35, Feature T321 (subfeatures 02
and 04), T341, B128. An element target `P[i]` is the `<target array
element specification>` of §6.4, Feature S097. A body of a control
statement is ISO/IEC 9075-4:2006 draft §11.2, Feature P002. NEW
SAVEPOINT LEVEL is Feature T272 [§11.60 SR9j, SR9k, SR9l, GR3k], a
procedure of it establishing a savepoint level as it is invoked and
destroying it as it returns [§9.18 GR7, GR15]. A parameter's default is
Feature T522 of an IN parameter and T523 of an INOUT one [§11.60 CR32,
CR33, SR16e]. SQL-86 and SQL-92 have no
SQL-invoked routines.

## SEE ALSO

[CALL](call.md), [CREATE FUNCTION](create-function.md),
[DROP ROUTINE](drop-routine.md), [GRANT](grant.md),
[CREATE TRIGGER](create-trigger.md), [GET DIAGNOSTICS](get-diagnostics.md),
[BEGIN](begin.md), [DECLARE HANDLER](declare-handler.md),
[SQL-Invoked Routines and Persistent Stored Modules](../26-routines.md)
