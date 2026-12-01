# Routines

[Contents](README.md)

A routine is SQL given a name and kept in a schema, to be run again by
that name. A function gives a value, and is invoked in an expression as
a built-in function is. A procedure does something, and is run by
CALL. Their bodies are SQL, a statement or a program of statements, in
the language of SQL/PSM. What all routines have in common, how an
invocation finds its routine, how a program's blocks and handlers nest
and how its conditions are handled, is told in the reference chapter
[SQL-Invoked Routines and Persistent Stored Modules](../sql/26-routines.md).

The examples are of the tables of [Getting Started](02-getting-started.md).

## Functions

[CREATE FUNCTION](../sql/statements/create-function.md) names the
function's parameters and its result's type. Its body gives the value
by [RETURN](../sql/statements/return.md). It says what SQL-data the body
touches, CONTAINS SQL of a body that reads no table, READS SQL DATA of
one that does.

```sql
CREATE FUNCTION MONTHLY (YEARLY DECIMAL(9,2)) RETURNS DECIMAL(9,2)
  DETERMINISTIC CONTAINS SQL RETURNS NULL ON NULL INPUT
  RETURN YEARLY / 12;
CREATE FUNCTION STAFF_OF (CODE CHAR(3)) RETURNS INTEGER READS SQL DATA
  RETURN (SELECT COUNT(*) FROM EMPLOYEES WHERE DEPT = CODE);
SELECT NAME, MONTHLY(SALARY) AS MONTHLY FROM EMPLOYEES ORDER BY ID;
SELECT CODE, STAFF_OF(CODE) AS STAFF FROM DEPARTMENTS ORDER BY CODE;
```

```
OK
OK
 NAME                           |     MONTHLY
--------------------------------+-------------
 Ada                            |      600.00
 Grace                          |      675.00
 Edsger                         |      450.00
(3 rows)
 CODE |        STAFF
------+--------------
 ENG  |            2
 OPS  |            1
(2 rows)
```

Each argument is stored in its parameter, as a value is stored in a
column of its type, and the RETURN value in the result's type.
RETURNS NULL ON NULL INPUT gives null of a null argument without
running the body. DETERMINISTIC promises the same value of the same
arguments, which a CHECK constraint or a generated column needs of a
function it invokes.

## Procedures

[CREATE PROCEDURE](../sql/statements/create-procedure.md) names a
procedure's parameters, each IN, OUT or INOUT.
[CALL](../sql/statements/call.md) runs it. A procedure may change
tables, and says so by MODIFIES SQL DATA.

```sql
CREATE PROCEDURE RAISE_DEPT (IN CODE CHAR(3), IN PERCENT INTEGER) MODIFIES SQL DATA
  UPDATE EMPLOYEES SET SALARY = SALARY * (100 + PERCENT) / 100 WHERE DEPT = CODE;
CREATE PROCEDURE PAYROLL (IN CODE CHAR(3), OUT TOTAL DECIMAL(11,2)) READS SQL DATA
  SELECT SUM(SALARY) INTO TOTAL FROM EMPLOYEES WHERE DEPT = CODE;
CALL RAISE_DEPT('OPS', 10);
CALL PAYROLL('OPS', ?);
```

```
OK
OK
OK
         TOTAL
---------------
       5940.00
(1 row)
```

The client shows an OUT parameter's value as a row, its `?` the
parameter's place. A program gives a variable or a parameter there. A
procedure runs within the session's transaction, so its changes are
undone by ROLLBACK as any statement's are.

## Programs

A body may be a compound statement, [BEGIN](../sql/statements/begin.md)
... END, of variables, conditions and loops. A statement in it ends with
a semicolon, and the client runs the whole definition once the END and
its semicolon are typed.

```sql
CREATE FUNCTION BAND (PAY DECIMAL(9,2)) RETURNS VARCHAR(6) CONTAINS SQL
BEGIN
  IF PAY IS NULL THEN RETURN NULL;
  ELSEIF PAY < 6000 THEN RETURN 'low';
  ELSEIF PAY < 8000 THEN RETURN 'middle';
  END IF;
  RETURN 'high';
END;
CREATE PROCEDURE COUNT_HIGH (OUT N INTEGER) READS SQL DATA
BEGIN
  SET N = 0;
  FOR E AS SELECT SALARY FROM EMPLOYEES DO
    IF BAND(E.SALARY) = 'high' THEN SET N = N + 1; END IF;
  END FOR;
END;
SELECT NAME, BAND(SALARY) AS BAND FROM EMPLOYEES ORDER BY ID;
CALL COUNT_HIGH(?);
```

```
OK
OK
 NAME                           | BAND
--------------------------------+--------
 Ada                            | middle
 Grace                          | high
 Edsger                         | low
(3 rows)
            N
--------------
            1
(1 row)
```

A program has [IF](../sql/statements/if.md),
[CASE](../sql/statements/case-statement.md),
[LOOP](../sql/statements/loop.md), [WHILE](../sql/statements/while.md),
[REPEAT](../sql/statements/repeat.md) and
[FOR](../sql/statements/for.md), variables by
[SET](../sql/statements/set-variable.md), and cursors.

## Conditions and handlers

[SIGNAL](../sql/statements/signal.md) raises an exception of an
SQLSTATE a program chooses. A handler,
[DECLARE HANDLER](../sql/statements/declare-handler.md), catches one
raised in its compound statement, and does what it says instead of
failing. The handler chosen is the innermost one for the condition
([Conditions and handlers](../sql/26-routines.md#conditions-and-handlers)).

```sql
CREATE PROCEDURE CHECKED_RAISE (IN CODE CHAR(3), IN PERCENT INTEGER) MODIFIES SQL DATA
BEGIN
  IF PERCENT > 20 THEN
    SIGNAL SQLSTATE '75001' SET MESSAGE_TEXT = 'a raise is at most 20 percent';
  END IF;
  CALL RAISE_DEPT(CODE, PERCENT);
END;
CALL CHECKED_RAISE('ENG', 50);
```

```
OK
turborel: SQLCODE -401 (SQLSTATE 75001): a raise is at most 20 percent (at character 120)
```

An exception a routine raises and does not handle fails the statement
that invoked it, and the statement's changes are undone.

## Who may run a routine

A routine belongs to the schema it is made in. Its owner holds EXECUTE
on it, and grants it to others by
[GRANT](../sql/statements/grant.md). The body runs with the privileges
of the owner of its schema, whoever invokes it. So a user granted
EXECUTE on PAYROLL learns a department's payroll, but is granted no
SELECT on EMPLOYEES by it.

```sql
GRANT EXECUTE ON PROCEDURE PAYROLL TO BOB;
SELECT ROUTINE_NAME, ROUTINE_TYPE, SQL_DATA_ACCESS FROM INFORMATION_SCHEMA.ROUTINES
    ORDER BY ROUTINE_NAME;
```

```
OK
 ROUTINE_NAME                                                 | ROUTINE_TYPE                                                 | SQL_DATA_ACCESS
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 BAND                                                         | FUNCTION                                                     | CONTAINS SQL
 CHECKED_RAISE                                                | PROCEDURE                                                    | MODIFIES SQL DATA
 COUNT_HIGH                                                   | PROCEDURE                                                    | READS SQL DATA
 MONTHLY                                                      | FUNCTION                                                     | CONTAINS SQL
 PAYROLL                                                      | PROCEDURE                                                    | READS SQL DATA
 RAISE_DEPT                                                   | PROCEDURE                                                    | MODIFIES SQL DATA
 STAFF_OF                                                     | FUNCTION                                                     | READS SQL DATA
(7 rows)
```

INFORMATION_SCHEMA.ROUTINES lists the routines, and PARAMETERS their
parameters ([The Information Schema](../sql/07-information-schema.md)).

## Overloads and dropping

A schema may hold several functions of one name, each of other types or
another number of parameters. An invocation runs the one its
arguments' types choose, as [Specific names and
overloads](../sql/26-routines.md#specific-names-and-overloads) tells. [DROP ROUTINE](../sql/statements/drop-routine.md)
drops a routine, named by its name and, of an overload, its
parameters' types. With RESTRICT it is refused while anything, as a
view or another routine, invokes it.

```sql
DROP FUNCTION BAND RESTRICT;
DROP PROCEDURE COUNT_HIGH RESTRICT;
DROP FUNCTION BAND RESTRICT;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): routine ANN.COUNT_HIGH_6 invokes routine ANN.BAND: drop it with CASCADE [ISO/IEC 9075-2:2023 §11.62 SR4c] (at character 14)
OK
OK
```

The first DROP is refused, as COUNT_HIGH invokes BAND. Once COUNT_HIGH
is dropped, BAND is.

A routine's steps can be followed one by one, and its variables read,
by the debugger of [Debugging Routines](11-debugging.md).

## Errors

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | A definition breaks a rule, as a body of CONTAINS SQL that reads a table, or an invocation no routine takes |
| 42000 | -104 | The user lacks EXECUTE on the routine, or the owner a privilege its body needs |
| 2F005 | -301 | A function's body ends without a RETURN |
| 22001, 22003 | -301 | An argument or a result does not fit its type |

A routine also fails with whatever its body raises, as a SIGNAL's
SQLSTATE.

## Standard

Functions and procedures of SQL bodies are of ISO/IEC 9075-2:2023
§11.60, Feature T321, and CALL of §16.1. A body of a compound or control
statement is of SQL/PSM, ISO/IEC 9075-4:2006 draft §11.2 and §14.1,
Feature P002. SQL-86 and SQL-92 have no routines.

## See also

- [CREATE FUNCTION](../sql/statements/create-function.md),
  [CREATE PROCEDURE](../sql/statements/create-procedure.md),
  [CALL](../sql/statements/call.md),
  [DROP ROUTINE](../sql/statements/drop-routine.md) and
  [CREATE MODULE](../sql/statements/create-module.md)
- [BEGIN](../sql/statements/begin.md) and the other statements of
  SQL/PSM, in the [Statements](../sql/statements/README.md)
- [SQL-Invoked Routines and Persistent Stored Modules](../sql/26-routines.md),
  the reference to what routines have in common
- [Debugging Routines](11-debugging.md)
- [Roles](15-roles.md), for granting EXECUTE to many users at once

Previous, [EXPLAIN](13-explain.md). Next, [Roles](15-roles.md).
