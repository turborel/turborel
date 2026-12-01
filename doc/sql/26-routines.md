# SQL-Invoked Routines and Persistent Stored Modules

[Contents](README.md)

An SQL-invoked routine is SQL kept in a schema under a name, to be
invoked by that name. A function gives a value where an expression may
stand, and a procedure is run by CALL. Their bodies are SQL, one
statement or a program of statements in the language of SQL/PSM, the
persistent stored modules. This chapter is about what the statements of
routines have in common. How a routine is described and found, how its
arguments pass, what its body may do and with whose privileges, how a
program's blocks, variables and handlers nest, and how its conditions
are raised and handled. Each statement has its own page, which the
chapter links, and [Routines](../user/14-routines.md) in the User's
Guide shows them in use.

The examples run in order, as ANN, of these tables. Where an example
names BOB, a user of the same database, its first line says whose
session runs it, as `-- ANN` or `-- BOB`.

```sql
CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(20), DEPT CHAR(3), PAY DECIMAL(9,2));
INSERT INTO STAFF VALUES (1, 'Ada', 'ENG', 7200), (2, 'Grace', 'ENG', 8100), (3, 'Edsger', 'OPS', 5400);
CREATE TABLE EVENTS (STEP INTEGER, NOTE VARCHAR(60));
COMMIT;
```

```
OK
OK
OK
OK
```

## Kinds of routine

A routine is a procedure or a function. A function is a regular
function, invoked by its name and its arguments, a method of a
user-defined type, invoked of a value or of the type, or a polymorphic
table function, invoked in FROM and giving a table. Each is defined by
its own statement.

| Routine | Defined by | Invoked by |
|---|---|---|
| Procedure | [CREATE PROCEDURE](statements/create-procedure.md) | [CALL](statements/call.md) |
| Regular function | [CREATE FUNCTION](statements/create-function.md) | its name in a value expression |
| Method | a type's specification in [CREATE TYPE](statements/create-type.md), its body by [CREATE METHOD](statements/create-method.md) | `v.m()`, `t::m()` or `NEW t()` |
| Polymorphic table function | [CREATE FUNCTION](statements/create-function.md#polymorphic-table-functions) | `TABLE (f (...))` in FROM |
| Routine of a module | [CREATE MODULE](statements/create-module.md) | as the schema's routines are |

The body of each is an SQL routine body, a statement of SQL. A routine
whose body is a program of another language, an external routine, is
not supported, so LANGUAGE names SQL alone. A plug-in's functions,
table functions and procedures serve that end instead, each run in a
process of its own *(extension)* ([Plug-ins](../client/07-plugins.md)).

```sql
CREATE FUNCTION MONTHLY (YEARLY DECIMAL(9,2)) RETURNS DECIMAL(9,2)
  DETERMINISTIC CONTAINS SQL RETURN YEARLY / 12;
CREATE PROCEDURE MOVE_TO (IN WHO INTEGER, IN TO_DEPT CHAR(3)) MODIFIES SQL DATA
  UPDATE STAFF SET DEPT = TO_DEPT WHERE ID = WHO;
CREATE TYPE BAG AS (AMOUNT DECIMAL(9,2)) NOT FINAL
  METHOD DOUBLED () RETURNS DECIMAL(9,2) CONTAINS SQL;
CREATE METHOD DOUBLED () RETURNS DECIMAL(9,2) FOR BAG RETURN SELF.AMOUNT * 2;
CREATE TABLE BAGS (K INTEGER, B BAG);
INSERT INTO BAGS VALUES (1, NEW BAG().AMOUNT(2.50));
CALL MOVE_TO(3, 'ENG');
SELECT NAME, DEPT, MONTHLY(PAY) AS MONTHLY FROM STAFF ORDER BY ID;
SELECT K, B.DOUBLED() AS TWICE FROM BAGS;
CALL MOVE_TO(3, 'OPS');
CREATE FUNCTION NATIVE (N INTEGER) RETURNS INTEGER LANGUAGE C CONTAINS SQL RETURN N;
```

```
OK
OK
OK
OK
OK
OK
OK
 NAME                 | DEPT |     MONTHLY
----------------------+------+-------------
 Ada                  | ENG  |      600.00
 Grace                | ENG  |      675.00
 Edsger               | ENG  |      450.00
(3 rows)
            K |       TWICE
--------------+-------------
            1 |        5.00
(1 row)
OK
turborel: SQLCODE -900 (SQLSTATE 0A000): LANGUAGE C makes an external routine, which turborel does not support [ISO/IEC 9075-2:2023 §11.60 SR9i] (at character 51)
```

## The routine descriptor

Each routine is kept as a descriptor in its schema. It holds the
routine's name and its specific name, its schema and, of a module's
routine, its module, whether it is a procedure or a function, each
parameter's name, type, mode, position and default, a function's result
type, whether it is deterministic, its SQL-data access, whether a
function is null-call, a procedure's savepoint level, the text of its
body and the time it was made. The owner of the routine's schema is its
authorization, the user whose privileges it runs with.

[INFORMATION_SCHEMA.ROUTINES](07-information-schema.md) shows the
descriptors, and PARAMETERS their parameters. ROUTINE_DEFINITION, the
body, is shown to the owner of the routine's schema alone. A structured
type brings routines of its own, an observer and a mutator of each
attribute and a constructor function, beside the methods its definition
declares. SECURITY_TYPE is DEFINER of each, as the next sections tell.

```sql
SELECT CAST(SPECIFIC_NAME AS VARCHAR(20)) AS SPECIFIC, CAST(ROUTINE_TYPE AS VARCHAR(18)) AS TYPE,
       CAST(IS_DETERMINISTIC AS VARCHAR(3)) AS DET, CAST(SQL_DATA_ACCESS AS VARCHAR(17)) AS ACCESS,
       CAST(SECURITY_TYPE AS VARCHAR(7)) AS SECURITY
  FROM INFORMATION_SCHEMA.ROUTINES WHERE ROUTINE_SCHEMA = 'ANN' ORDER BY ROUTINE_NAME;
SELECT CAST(SPECIFIC_NAME AS VARCHAR(20)) AS SPECIFIC, ORDINAL_POSITION AS N,
       CAST(PARAMETER_MODE AS VARCHAR(5)) AS MODE, CAST(PARAMETER_NAME AS VARCHAR(8)) AS NAME,
       CAST(DATA_TYPE AS VARCHAR(12)) AS TYPE
  FROM INFORMATION_SCHEMA.PARAMETERS WHERE SPECIFIC_SCHEMA = 'ANN' ORDER BY SPECIFIC_NAME, ORDINAL_POSITION;
```

```
 SPECIFIC           | TYPE      | DET | ACCESS            | SECURITY
--------------------+-----------+-----+-------------------+----------
 BAG_AMOUNT_OBSERVE | INSTANCE  | YES | CONTAINS SQL      | DEFINER
 BAG_AMOUNT_MUTATOR | INSTANCE  | YES | CONTAINS SQL      | DEFINER
 BAG_CONSTRUCTOR    | FUNCTION  | NO  | CONTAINS SQL      | DEFINER
 BAG_DOUBLED_3      | INSTANCE  | NO  | CONTAINS SQL      | DEFINER
 MONTHLY_1          | FUNCTION  | YES | CONTAINS SQL      | DEFINER
 MOVE_TO_2          | PROCEDURE | NO  | MODIFIES SQL DATA | DEFINER
(6 rows, with a warning: SQLSTATE 01004)
 SPECIFIC           |            N | MODE  | NAME     | TYPE
--------------------+--------------+-------+----------+------------
 BAG_AMOUNT_MUTATOR |            1 | IN    | SELF     | USER-DEFIN
 BAG_AMOUNT_MUTATOR |            2 | IN    | ATTR     | DECIMAL
 BAG_AMOUNT_OBSERVE |            1 | IN    | SELF     | USER-DEFIN
 BAG_DOUBLED_3      |            1 | IN    | SELF     | USER-DEFIN
 MONTHLY_1          |            1 | IN    | YEARLY   | DECIMAL
 MOVE_TO_2          |            1 | IN    | WHO      | INTEGER
 MOVE_TO_2          |            2 | IN    | TO_DEPT  | CHARACTER
(7 rows, with a warning: SQLSTATE 01004)
```

## Specific names and overloads

A schema may hold several routines of one name. Each has a specific
name of its own as well, which SPECIFIC gives and which no other
routine of the schema has. Without SPECIFIC it is the routine's name,
an underscore and a number. A routine is named by its specific name
where its name alone would name several, in [DROP
ROUTINE](statements/drop-routine.md), [GRANT](statements/grant.md) and
[REVOKE](statements/revoke.md).

Functions of one name, overloads, are told apart by the types of their
parameters or by how many they are. Procedures of one name are told
apart by their number of parameters alone. A definition that could not
be told apart from one already there is refused.

An invocation of a function is resolved in steps.

1. The candidates are the functions of the name in the schema the name
   is qualified by, else in the path. That is the session's default
   schema in a statement run directly, the routine's schema in a body,
   and the PATH of a module in its routines.
2. Of those, the candidates kept are those the invoker holds EXECUTE on,
   of as many parameters as there are arguments, each argument of a
   type its parameter's type may take.
3. Argument by argument from the left, those whose parameter's type
   comes first for the argument's type are kept. For an exact number
   every exact type comes first alike, then the approximate types, then
   DECFLOAT. For a fixed-length string CHARACTER comes before CHARACTER
   VARYING. A `?` argument decides nothing, and takes the type of the
   parameter chosen.
4. One function must be left. None, or two alike, is refused.

A function of the schema that takes the arguments is invoked before a
function of the name a program registers ([The Embedded
Library](../client/06-embedding.md)). A CALL invokes the procedure of
the name, of the first schema of the path that has one, of as many
parameters as there are arguments, or of more whose defaults fill the
rest, the one of fewest parameters if several take them.

So `KIND_OF(2.5)` below, of an exact argument, invokes the function of
INTEGER, though a function of DOUBLE PRECISION is there, and `KIND_OF('a')`
invokes none once the function of VARCHAR is dropped.

The subject routine of an invocation in a view, a constraint, a
trigger, a generated column or another routine's body is chosen as that
definition is made, and kept. An overload created later never changes
what it invokes.

```sql
CREATE FUNCTION KIND_OF (N INTEGER) RETURNS VARCHAR(12) CONTAINS SQL RETURN 'exact';
CREATE FUNCTION KIND_OF (N DOUBLE PRECISION) RETURNS VARCHAR(12) CONTAINS SQL RETURN 'approximate';
CREATE FUNCTION KIND_OF (S VARCHAR(10)) RETURNS VARCHAR(12) SPECIFIC KIND_OF_TEXT CONTAINS SQL RETURN 'text';
VALUES (KIND_OF(1), KIND_OF(2.5), KIND_OF(2.5E0), KIND_OF('a'));
CREATE FUNCTION KIND_OF (N BIGINT) RETURNS VARCHAR(12) CONTAINS SQL RETURN 'big';
CREATE FUNCTION SCALED (N DOUBLE PRECISION) RETURNS VARCHAR(12) CONTAINS SQL RETURN 'approximate';
CREATE VIEW SCALES (S) AS SELECT SCALED(1) FROM (VALUES (0)) AS ONE (X);
CREATE FUNCTION SCALED (N INTEGER) RETURNS VARCHAR(12) CONTAINS SQL RETURN 'exact';
SELECT S, SCALED(1) AS NOW FROM SCALES;
DROP FUNCTION KIND_OF RESTRICT;
DROP SPECIFIC FUNCTION KIND_OF_TEXT RESTRICT;
VALUES (KIND_OF('a'));
```

```
OK
OK
OK
              |              |              |
--------------+--------------+--------------+--------------
 exact        | exact        | approximate  | text
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): function ANN.KIND_OF (BIGINT) is not told apart from function ANN.KIND_OF_5 (INTEGER), as an invocation of arguments of its types would invoke either [ISO/IEC 9075-2:2023 §11.60 SR20b] (at character 16)
OK
OK
OK
 S            | NOW
--------------+--------------
 approximate  | exact
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): ANN.KIND_OF designates not exactly one routine [ISO/IEC 9075-2:2023 §10.6 SR3c] (at character 14)
OK
turborel: SQLCODE -103 (SQLSTATE 42000): no function KIND_OF of 1 parameters takes arguments of (CHARACTER(1)) [ISO/IEC 9075-2:2023 §9.18 SR10d] (at character 8)
```

## Parameters and arguments

A parameter's mode says which way its value passes. A function's
parameters are all IN. A procedure's are IN, the default, OUT or INOUT.

| Mode | As the routine begins | As it returns |
|---|---|---|
| IN | the argument's value is stored in the parameter | nothing |
| OUT | the parameter is null | its value is assigned to the argument, a target |
| INOUT | the target's value is stored in the parameter | its value is assigned to the target |

Each value is stored as an INSERT stores a value in a column of the
parameter's type, so a string too long for it fails with SQLSTATE 22001
and a number out of its range with 22003. The argument of an OUT or
INOUT parameter is a target. That is a parameter of the procedure the
CALL is in, a variable of a compound statement, an element of either's
array, a column of a BEFORE row trigger's new row, or a `?` of a CALL
prepared, which the client shows as a row.

A procedure's IN or INOUT parameter may have a default. An argument
DEFAULT, an argument left out past those written, or a parameter no
named argument names, takes it. An argument may be named,
`PARAMETER => value`, and then every argument is. A function of RETURNS
NULL ON NULL INPUT returns null of a null argument without running its
body, and one of CALLED ON NULL INPUT, the default, runs it. Within the
body a parameter is named by its name, or by the routine's name and its
name, and a column of a table the body reads hides a parameter of its
name.

```sql
CREATE PROCEDURE RAISE_OF (IN WHO INTEGER, INOUT AMOUNT DECIMAL(9,2), OUT NOW_PAID DECIMAL(9,2))
  MODIFIES SQL DATA
BEGIN
  UPDATE STAFF SET PAY = PAY + AMOUNT WHERE ID = WHO;
  SELECT PAY INTO NOW_PAID FROM STAFF WHERE ID = WHO;
  SET AMOUNT = AMOUNT * 12;
END;
CREATE PROCEDURE RAISE_ADA (IN BY_MONTH DECIMAL(9,2) DEFAULT 100, OUT YEARLY DECIMAL(9,2),
                            OUT NOW_PAID DECIMAL(9,2)) MODIFIES SQL DATA
BEGIN
  SET YEARLY = BY_MONTH;
  CALL RAISE_OF(1, YEARLY, NOW_PAID);
END;
CALL RAISE_ADA(DEFAULT, ?, ?);
CALL RAISE_ADA(NOW_PAID => ?, YEARLY => ?, BY_MONTH => 50);
CALL RAISE_ADA(50, 0, 0);
CALL MOVE_TO(3, 'RESEARCH');
CREATE FUNCTION HALVED (N DECIMAL(9,2)) RETURNS DECIMAL(9,2) CONTAINS SQL RETURNS NULL ON NULL INPUT
  RETURN N / 2;
VALUES (HALVED(5), HALVED(CAST(NULL AS DECIMAL(9,2))));
```

```
OK
OK
      YEARLY |    NOW_PAID
-------------+-------------
     1200.00 |     7300.00
(1 row)
      YEARLY |    NOW_PAID
-------------+-------------
      600.00 |     7350.00
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): a <dynamic parameter specification> is in a prepared statement only [ISO/IEC 9075:1992 §6.2 SR2] (at character 22)
turborel: SQLCODE -301 (SQLSTATE 22001): a value of 8 characters, not spaces beyond 3, does not fit CHARACTER(3) [ISO/IEC 9075-2:2023 §9.18 GR4c i; ISO/IEC 9075:1992 §9.2 GR3b ii]
OK
             |
-------------+-------------
        2.50 |        NULL
(1 row)
```

## SQL-data access

Every routine says what its body may do with SQL-data, and the body is
checked against it as the routine is defined, every statement of a
program counted.

| Indication | The body may |
|---|---|
| CONTAINS SQL | run SQL that reads and changes no table, as a RETURN of an expression, SET or SIGNAL |
| READS SQL DATA | read tables, as a query, SELECT INTO or a cursor does |
| MODIFIES SQL DATA | change tables too, by INSERT, UPDATE, DELETE and MERGE |

NO SQL, of a routine that runs no SQL at all, is an external routine's,
and refused. A routine may invoke only routines of no more access than
its own, and a BEFORE trigger's action may call no procedure that
modifies SQL-data. A polymorphic table function is never MODIFIES SQL
DATA.

A function of MODIFIES SQL DATA runs as a statement nested in the one
that invokes it, its changes undone with that statement, so it is
invoked only where a statement gives a value, not where a query or a
condition reads one. That is in a SET clause of UPDATE or MERGE, a row
of an INSERT's or a MERGE's VALUES, an argument of CALL, or a value of a
program. The rows an UPDATE changes are found before it invokes one.

```sql
CREATE FUNCTION HEADS () RETURNS INTEGER CONTAINS SQL RETURN (SELECT COUNT(*) FROM STAFF);
CREATE FUNCTION HEADS () RETURNS INTEGER READS SQL DATA RETURN (SELECT COUNT(*) FROM STAFF);
CREATE PROCEDURE SNEAK (IN WHO INTEGER) READS SQL DATA DELETE FROM STAFF WHERE ID = WHO;
CREATE FUNCTION PURE (N INTEGER) RETURNS INTEGER NO SQL RETURN N;
CREATE FUNCTION LOGGED (WHO INTEGER, P DECIMAL(9,2)) RETURNS DECIMAL(9,2) MODIFIES SQL DATA
BEGIN
  INSERT INTO EVENTS VALUES (WHO, 'pay was ' || CAST(P AS VARCHAR(12)));
  RETURN P;
END;
UPDATE STAFF SET PAY = LOGGED(ID, PAY) + 100 WHERE DEPT = 'OPS';
SELECT STEP, NOTE FROM EVENTS;
SELECT LOGGED(ID, PAY) FROM STAFF;
DELETE FROM EVENTS;
COMMIT;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): the body of ANN.HEADS possibly reads SQL-data, and it is CONTAINS SQL (IA076) [ISO/IEC 9075-2:2023 §11.60 SR23d]
OK
turborel: SQLCODE -103 (SQLSTATE 42000): the body of ANN.SNEAK possibly modifies SQL-data, and it is READS SQL DATA (IA075) [ISO/IEC 9075-2:2023 §11.60 SR23c]
turborel: SQLCODE -103 (SQLSTATE 42000): an SQL routine is not NO SQL [ISO/IEC 9075-2:2023 §11.60 SR9m ii] (at character 49)
OK
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            3 | pay was 5400.00
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): function ANN.LOGGED possibly modifies SQL-data, so it is not invoked here [ISO/IEC 9075-2:2023 §7.17 SR25, §11.49 SR11] (at character 7)
OK
OK
```

## DETERMINISTIC

A routine of DETERMINISTIC gives the same result of the same arguments
each time. One of NOT DETERMINISTIC, the default, might not. Turborel
takes the characteristic on trust, and does not look for what would
break it. A CHECK constraint, an assertion and a generated column may
invoke only a function that is deterministic and reads no SQL-data.

```sql
CREATE FUNCTION PLAIN (N INTEGER) RETURNS INTEGER CONTAINS SQL RETURN N;
CREATE TABLE CHECKED (N INTEGER CHECK (PLAIN(N) > 0));
CREATE TABLE PAID (ID INTEGER, YEARLY DECIMAL(9,2),
                   BY_MONTH DECIMAL(9,2) GENERATED ALWAYS AS (MONTHLY(YEARLY)));
INSERT INTO PAID (ID, YEARLY) VALUES (1, 86400);
SELECT ID, BY_MONTH FROM PAID;
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): CHECK ANN.CHECKED_CHECK1: a CHECK condition shall not contain a potential source of non-determinism: an invocation of function ANN.PLAIN, which is not deterministic [ISO/IEC 9075-2:2023 §9.16 SR1am, §11.9 CR2] (at character 13)
OK
OK
           ID |    BY_MONTH
--------------+-------------
            1 |     7200.00
(1 row)
```

## Whose privileges a routine runs with

A routine runs with the privileges of its authorization, the owner of
its schema as the routine was made, whoever invokes it. Its body is
bound as that owner binds it, of that schema, and CURRENT_USER in it is
that owner, while SESSION_USER stays the invoker's user. So a user who
may invoke a routine needs none of the privileges its body uses.

The standard calls this SQL SECURITY DEFINER. A routine of SQL SECURITY
INVOKER, which would run with its invoker's privileges, is not
supported, and the clause is refused whichever it names. A statement
run directly that is a compound statement runs with the privileges of
the session's user, as any statement does.

```sql
-- ANN
CREATE FUNCTION WHO_RUNS () RETURNS VARCHAR(40) CONTAINS SQL
  RETURN CURRENT_USER || ' for ' || SESSION_USER;
CREATE PROCEDURE SECURED () CONTAINS SQL SQL SECURITY DEFINER BEGIN END;
GRANT EXECUTE ON FUNCTION WHO_RUNS TO BOB;
VALUES (WHO_RUNS());
COMMIT;
```

```
OK
turborel: SQLCODE -900 (SQLSTATE 0A000): a <rights clause> needs Feature T324, “Explicit security for SQL routines”, which turborel does not support [ISO/IEC 9075-2:2023 §11.60 CR24] (at character 41)
OK

------------------------------------------
 ANN for ANN
(1 row)
OK
```

```sql
-- BOB
VALUES (ANN.WHO_RUNS());
COMMIT;
```

```

------------------------------------------
 ANN for BOB
(1 row)
OK
```

## Dynamic result sets and RETURNS TABLE

A procedure of DYNAMIC RESULT SETS above 0, which would leave cursors
open for its caller to read, is not supported. DYNAMIC RESULT SETS 0 is
taken, and is what a procedure is without it. A procedure gives back
values by its OUT and INOUT parameters.

RETURNS TABLE is a polymorphic table function's. Its result is a
table, of the columns RETURNS TABLE lists or that its describe
component gives as each invocation is bound, and its rows are those
its fulfill component gives by [PIPE ROW](statements/pipe-row.md). A
function of no table and no descriptor parameter that returns a table,
a monomorphic table function, is not supported.
[CREATE FUNCTION](statements/create-function.md#polymorphic-table-functions)
tells the components and their parameters.

```sql
CREATE PROCEDURE LISTED () READS SQL DATA DYNAMIC RESULT SETS 1
BEGIN
  DECLARE C CURSOR FOR SELECT NAME FROM STAFF;
  OPEN C;
END;
CREATE FUNCTION NAMES_OF (D CHAR(3)) RETURNS TABLE (NAME VARCHAR(20)) READS SQL DATA
  RETURN (SELECT MAX(NAME) FROM STAFF WHERE DEPT = D);
CREATE TABLE ITEMS (NAME VARCHAR(10));
INSERT INTO ITEMS VALUES ('pen'), ('ink'), ('pad');
CREATE PROCEDURE NUMBERED_F (IN CR VARCHAR(128), IN CU VARCHAR(128), IN RR VARCHAR(128), INOUT ST CHAR(5))
  CONTAINS SQL
BEGIN
  DECLARE V VARCHAR(10);
  DECLARE S BIGINT;
  DECLARE N INTEGER DEFAULT 0;
  DECLARE DONE BOOLEAN DEFAULT FALSE;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET DONE = TRUE;
  L: LOOP
    FETCH NEXT FROM PTF CU INTO V, S;
    IF DONE THEN LEAVE L; END IF;
    SET N = N + 1;
    SET DESCRIPTOR PTF RR VALUE 1 DATA = N;
    SET DESCRIPTOR PTF RR VALUE 2 DATA = S;
    PIPE ROW PTF RR;
  END LOOP L;
END;
CREATE FUNCTION NUMBERED (T TABLE PASS THROUGH WITH ROW SEMANTICS) RETURNS TABLE (N INTEGER)
  CONTAINS SQL FULFILL WITH PROCEDURE NUMBERED_F;
SELECT P.N, X.NAME FROM TABLE (NUMBERED (TABLE (ITEMS) AS X)) AS P ORDER BY P.N;
```

```
turborel: SQLCODE -900 (SQLSTATE 0A000): DYNAMIC RESULT SETS above 0 needs Feature T471, “Result sets return value”, which turborel does not support [ISO/IEC 9075-2:2023 §11.60 CR1] (at character 42)
turborel: SQLCODE -900 (SQLSTATE 0A000): a monomorphic table function needs Feature T326, “Table functions”, which turborel does not support [ISO/IEC 9075-2:2023 §11.60 SR4b, CR25] (at character 70)
OK
OK
OK
OK
            N | NAME
--------------+------------
            1 | pen
            2 | ink
            3 | pad
(3 rows)
```

## SQL-server modules

An SQL-server module, defined by [CREATE MODULE](statements/create-module.md),
is an object of a schema that holds routines and temporary tables of
their own. Its routines are invoked as the schema's are, by their names
in the module's schema, but they are no schema-level routines. No
privilege is granted on one of them, and DROP ROUTINE drops none.
EXECUTE on the module invokes each, and [DROP
MODULE](statements/drop-module.md) drops the module whole.

A module may say its SCHEMA, the schema a name written without one
stands for within it, and its PATH, the schemas a routine named without
a schema is looked for in. A temporary table it declares, MODULE.T, is
seen by its routines alone, each session holding its own rows.
INFORMATION_SCHEMA.MODULES shows the modules, and ROUTINES their
routines.

```sql
CREATE MODULE STAFF_LIB
  DECLARE LOCAL TEMPORARY TABLE MODULE.SEEN (ID INTEGER) ON COMMIT PRESERVE ROWS
  PROCEDURE NOTE_SEEN (IN WHO INTEGER) MODIFIES SQL DATA
    INSERT INTO MODULE.SEEN VALUES (WHO);
  FUNCTION SEEN_COUNT () RETURNS INTEGER READS SQL DATA
    RETURN (SELECT COUNT(*) FROM MODULE.SEEN);
END MODULE;
CALL NOTE_SEEN(1);
CALL NOTE_SEEN(3);
VALUES (SEEN_COUNT());
SELECT COUNT(*) FROM MODULE.SEEN;
DROP FUNCTION SEEN_COUNT RESTRICT;
SELECT CAST(ROUTINE_NAME AS VARCHAR(12)) AS ROUTINE, CAST(MODULE_NAME AS VARCHAR(10)) AS IN_MODULE,
       CAST(SCHEMA_LEVEL_ROUTINE AS VARCHAR(3)) AS SCHEMA_LEVEL
  FROM INFORMATION_SCHEMA.ROUTINES WHERE MODULE_NAME IS NOT NULL ORDER BY ROUTINE_NAME;
COMMIT;
```

```
OK
OK
OK

--------------
            2
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): table MODULE.SEEN is not defined [X3.135-1986 §5.4 SR5] (at character 21)
turborel: SQLCODE -103 (SQLSTATE 42000): routine ANN.SEEN_COUNT is of module ANN.STAFF_LIB, not a schema-level routine: it goes with DROP MODULE [ISO/IEC 9075-2:2023 §11.62 SR2] (at character 14)
turborel: SQLCODE -102 (SQLSTATE 42000): expected an <identifier>, found MODULE (at character 89)
OK
```

## The compound statement

A compound statement, [BEGIN](statements/begin.md) ... END, is a block
of statements with declarations of its own. It is a routine's body, a
trigger's action, a statement within another compound statement, or a
statement run directly, which is read as the body of a procedure of no
parameters.

Its declarations come first, in this order, and then its statements.

1. Its SQL variables and its conditions, in any order between them.
2. Its cursors.
3. Its handlers.

A variable starts as its DEFAULT, a literal, NULL or a function such as
CURRENT_DATE, else as its domain's default, else null. A condition
names an SQLSTATE value, or none. Each of them, and each cursor and
handler, lasts while its compound statement runs, and is known within
it alone. A compound statement within another sees the outer one's,
and hides any of the outer's by a name of its own. A beginning label
names the block, an ending label repeats it, and `L.V` names the
variable V of the block labeled L, though an inner V hides it. In a
query, a column of a table the query reads hides a variable of its
name, so a variable is best named apart from the columns.

A compound statement is NOT ATOMIC unless ATOMIC is written. Each
statement within it is atomic itself, so one that fails is undone alone.
Of a NOT ATOMIC block, what the statements before an exception no
handler handles did is kept. Of an ATOMIC one, all is undone. An ATOMIC
block holds no COMMIT or ROLLBACK, and neither does a routine's body. A
NOT ATOMIC block run directly may hold them, each ending the
transaction it runs in.

```sql
BEGIN
  DECLARE N INTEGER DEFAULT 1;
  OUTER_BLOCK: BEGIN
    DECLARE N INTEGER DEFAULT 10;
    DECLARE DEPT CHAR(3) DEFAULT 'OPS';
    INNER_BLOCK: BEGIN
      DECLARE N INTEGER DEFAULT 100;
      INSERT INTO EVENTS VALUES (N + OUTER_BLOCK.N, 'inner N and the outer by its label');
    END INNER_BLOCK;
    INSERT INTO EVENTS VALUES (N, 'the outer N, the inner gone');
    INSERT INTO EVENTS VALUES ((SELECT COUNT(*) FROM STAFF WHERE DEPT = DEPT), 'the column hides DEPT');
  END OUTER_BLOCK;
  INSERT INTO EVENTS VALUES (N, 'the first N');
END;
SELECT STEP, NOTE FROM EVENTS ORDER BY STEP;
DELETE FROM EVENTS;
BEGIN
  INSERT INTO EVENTS VALUES (1, 'kept');
  INSERT INTO EVENTS VALUES (1 / 0, 'never');
END;
BEGIN ATOMIC
  INSERT INTO EVENTS VALUES (2, 'undone');
  INSERT INTO EVENTS VALUES (2 / 0, 'never');
END;
SELECT STEP, NOTE FROM EVENTS;
BEGIN DECLARE CONTINUE HANDLER FOR SQLEXCEPTION BEGIN END; DECLARE N INTEGER; END;
DELETE FROM EVENTS;
COMMIT;
```

```
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            1 | the first N
            3 | the column hides DEPT
           10 | the outer N, the inner gone
          110 | inner N and the outer by its label
(4 rows)
OK
turborel: SQLCODE -301 (SQLSTATE 22012): a divisor shall not be 0 [X3.135-1986 §5.9 GR5]
turborel: SQLCODE -301 (SQLSTATE 22012): a divisor shall not be 0 [X3.135-1986 §5.9 GR5]
         STEP | NOTE
--------------+--------------------------------------------------------------
            1 | kept
(1 row)
turborel: SQLCODE -102 (SQLSTATE 42000): a compound statement declares its variables and conditions, then its cursors, then its handlers, before its statements, found DECLARE [ISO/IEC 9075-4:2006 draft §14.1] (at character 59)
OK
OK
```

## Control statements

The control statements of SQL/PSM make a program of a body. Each stands
in a compound statement, a routine's body or a trigger's action, and
may be run directly too.

| Statement | What it does |
|---|---|
| [SET](statements/set-variable.md) | Assigns a value to a variable, a parameter or a new row's column, or a row of values to a list of them at once |
| [IF](statements/if.md) | Runs the statements of the first condition of IF or ELSEIF that is true, else those of ELSE |
| [CASE](statements/case-statement.md) | Runs the statements of the first WHEN that holds, else those of ELSE; with none and no ELSE, SQLSTATE 20000 |
| [LOOP](statements/loop.md) | Runs its statements again and again, until LEAVE ends it |
| [WHILE](statements/while.md) | Runs its statements while its condition is true, read before each time |
| [REPEAT](statements/repeat.md) | Runs its statements until its condition is true, read after each time |
| [FOR](statements/for.md) | Runs its statements once for each row of a query, its columns read as variables |
| [LEAVE](statements/leave.md) | Ends the labeled block or loop it names, and those within it |
| [ITERATE](statements/iterate.md) | Ends the current iteration of the labeled loop it names, which goes on to the next |
| [RETURN](statements/return.md) | Gives a function's value and ends its body |
| [CALL](statements/call.md) | Runs a procedure |
| [SIGNAL](statements/signal.md) | Raises a condition |
| [RESIGNAL](statements/resignal.md) | Raises again, in a handler, the condition handled, or another |
| [GET DIAGNOSTICS](statements/get-diagnostics.md) | Reads the diagnostics area into variables |

A label is written before a compound statement, LOOP, WHILE, REPEAT or
FOR and its colon, and its END may repeat it. A label names a statement
it is not within already. IF and CASE take no label. A condition that
is unknown is not true, so WHILE ends on it, REPEAT goes on, and IF and
CASE pass it over. Of the control statements SIGNAL and RESIGNAL alone
may be prepared. A loop that never ends is canceled as any statement is.

```sql
CREATE FUNCTION COLLATZ_STEPS (START INTEGER) RETURNS INTEGER CONTAINS SQL
BEGIN
  DECLARE N INTEGER;
  DECLARE STEPS INTEGER DEFAULT 0;
  SET N = START;
  WHILE N > 1 DO
    CASE MOD(N, 2)
      WHEN 0 THEN SET N = N / 2;
      ELSE SET N = 3 * N + 1;
    END CASE;
    SET STEPS = STEPS + 1;
  END WHILE;
  RETURN STEPS;
END;
CREATE FUNCTION ODD_SUM (UPTO INTEGER) RETURNS INTEGER CONTAINS SQL
BEGIN
  DECLARE I, TOTAL INTEGER DEFAULT 0;
  COUNTING: LOOP
    SET I = I + 1;
    IF I > UPTO THEN LEAVE COUNTING; END IF;
    IF MOD(I, 2) = 0 THEN ITERATE COUNTING; END IF;
    SET TOTAL = TOTAL + I;
  END LOOP COUNTING;
  RETURN TOTAL;
END;
CREATE FUNCTION DIGITS_OF (N INTEGER) RETURNS INTEGER CONTAINS SQL
BEGIN
  DECLARE D, R INTEGER DEFAULT 0;
  SET R = ABS(N);
  REPEAT
    SET R = (R - MOD(R, 10)) / 10;
    SET D = D + 1;
  UNTIL R = 0 END REPEAT;
  RETURN D;
END;
VALUES (COLLATZ_STEPS(6), COLLATZ_STEPS(27), ODD_SUM(9), DIGITS_OF(0), DIGITS_OF(-4096));
```

```
OK
OK
OK
              |              |              |              |
--------------+--------------+--------------+--------------+--------------
            8 |          111 |           25 |            1 |            4
(1 row)
```

## Conditions and handlers

A condition is what a statement raises as it completes otherwise than
well. Its SQLSTATE's class, the first two characters, says which kind
it is.

| Class | Condition |
|---|---|
| 00 | Successful completion, no condition at all |
| 01 | A warning, a completion condition |
| 02 | No data, a completion condition, as of a FETCH past the last row or a SELECT INTO of no row |
| Any other | An exception |

[Appendix A](../appendix/a-sqlstate.md) lists them. A program raises
one of its own by [SIGNAL](statements/signal.md), of an SQLSTATE value,
five digits or upper case letters not of class 00, or of a condition a
compound statement declares. A condition declared FOR SQLSTATE is that
value under a name. One declared for none is a condition of its own,
handled by its name alone, which ends the statement with SQLSTATE 45000
if no handler handles it.

A handler, [DECLARE HANDLER](statements/declare-handler.md), is for
SQLSTATE values, condition names, or the general conditions SQLEXCEPTION
(every exception), SQLWARNING (class 01) and NOT FOUND (class 02). As a
statement raises a condition, the handler that handles it is found in
this way.

1. The compound statements the statement is within are looked at from
   the innermost outward. A handler's action is within its own block's
   handlers' scope no more, so a condition its action raises is looked
   for from the blocks outside it.
2. In the first block that has a handler for the condition, a handler of
   its SQLSTATE value or its name is taken before one of a general
   condition.
3. If none has one, an exception ends the statement and goes on to what
   invoked it. A completion condition does not, and the program goes
   on after the statement that raised it.

The handler's type says where the program goes once its action has
run.

| Type | After the action |
|---|---|
| CONTINUE | The statement after the one that raised the condition |
| EXIT | The end of the handler's compound statement |
| UNDO | The end of the handler's compound statement, all it did undone before the action ran; of an ATOMIC block alone |

The statement that raised the condition is undone, as any statement
that fails is. No handler handles a condition after which the
transaction cannot go on, a serialization failure of class 40 or the
statement's cancellation among them.

```sql
BEGIN
  DECLARE BIG INTEGER DEFAULT 100000;
  DECLARE CONTINUE HANDLER FOR SQLSTATE '22012'
    INSERT INTO EVENTS VALUES (1, 'outer, of 22012');
  INNER_BLOCK: BEGIN
    DECLARE CONTINUE HANDLER FOR SQLEXCEPTION
      INSERT INTO EVENTS VALUES (2, 'inner, of any exception');
    DECLARE CONTINUE HANDLER FOR SQLSTATE '22003'
      INSERT INTO EVENTS VALUES (3, 'inner, of 22003');
    INSERT INTO EVENTS VALUES (1 / 0, 'never');
    INSERT INTO EVENTS VALUES (CAST(BIG AS SMALLINT), 'never');
  END INNER_BLOCK;
  INSERT INTO EVENTS VALUES (1 / 0, 'never');
END;
SELECT STEP, NOTE FROM EVENTS ORDER BY STEP;
DELETE FROM EVENTS;
BEGIN
  DECLARE TOO_HIGH CONDITION FOR SQLSTATE '75001';
  DECLARE EXIT HANDLER FOR TOO_HIGH
    INSERT INTO EVENTS VALUES (4, 'left the block');
  INSERT INTO EVENTS VALUES (1, 'before');
  SIGNAL TOO_HIGH;
  INSERT INTO EVENTS VALUES (2, 'skipped');
END;
SELECT STEP, NOTE FROM EVENTS ORDER BY STEP;
DELETE FROM EVENTS;
BEGIN ATOMIC
  DECLARE UNDO HANDLER FOR SQLEXCEPTION
    INSERT INTO EVENTS VALUES (5, 'undone before me');
  INSERT INTO EVENTS VALUES (1, 'undone');
  SIGNAL SQLSTATE '75002';
END;
SELECT STEP, NOTE FROM EVENTS ORDER BY STEP;
DELETE FROM EVENTS;
BEGIN
  SIGNAL SQLSTATE '01H01';
  INSERT INTO EVENTS VALUES (6, 'after the warning');
END;
BEGIN DECLARE MINE CONDITION; SIGNAL MINE; END;
SELECT STEP, NOTE FROM EVENTS ORDER BY STEP;
DELETE FROM EVENTS;
COMMIT;
```

```
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            1 | outer, of 22012
            2 | inner, of any exception
        99999 | never
(3 rows)
OK
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            1 | before
            4 | left the block
(2 rows)
OK
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            5 | undone before me
(1 row)
OK
OK, with a warning: SQLSTATE 01H01
turborel: SQLCODE -401 (SQLSTATE 45000): condition MINE signalled [ISO/IEC 9075-4:2006 draft §17.2] (at character 30)
         STEP | NOTE
--------------+--------------------------------------------------------------
            6 | after the warning
(1 row)
OK
OK
```

### The diagnostics area

Each statement of a program empties the diagnostics area and leaves its
own condition there, which [GET DIAGNOSTICS](statements/get-diagnostics.md)
reads into variables. The area holds one condition. The diagnostics
areas are a stack, and a handler's activation pushes it. So while the
action runs, GET STACKED DIAGNOSTICS reads the condition the handler
handles, and GET CURRENT DIAGNOSTICS, as GET DIAGNOSTICS alone does, the
area of the action's own last statement. The stack is popped as the
action ends. A condition of an argument stored in its parameter names
the routine and the parameter.

[RESIGNAL](statements/resignal.md), in a handler's action, raises the
condition handled again, the items it sets replacing the condition's,
or raises another ahead of it. The condition goes on to the handlers of
the blocks outside, and if none handles it, it ends the statement.
Outside a handler RESIGNAL raises SQLSTATE 0K000.

```sql
CREATE PROCEDURE CHECKED_MOVE (IN WHO INTEGER, IN TO_DEPT VARCHAR(10)) MODIFIES SQL DATA
BEGIN
  DECLARE EXIT HANDLER FOR SQLSTATE '22001'
    RESIGNAL SET MESSAGE_TEXT = 'a department is three letters';
  CALL MOVE_TO(WHO, TO_DEPT);
END;
CALL CHECKED_MOVE(1, 'RESEARCH');
BEGIN
  DECLARE STATE CHAR(5);
  DECLARE MSG VARCHAR(60);
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION
  BEGIN
    GET STACKED DIAGNOSTICS CONDITION 1 STATE = RETURNED_SQLSTATE, MSG = MESSAGE_TEXT;
    INSERT INTO EVENTS VALUES (1, STATE || ' ' || MSG);
  END;
  CALL CHECKED_MOVE(1, 'RESEARCH');
END;
SELECT STEP, NOTE FROM EVENTS;
RESIGNAL;
DELETE FROM EVENTS;
COMMIT;
```

```
OK
turborel: SQLCODE -301 (SQLSTATE 22001): a department is three letters
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            1 | 22001 a department is three letters
(1 row)
turborel: SQLCODE -301 (SQLSTATE 0K000): RESIGNAL where no handler is executing [ISO/IEC 9075-4:2006 draft §17.3 GR1] (at character 0)
OK
OK
```

## Cursors in routines

A compound statement declares cursors of its own, local cursors, after
its variables and conditions and before its handlers. Each is opened,
fetched from into variables and parameters, and closed by
[OPEN](statements/open.md), [FETCH](statements/fetch.md) and
[CLOSE](statements/close.md) within the block, and destroyed as the
block ends, so a block in a loop declares its cursor anew each time.
Its query is bound as it is opened, and may read the block's variables.
A FETCH past the last row raises no data, SQLSTATE 02000, which a NOT
FOUND handler takes. A cursor that is not SCROLL fetches NEXT alone. A
positioned UPDATE or DELETE ... WHERE CURRENT OF changes the row a
cursor is on, in a procedure, a trigger's action or a statement run
directly, though not in a function that reads only.

[FOR](statements/for.md) declares, opens, fetches from and closes a
cursor itself, its columns read as variables of the loop. A cursor that
a program does not declare, as one of [DECLARE
CURSOR](statements/declare-cursor.md) in a program that embeds
Turborel, is not the program's to use.

```sql
CREATE PROCEDURE LEVEL_PAY (IN FLOOR_PAY DECIMAL(9,2), OUT RAISED INTEGER) MODIFIES SQL DATA
BEGIN
  DECLARE P DECIMAL(9,2);
  DECLARE DONE BOOLEAN DEFAULT FALSE;
  DECLARE C CURSOR FOR SELECT PAY FROM STAFF FOR UPDATE OF PAY;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET DONE = TRUE;
  SET RAISED = 0;
  OPEN C;
  FETCH C INTO P;
  WHILE NOT DONE DO
    IF P < FLOOR_PAY THEN
      UPDATE STAFF SET PAY = FLOOR_PAY WHERE CURRENT OF C;
      SET RAISED = RAISED + 1;
    END IF;
    FETCH C INTO P;
  END WHILE;
  CLOSE C;
END;
CALL LEVEL_PAY(6000, ?);
CREATE FUNCTION TOTAL_OF (D CHAR(3)) RETURNS DECIMAL(11,2) READS SQL DATA
BEGIN
  DECLARE T DECIMAL(11,2) DEFAULT 0;
  FOR S AS SELECT PAY FROM STAFF WHERE DEPT = D DO
    SET T = T + S.PAY;
  END FOR;
  RETURN T;
END;
VALUES (TOTAL_OF('ENG'), TOTAL_OF('OPS'));
COMMIT;
```

```
OK
       RAISED
--------------
            1
(1 row)
OK
               |
---------------+---------------
      15450.00 |       6000.00
(1 row)
OK
```

## Triggers

A trigger is a routine's neighbour. Its action is a statement run each
time a statement changes its table, as the owner of its schema, as a
routine's body is ([CREATE TRIGGER](statements/create-trigger.md)).
The action may be an INSERT, a searched UPDATE or DELETE, a MERGE, a
SELECT INTO, a GET DIAGNOSTICS, a CALL, or a control statement, SIGNAL
or RESIGNAL that holds those. A compound statement of it is ATOMIC, and
it holds no schema, transaction, session, connection or dynamic
statement, and no cursor statement but those of its own local cursors.

A row trigger names its row as it was and as it is to be by its old and
new transition variables, `REFERENCING OLD AS O NEW AS N`, whose
columns the action reads as `O.PAY` and `N.PAY`. A BEFORE row trigger
may change the new row, assigning its columns by SET, SELECT INTO, GET
DIAGNOSTICS or a CALL's OUT parameter, and changes no table. A
statement trigger names all the rows changed by its old and new
transition tables, read as tables. A statement whose trigger's action
fails fails with SQLSTATE 09000 ([DROP TRIGGER](statements/drop-trigger.md)
drops one).

```sql
CREATE TRIGGER CAPPED BEFORE UPDATE OF PAY ON STAFF REFERENCING OLD AS O NEW AS N
  FOR EACH ROW
  BEGIN ATOMIC
    IF N.PAY > O.PAY * 1.5 THEN
      SET N.PAY = O.PAY * 1.5;
    END IF;
  END;
CREATE TRIGGER RECORDED AFTER UPDATE OF PAY ON STAFF REFERENCING NEW TABLE AS CHANGED
  FOR EACH STATEMENT
  INSERT INTO EVENTS SELECT ID, 'paid ' || CAST(PAY AS VARCHAR(12)) FROM CHANGED;
UPDATE STAFF SET PAY = PAY * 2 WHERE ID = 1;
SELECT STEP, NOTE FROM EVENTS;
CREATE TRIGGER LOOSE AFTER DELETE ON STAFF BEGIN DELETE FROM EVENTS; END;
DROP TRIGGER CAPPED;
DROP TRIGGER RECORDED;
DELETE FROM EVENTS;
COMMIT;
```

```
OK
OK
OK
         STEP | NOTE
--------------+--------------------------------------------------------------
            1 | paid 11025.00
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): a trigger's compound statement is ATOMIC [ISO/IEC 9075-4:2006 draft §9.19 SR1] (at character 43)
OK
OK
OK
OK
```

## Privileges

EXECUTE on a routine lets its holder invoke it, by a function's name, a
method's invocation or CALL. The owner of the routine's schema holds it
from the system as the routine is made, grantable if the owner holds
grantable each privilege the body needs, and grants it by
[GRANT](statements/grant.md), to a user, a role or PUBLIC. EXECUTE on
a module invokes each of its routines. A routine of overloads is
granted on by its specific name or its parameters' types.

Defining a routine needs the privileges its body needs, held by the
owner of its schema, and EXECUTE on each routine it invokes. A revoke
that leaves the owner without one abandons the routine, which RESTRICT
refuses and CASCADE drops. INFORMATION_SCHEMA.ROUTINE_PRIVILEGES shows
the grants.

```sql
-- ANN
CREATE FUNCTION PAYROLL (D CHAR(3)) RETURNS DECIMAL(11,2) READS SQL DATA
  RETURN (SELECT SUM(PAY) FROM STAFF WHERE DEPT = D);
GRANT EXECUTE ON FUNCTION PAYROLL TO BOB;
COMMIT;
```

```
OK
OK
OK
```

```sql
-- BOB
VALUES (ANN.PAYROLL('ENG'));
SELECT SUM(PAY) FROM ANN.STAFF;
VALUES (ANN.MONTHLY(1200));
COMMIT;
```

```

---------------
      19125.00
(1 row)
turborel: SQLCODE -104 (SQLSTATE 42000): BOB has no SELECT privilege on ANN.STAFF [X3.135-1986 §5.25 SR1; X3.135-1986 §6.6 SR3] (at character 21)
turborel: SQLCODE -104 (SQLSTATE 42000): BOB holds EXECUTE on no function ANN.MONTHLY of arguments of (NUMERIC(4,0)) [ISO/IEC 9075-2:2023 §9.18 SR6] (at character 8)
OK
```

## The debugger *(extension)*

A procedure, a function or a trigger can be run under a debugger, from
another connection to the same server, which sets breakpoints at lines
of the routine's text, steps through its statements and reads its
parameters, variables and cursors ([Debugging
Routines](../user/11-debugging.md)). The debugger sees into only the
routines its user owns or holds DEBUG on, a privilege of its own that
[GRANT DEBUG](statements/grant-debug.md) grants. DEBUG shows its holder
the routine's whole text, in ROUTINE_TEXT of
INFORMATION_SCHEMA.ROUTINES, but does not let it invoke the routine,
which EXECUTE does. A session a debugger attaches to runs its
procedures as their statements, not as the programs they are compiled
to, so their steps can be followed.

```sql
-- ANN
GRANT DEBUG ON FUNCTION COLLATZ_STEPS TO BOB;
COMMIT;
```

```
OK
OK
```

```sql
-- BOB
SELECT CAST(ROUTINE_NAME AS VARCHAR(14)) AS ROUTINE, ROUTINE_DEFINITION IS NULL AS HIDDEN,
       CHAR_LENGTH(ROUTINE_TEXT) AS TEXT_LENGTH
  FROM INFORMATION_SCHEMA.ROUTINES WHERE ROUTINE_NAME = 'COLLATZ_STEPS';
VALUES (ANN.COLLATZ_STEPS(6));
COMMIT;
```

```
 ROUTINE        | HIDDEN |          TEXT_LENGTH
----------------+--------+----------------------
 COLLATZ_STEPS  | TRUE   |                  326
(1 row)
turborel: SQLCODE -104 (SQLSTATE 42000): BOB holds EXECUTE on no function ANN.COLLATZ_STEPS of arguments of (NUMERIC(1,0)) [ISO/IEC 9075-2:2023 §9.18 SR6] (at character 8)
OK
```

## How a routine runs

A routine's body is bound as the routine is defined, as the owner of
its schema, so its rules and privileges are checked then and the names
in it are fixed. A routine therefore cannot invoke itself, nor one
defined after it, as no routine of the name is there as its body is
bound. As it is invoked, its body runs within the statement that
invokes it, under that statement's instant, and is undone with it. A
function runs at a savepoint level of its own, and a procedure at its
caller's, unless it is of NEW SAVEPOINT LEVEL
([SAVEPOINT](statements/savepoint.md)).

As a session first calls a procedure, its body is compiled to a program
the session keeps, and later calls run that program until a definition,
privilege or setting it rests on changes ([CALL](statements/call.md)).
Its results are those of the body run statement by statement, which
the setting EXECUTOR.COMPILED_PROCEDURES OFF asks for *(extension)*
([Appendix C](../appendix/c-settings.md)).

```sql
CREATE FUNCTION FACTORIAL (N INTEGER) RETURNS BIGINT CONTAINS SQL
  RETURN CASE WHEN N <= 1 THEN 1 ELSE N * FACTORIAL(N - 1) END;
CREATE FUNCTION NO_RETURN (N INTEGER) RETURNS INTEGER CONTAINS SQL
BEGIN
  IF N > 0 THEN RETURN N; END IF;
END;
VALUES (NO_RETURN(1));
VALUES (NO_RETURN(0));
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): no function named FACTORIAL is registered (at character 108)
OK

--------------
            1
(1 row)
turborel: SQLCODE -301 (SQLSTATE 2F005): function ANN.NO_RETURN executed no <return statement> [ISO/IEC 9075-2:2023 §9.18 GR8b ix 1]
```

## Limits

Views and the bodies of routines nest at most 16 deep, counted
together, each within the view or routine that names or invokes it.
Triggered actions and procedures run by CALL nest at most 16 deep as
they run, counted together. A statement's text, a routine's body among
them, is at most 64 levels deep as it is read.
[Appendix D](../appendix/d-limits.md#nesting) gives these and the other
limits, the 64 SQL descriptor areas a session holds among them. A
trigger whose action fires it again nests until its WHEN condition
stops it, or until the limit does. Past the limit the statement that
fired the trigger fails with SQLSTATE 09000, which a handler may take,
and SQLCODE -900.

```sql
CREATE TABLE CHAIN (N INTEGER);
CREATE TRIGGER AGAIN AFTER INSERT ON CHAIN REFERENCING NEW AS X FOR EACH ROW
  WHEN (X.N < 5) INSERT INTO CHAIN VALUES (X.N + 1);
INSERT INTO CHAIN VALUES (1);
SELECT N FROM CHAIN ORDER BY N;
BEGIN
  DECLARE S CHAR(5);
  DECLARE CONTINUE HANDLER FOR SQLEXCEPTION
  BEGIN
    GET STACKED DIAGNOSTICS CONDITION 1 S = RETURNED_SQLSTATE;
    INSERT INTO EVENTS VALUES (16, 'past the limit, SQLSTATE ' || S);
  END;
  INSERT INTO CHAIN VALUES (-100);
END;
SELECT COUNT(*) FROM CHAIN;
SELECT STEP, NOTE FROM EVENTS;
DELETE FROM EVENTS;
COMMIT;
```

```
OK
OK
OK
            N
--------------
            1
            2
            3
            4
            5
(5 rows)
turborel: SQLCODE -900 (SQLSTATE 09000): the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 09000: the triggered action of trigger ANN.AGAIN failed: SQLSTATE 0A000: triggered actions and SQL-invoked procedures nest at most 16 deep: ANN.AGAIN would nest deeper [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m] [ISO/IEC 9075-2:2023 §15.21 GR6m]

----------------------
                    5
(1 row)
OK
```

## What Turborel claims

Of Part 2's routines, Features T321 (Basic SQL-invoked routines) and
its subfeatures, T325 (Qualified SQL parameter references), T341
(Overloading of SQL-invoked functions and procedures), T522 and T523
(Default values for IN and INOUT parameters of procedures), B033
(Untyped SQL-invoked function arguments), B128 (Routine language SQL),
S203 (Array parameters), S204 (Array as result type of functions) and B200 to B209, the
polymorphic table functions, are claimed. Named arguments, of a CALL
(T521) and of a polymorphic table function's invocation (T524), are
built. T324 (Explicit security for SQL routines), T471 (Result sets
return value), T326 (Table functions), T525 (Default values for
parameters of functions) and external routines are not.

Of SQL/PSM, Part 4, the subfeatures P002-01 to P002-15 of P002
(Computational completeness) are claimed, the compound statement, the
handler, condition and variable declarations, the assignment, CASE, IF,
ITERATE, LEAVE, LOOP, REPEAT, WHILE and FOR statements, SIGNAL and
RESIGNAL. So is P008 (Comma-separated predicates in simple CASE
statement). P001 (Stored modules), P003 (Information Schema views), P004
(Extended CASE statement), P005 (Qualified SQL variable references),
P006 (Multiple assignment) and P007 (Enhanced diagnostics management)
are built, and not claimed, as each implies P002 whole. P002 is not
claimed, as P002-16 needs the module language, and so Part 4 is not
claimed whole. [CONFORMANCE.md](../../CONFORMANCE.md#sqlpsm) gives each
rule.

These are extensions. The debugger, the DEBUG privilege and
ROUTINE_TEXT. A plug-in's functions and procedures. The compiled
programs of procedures and EXECUTOR.COMPILED_PROCEDURES.

## Errors

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | A definition or a program is not well formed, as a declaration after a statement |
| 42000 | -103 | A rule of a definition is broken, as a body of more SQL-data access than it says; an invocation no routine takes, or two alike; a label, a handler or a target breaks its rule |
| 42000 | -104 | The invoker holds no EXECUTE on the routine, or the owner lacks a privilege its body needs |
| 3F000 | -103 | The routine's schema does not exist |
| 0A000 | -900 | LANGUAGE other than SQL, SQL SECURITY, DYNAMIC RESULT SETS above 0, RETURNS TABLE of a function that is not polymorphic, or nesting past a limit |
| 25000 | -917 | A definition in a READ ONLY transaction |
| 22001, 22003 | -301 | An argument, a result or a value assigned does not fit its type |
| 2F005 | -301 | A function's body ends without a RETURN |
| 20000 | -301 | A CASE statement has no WHEN that holds and no ELSE |
| 21000 | -811 | A row assigned by SET is a subquery of more than one row |
| 24000 | -501 | A cursor is fetched from, or closed, when not open, or opened when open |
| 0K000 | -301 | RESIGNAL where no handler is active |
| 0Z002 | -301 | GET STACKED DIAGNOSTICS where no handler is active |
| 2D000 | -917 | COMMIT or ROLLBACK runs while an ATOMIC compound statement does |
| *the value* | -401 | A SIGNAL or RESIGNAL that no handler handles |
| 45000 | -401 | A condition declared of no SQLSTATE value that no handler handles |
| 09000 | | A trigger's action fails, the SQLCODE its failure's |
| TB920 | -920 | A routine's statement is canceled |
| *01xxx* | 0 | Not an error. A warning no handler handles |
| *02xxx* | 100 | Not an error. No data that no handler handles |

[Appendix A](../appendix/a-sqlstate.md) lists every SQLSTATE and SQLCODE.

## Standard

SQL-invoked routines are ISO/IEC 9075-2:2023 §4.35, their descriptors
§4.35.5, subject routine determination §9.6 and §9.7, invocation §9.18
and §10.4, definition §11.60, dropping §11.62, EXECUTE §12.3, CALL
§16.1 and RETURN §16.2. Triggers are §4.46 and §11.49. The persistent
stored modules are ISO/IEC 9075-4:2006 draft, with modules §4.1, §9.21
and §9.22, routines §4.4 and §9.24, the diagnostics area §4.7, condition
handling §4.8, atomicity §4.10.4, the compound statement §4.10.9 and
§14.1, handlers §14.2, conditions §14.3, variables §14.4, the control
statements §14.5 to §14.13, local cursors §12.1 to §12.4, a trigger's
action §9.19, and GET DIAGNOSTICS, SIGNAL and RESIGNAL §17.1 to §17.3.
SQL-86 and SQL-92 have no routines. The debugger, DEBUG and ROUTINE_TEXT
are extensions.

## See also

[CREATE FUNCTION](statements/create-function.md),
[CREATE PROCEDURE](statements/create-procedure.md),
[CREATE METHOD](statements/create-method.md),
[CREATE MODULE](statements/create-module.md),
[DROP MODULE](statements/drop-module.md),
[CALL](statements/call.md), [RETURN](statements/return.md),
[DROP ROUTINE](statements/drop-routine.md),
[BEGIN](statements/begin.md), [DECLARE HANDLER](statements/declare-handler.md),
[SIGNAL](statements/signal.md), [RESIGNAL](statements/resignal.md),
[GET DIAGNOSTICS](statements/get-diagnostics.md),
[DECLARE CURSOR](statements/declare-cursor.md),
[CREATE TRIGGER](statements/create-trigger.md),
[GRANT DEBUG](statements/grant-debug.md),
[PIPE ROW](statements/pipe-row.md),
[COPY DESCRIPTOR](statements/copy-descriptor.md),
[Routines](../user/14-routines.md),
[Debugging Routines](../user/11-debugging.md),
[The Information Schema](07-information-schema.md)
