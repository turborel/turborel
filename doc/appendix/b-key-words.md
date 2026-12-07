# Appendix B: Key Words

[Contents](README.md)

## Reserved words

These are the 226 reserved words of SQL-92. Each is a key word in any
case, and none is an identifier unless delimited, so a column named VALUE
is written `"VALUE"`. Some name statements Turborel does not process, and
they are reserved all the same.

| | Words |
|---|---|
| A | ABSOLUTE · ACTION · ADD · ALL · ALLOCATE · ALTER · AND · ANY · ARE · AS · ASC · ASSERTION · AT · AUTHORIZATION · AVG |
| B | BEGIN · BETWEEN · BIT · BIT_LENGTH · BOTH · BY |
| C | CASCADE · CASCADED · CASE · CAST · CATALOG · CHAR · CHARACTER · CHARACTER_LENGTH · CHAR_LENGTH · CHECK · CLOSE · COALESCE · COLLATE · COLLATION · COLUMN · COMMIT · CONNECT · CONNECTION · CONSTRAINT · CONSTRAINTS · CONTINUE · CONVERT · CORRESPONDING · COUNT · CREATE · CROSS · CURRENT · CURRENT_DATE · CURRENT_TIME · CURRENT_TIMESTAMP · CURRENT_USER · CURSOR |
| D | DATE · DAY · DEALLOCATE · DEC · DECIMAL · DECLARE · DEFAULT · DEFERRABLE · DEFERRED · DELETE · DESC · DESCRIBE · DESCRIPTOR · DIAGNOSTICS · DISCONNECT · DISTINCT · DOMAIN · DOUBLE · DROP |
| E | ELSE · END · ESCAPE · EXCEPT · EXCEPTION · EXEC · EXECUTE · EXISTS · EXTERNAL · EXTRACT |
| F | FALSE · FETCH · FIRST · FLOAT · FOR · FOREIGN · FOUND · FROM · FULL |
| G | GET · GLOBAL · GO · GOTO · GRANT · GROUP |
| H | HAVING · HOUR |
| I | IDENTITY · IMMEDIATE · IN · INDICATOR · INITIALLY · INNER · INPUT · INSENSITIVE · INSERT · INT · INTEGER · INTERSECT · INTERVAL · INTO · IS · ISOLATION |
| J | JOIN |
| K | KEY |
| L | LANGUAGE · LAST · LEADING · LEFT · LEVEL · LIKE · LOCAL · LOWER |
| M | MATCH · MAX · MIN · MINUTE · MODULE · MONTH |
| N | NAMES · NATIONAL · NATURAL · NCHAR · NEXT · NO · NOT · NULL · NULLIF · NUMERIC |
| O | OCTET_LENGTH · OF · ON · ONLY · OPEN · OPTION · OR · ORDER · OUTER · OUTPUT · OVERLAPS |
| P | PAD · PARTIAL · POSITION · PRECISION · PREPARE · PRESERVE · PRIMARY · PRIOR · PRIVILEGES · PROCEDURE · PUBLIC |
| R | READ · REAL · REFERENCES · RELATIVE · RESTRICT · REVOKE · RIGHT · ROLLBACK · ROWS |
| S | SCHEMA · SCROLL · SECOND · SECTION · SELECT · SESSION · SESSION_USER · SET · SIZE · SMALLINT · SOME · SPACE · SQL · SQLCODE · SQLERROR · SQLSTATE · SUBSTRING · SUM · SYSTEM_USER |
| T | TABLE · TEMPORARY · THEN · TIME · TIMESTAMP · TIMEZONE_HOUR · TIMEZONE_MINUTE · TO · TRAILING · TRANSACTION · TRANSLATE · TRANSLATION · TRIM · TRUE |
| U | UNION · UNIQUE · UNKNOWN · UPDATE · UPPER · USAGE · USER · USING |
| V | VALUE · VALUES · VARCHAR · VARYING · VIEW |
| W | WHEN · WHENEVER · WHERE · WITH · WORK · WRITE |
| Y | YEAR |
| Z | ZONE |

## Non-reserved words

SQL-92's non-reserved words are identifiers. They are key words only
where a statement writes them, as the isolation levels of SET
TRANSACTION and the items of GET DIAGNOSTICS are.

ADA · C · CATALOG_NAME · CHARACTER_SET_CATALOG · CHARACTER_SET_NAME · CHARACTER_SET_SCHEMA · CLASS_ORIGIN · COBOL · COLLATION_CATALOG · COLLATION_NAME · COLLATION_SCHEMA · COLUMN_NAME · COMMAND_FUNCTION · COMMITTED · CONDITION_NUMBER · CONNECTION_NAME · CONSTRAINT_CATALOG · CONSTRAINT_NAME · CONSTRAINT_SCHEMA · CURSOR_NAME · DATA · DATETIME_INTERVAL_CODE · DATETIME_INTERVAL_PRECISION · DYNAMIC_FUNCTION · FORTRAN · LENGTH · MESSAGE_LENGTH · MESSAGE_OCTET_LENGTH · MESSAGE_TEXT · MORE · MUMPS · NAME · NULLABLE · NUMBER · PASCAL · PLI · REPEATABLE · RETURNED_LENGTH · RETURNED_OCTET_LENGTH · RETURNED_SQLSTATE · ROW_COUNT · SCALE · SCHEMA_NAME · SERIALIZABLE · SERVER_NAME · SUBCLASS_ORIGIN · TABLE_NAME · TYPE · UNCOMMITTED · UNNAMED

SQL:2023 adds these items of GET DIAGNOSTICS, which are non-reserved
words too.

COMMAND_FUNCTION_CODE · DYNAMIC_FUNCTION_CODE · PARAMETER_MODE · PARAMETER_NAME · PARAMETER_ORDINAL_POSITION · ROUTINE_CATALOG · ROUTINE_NAME · ROUTINE_SCHEMA · SPECIFIC_NAME · TRANSACTION_ACTIVE · TRANSACTIONS_COMMITTED · TRANSACTIONS_ROLLED_BACK · TRIGGER_CATALOG · TRIGGER_NAME · TRIGGER_SCHEMA

STATEMENT, after GET DIAGNOSTICS's ALL, is a non-reserved word too.

## Words SQL-92 does not reserve

Every word that is not among SQL-92's reserved words is an identifier.
It is a key word only where a statement or a function reads it. This
holds for the words SQL:2023 reserves, for those of the other parts of
the standard and of SQL/MM, and for Turborel's own extensions. A column
of a database made under SQL-92 may be named any of them.

The tables below give each such word that Turborel reads, the standard
that reserves it, SQL:2023 or none, and where it is read as a key word.
They cover Turborel's statements, the data types, functions, windows,
row patterns and statements SQL:2023 adds, routines, arrays, multisets
and types, JSON, and vectors. They leave out the words of property
graphs, XML, full-text search and spatial data, which are read only in
their own statements and functions, as their chapters of the
[SQL Reference Manual](../sql/README.md) give them. A word may be in
more than one table, read in each place its row gives.

### Turborel's statements

These words of Turborel's extensions are key words only in their
statements.

| Word | Reserved by | Read only |
|---|---|---|
| INDEX | none | in CREATE, ALTER and DROP INDEX, and in COMMENT ON |
| PASSWORD | none | in CREATE and ALTER USER |
| STATEMENT | none | in CREATE and ALTER USER, before LIMIT |
| WORKER | none | in CREATE and ALTER USER, before LIMIT |
| LIMIT | none | in CREATE and ALTER USER, after CONNECTION, STATEMENT or WORKER |
| CERTIFICATE | none | in CREATE USER, after the user's name, WITH or OR, and in ALTER USER, after SIGN IN BY or OR |
| SIGN | none | in ALTER USER, before IN BY |
| REFUSE | none | in ALTER USER, after the user's name |
| CERTIFICATES | none | in ALTER USER, after REFUSE or REFUSE NO |
| ISSUED | none | in ALTER USER, after REFUSE CERTIFICATES |
| DATABASE | none | in ALTER DATABASE, in SET DATABASE where a setting's name follows it, in CREATE and DROP DATABASE COPY, in SCRIPT DATABASE, and in COMMENT ON |
| OWNER | none | in ALTER DATABASE |
| CANCEL | none | at the start of a statement, where CONNECTION follows it |
| RESEAL | none | in ALTER TABLE |
| ATTACH | none | in ALTER TABLE, before PARTITION |
| DETACH | none | in ALTER TABLE, before PARTITION |
| BACKUP | none | at the start of BACKUP DATABASE, and after RESCAN |
| RESCAN | none | at the start of RESCAN BACKUP |
| RESTORE | none | after CREATE, in CREATE RESTORE POINT, and after AS OF in CREATE DATABASE COPY |
| POINT | none | after CREATE, in CREATE RESTORE POINT, and after AS OF in CREATE DATABASE COPY |
| BOUND | none | in ALTER RANGE, after the range's number |
| SPLIT | none | in ALTER RANGE, after the range's number |
| MOVE | none | in ALTER RANGE, after the range's number |
| BOUNDARY | none | in ALTER RANGE, after MOVE |
| INCREMENTAL | none | in BACKUP DATABASE and the statements of backups |
| LABEL | none | in BACKUP DATABASE and the statements of backups |
| TARGET | none | in BACKUP DATABASE and the statements of backups |
| SCRIPT | none | at the start of SCRIPT DATABASE |
| FILES | none | in SCRIPT DATABASE, after WITH DATA |
| EXPLAIN | none | at the start of a statement |
| DEBUG | none | as an action of GRANT and REVOKE |
| COMMENT | none | at the start of a statement, where ON follows it |

In `SET DATABASE = 1`, DATABASE is the name of the setting SET sets.

### Data types and functions of SQL:2023

SQL:2023 reserves these words, which SQL-92 does not. They stay
identifiers here, and key words only where they are read.

ABSENT · ANY_VALUE · BEGIN_FRAME · BEGIN_PARTITION · BIGINT · BINARY · BOOLEAN · BTRIM · CONDITION · CUBE · CUME_DIST · CURRENT_ROW · CYCLE · DECFLOAT · DENSE_RANK · END_FRAME · END_PARTITION · EVERY · FILTER · FIRST_VALUE · FRAME_ROW · GREATEST · GROUPING · GROUPS · JSON_ARRAY · JSON_ARRAYAGG · JSON_EXISTS · JSON_OBJECT · JSON_OBJECTAGG · JSON_QUERY · JSON_VALUE · LAG · LAST_VALUE · LEAD · LEAST · LIKE_REGEX · LISTAGG · LPAD · LTRIM · NTH_VALUE · NTILE · OCCURRENCES_REGEX · OVER · PARTITION · PERCENTILE_CONT · PERCENTILE_DISC · PERCENT_RANK · POSITION_REGEX · RANGE · RANK · ROLLUP · ROW_NUMBER · RPAD · RTRIM · START · SUBSTRING_REGEX · TRANSLATE_REGEX · UESCAPE · VALUE_OF · VARBINARY · WIDTH_BUCKET · WINDOW · WITHIN

Those of data types and functions are read as this table gives.

| Word | Reserved by | Read only |
|---|---|---|
| BIGINT | SQL:2023 | where a data type is written |
| BINARY | SQL:2023 | where a data type is written |
| BOOLEAN | SQL:2023 | where a data type is written |
| DECFLOAT | SQL:2023 | where a data type is written |
| VARBINARY | SQL:2023 | where a data type is written |
| BTRIM | SQL:2023 | before a parenthesis, as a function |
| EVERY | SQL:2023 | before a parenthesis, as a function |
| GREATEST | SQL:2023 | before a parenthesis, as a function |
| LEAST | SQL:2023 | before a parenthesis, as a function |
| LPAD | SQL:2023 | before a parenthesis, as a function |
| LTRIM | SQL:2023 | before a parenthesis, as a function |
| PERCENTILE_CONT | SQL:2023 | before a parenthesis, as a function |
| PERCENTILE_DISC | SQL:2023 | before a parenthesis, as a function |
| RPAD | SQL:2023 | before a parenthesis, as a function |
| RTRIM | SQL:2023 | before a parenthesis, as a function |
| WIDTH_BUCKET | SQL:2023 | before a parenthesis, as a function |
| LIKE_REGEX | SQL:2023 | after a value, as a predicate |
| FLAG | none | after the pattern of LIKE_REGEX or POSITION_REGEX |
| OCCURRENCES_REGEX | SQL:2023 | before a parenthesis, as a function |
| POSITION_REGEX | SQL:2023 | before a parenthesis, as a function |
| SUBSTRING_REGEX | SQL:2023 | before a parenthesis, as a function |
| TRANSLATE_REGEX | SQL:2023 | before a parenthesis, as a function |
| START | SQL:2023 | within POSITION_REGEX, unless IN or FLAG follows |
| AFTER | none | within POSITION_REGEX, unless IN or FLAG follows |
| PARTITION | SQL:2023 | before BY after an operand of a join, in CREATE TABLE before BY or OF, and in ALTER TABLE after ATTACH or DETACH |
| ROLLUP | SQL:2023 | in a GROUP BY, before a parenthesis |
| CUBE | SQL:2023 | in a GROUP BY, before a parenthesis |
| GROUPING | SQL:2023 | in a GROUP BY before SETS, and in a value before a parenthesis |
| SETS | none | after GROUPING |
| ANY_VALUE | SQL:2023 | before a parenthesis, as a set function |
| LISTAGG | SQL:2023 | before a parenthesis, as a set function |
| WITHIN | SQL:2023 | before GROUP, after the arguments of LISTAGG or of a hypothetical set function |
| OVERFLOW | none | after ON, in LISTAGG |
| CONDITION | SQL:2023 | in GET DIAGNOSTICS, where no = follows it, and in a compound statement's declarations |

A domain cannot be named BINARY, BOOLEAN or VARBINARY, and one named
BIGINT or DECFLOAT is never the type a column of that type is. A
table's column named as a function is written in double quotes, as
`"LPAD"`, only where a parenthesis follows it. So
`LIKE_REGEX LIKE_REGEX 'a' FLAG FLAG` compares two columns of those
names, `POSITION_REGEX(START IN S)` searches S for the value of a column
START, `FROM T PARTITION` still names T PARTITION, `GROUP BY ROLLUP,
CUBE` groups by two columns of those names, and
`SELECT LISTAGG, WITHIN FROM T` names two columns. A parameter named
CONDITION is still a target in GET DIAGNOSTICS.

### Windows

| Word | Reserved by | Read only |
|---|---|---|
| OVER | SQL:2023 | after a function's closing parenthesis, before a parenthesis or a window's name |
| FILTER | SQL:2023 | after a set function's closing parenthesis, before a parenthesis and WHERE |
| ROW_NUMBER | SQL:2023 | before `( ) OVER`, and as a nested window function where one row marker alone is between its parentheses |
| RANK | SQL:2023 | before `( ) OVER`, and as hypothetical set functions where values between parentheses are followed by WITHIN GROUP |
| DENSE_RANK | SQL:2023 | before `( ) OVER`, and as hypothetical set functions where values between parentheses are followed by WITHIN GROUP |
| PERCENT_RANK | SQL:2023 | before `( ) OVER`, and as hypothetical set functions where values between parentheses are followed by WITHIN GROUP |
| CUME_DIST | SQL:2023 | before `( ) OVER`, and as hypothetical set functions where values between parentheses are followed by WITHIN GROUP |
| NTILE | SQL:2023 | where OVER follows the closing parenthesis of their arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or IGNORE NULLS |
| LEAD | SQL:2023 | where OVER follows the closing parenthesis of their arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or IGNORE NULLS |
| LAG | SQL:2023 | where OVER follows the closing parenthesis of their arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or IGNORE NULLS |
| FIRST_VALUE | SQL:2023 | where OVER follows the closing parenthesis of their arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or IGNORE NULLS |
| LAST_VALUE | SQL:2023 | where OVER follows the closing parenthesis of their arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or IGNORE NULLS |
| NTH_VALUE | SQL:2023 | where OVER follows the closing parenthesis of their arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or IGNORE NULLS |
| RESPECT | none | before NULLS, after the arguments of those functions |
| IGNORE | none | before NULLS, after the arguments of those functions |
| PARTITION | SQL:2023 | in a window, before BY |
| WINDOW | SQL:2023 | after the table expression's other clauses, where a name and AS follow it |
| RANGE | SQL:2023 | where ROWS may begin a frame |
| GROUPS | SQL:2023 | where ROWS may begin a frame |
| PRECEDING | none | in a frame |
| FOLLOWING | none | in a frame |
| UNBOUNDED | none | in a frame |
| EXCLUDE | none | in a frame |
| TIES | none | in a frame |
| OTHERS | none | in a frame |
| VALUE_OF | SQL:2023 | where AT and a row marker are among its arguments, outside any parentheses within them |
| BEGIN_PARTITION | SQL:2023 | as row markers, in ROW_NUMBER and VALUE_OF |
| BEGIN_FRAME | SQL:2023 | as row markers, in ROW_NUMBER and VALUE_OF |
| CURRENT_ROW | SQL:2023 | as row markers, in ROW_NUMBER and VALUE_OF |
| FRAME_ROW | SQL:2023 | as row markers, in ROW_NUMBER and VALUE_OF |
| END_FRAME | SQL:2023 | as row markers, in ROW_NUMBER and VALUE_OF |
| END_PARTITION | SQL:2023 | as row markers, in ROW_NUMBER and VALUE_OF |

So `SELECT COUNT(*) OVER FROM T` names the count OVER, and
`SELECT COUNT(*) FILTER FROM T` names the count FILTER. A function
registered as RANK or VALUE_OF stays callable. A column may be named any
of the words of a frame, but ROWS, which SQL-92 reserves. Within
VALUE_OF's value, AT is a time zone's only before LOCAL or TIME.

### Row patterns

| Word | Reserved by | Read only |
|---|---|---|
| MATCH_RECOGNIZE | SQL:2023 | after a table, so it is never taken for a correlation name |
| MEASURES | none | in a row pattern, and in a window unless `)`, ORDER, PARTITION, ROWS, RANGE or GROUPS follows it, where it names a window |
| PREV | none | in a row pattern, before a parenthesis |
| CLASSIFIER | SQL:2023 | in a row pattern, before a parenthesis |
| MATCH_NUMBER | SQL:2023 | in a row pattern, before a parenthesis |
| RUNNING | SQL:2023 | before FIRST, LAST or a set function and a parenthesis |
| FINAL | none | before FIRST, LAST or a set function and a parenthesis |
| PATTERN | SQL:2023 | in a row pattern |
| DEFINE | SQL:2023 | in a row pattern |
| SUBSET | SQL:2023 | in a row pattern |
| PERMUTE | none | in a row pattern |
| INITIAL | SQL:2023 | in a row pattern |
| SEEK | SQL:2023 | in a row pattern |
| ONE | SQL:2023 | in a row pattern |
| PER | SQL:2023 | in a row pattern |
| SHOW | SQL:2023 | in a row pattern |
| OMIT | SQL:2023 | in a row pattern |
| EMPTY | SQL:2023 | in a row pattern |
| MATCHES | SQL:2023 | in a row pattern |
| UNMATCHED | none | in a row pattern |
| AFTER | none | in a row pattern |
| SKIP | SQL:2023 | in a row pattern |
| PAST | none | in a row pattern |

NEXT, which SQL-92 reserves, is navigation only before a parenthesis,
and begins NEXT VALUE FOR elsewhere. FIRST and LAST are navigation only
before a parenthesis at the start of a value, so NULLS FIRST and FETCH
FIRST keep their meaning.

In a pattern, `?` and `*` are quantifiers, never a parameter or a
product. `??)` is the right bracket trigraph, so a reluctant `?` before a
parenthesis is written `?? )`. A name followed by OVER and a parenthesis
or a window's name is a window row pattern measure.

### Triggers, roles and sequences

| Word | Reserved by | Read only |
|---|---|---|
| TRIGGER | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, GRANT and REVOKE of TRIGGER, and COMMENT ON |
| BEFORE | none | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER, and in ALTER USER after ISSUED |
| AFTER | none | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| INSTEAD | none | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| REFERENCING | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| OLD | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| NEW | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| ROW | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| EACH | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| STATEMENT | none | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| ATOMIC | SQL:2023 | in CREATE TRIGGER, DROP TRIGGER, and GRANT and REVOKE of TRIGGER |
| ROLE | none | in CREATE ROLE, DROP ROLE, SET ROLE, GRANT and REVOKE of roles, GRANTED BY, and COMMENT ON |
| ADMIN | none | in CREATE ROLE, DROP ROLE, SET ROLE, GRANT and REVOKE of roles, and GRANTED BY |
| GRANTED | none | in CREATE ROLE, DROP ROLE, SET ROLE, GRANT and REVOKE of roles, and GRANTED BY |
| NONE | SQL:2023 | in CREATE ROLE, DROP ROLE, SET ROLE, GRANT and REVOKE of roles, and GRANTED BY |
| CURRENT_ROLE | SQL:2023 | standing alone, as the value function |
| SEQUENCE | none | in CREATE, ALTER and DROP SEQUENCE, in GRANT and REVOKE ON SEQUENCE, and in COMMENT ON |
| INCREMENT | none | in CREATE, ALTER and DROP SEQUENCE, and in GRANT and REVOKE ON SEQUENCE |
| MAXVALUE | none | in CREATE, ALTER and DROP SEQUENCE, and in GRANT and REVOKE ON SEQUENCE |
| MINVALUE | none | in CREATE, ALTER and DROP SEQUENCE, and in GRANT and REVOKE ON SEQUENCE |
| RESTART | none | in CREATE, ALTER and DROP SEQUENCE, and in GRANT and REVOKE ON SEQUENCE |
| CYCLE | SQL:2023 | in CREATE, ALTER and DROP SEQUENCE, and in GRANT and REVOKE ON SEQUENCE |
| START | SQL:2023 | in CREATE, ALTER and DROP SEQUENCE, and in GRANT and REVOKE ON SEQUENCE |
| OCCURRENCE | none | after USING in CHAR_LENGTH, POSITION and SUBSTRING, and after a character string type's length |
| CHARACTERS | none | after USING in CHAR_LENGTH, POSITION and SUBSTRING, and after a character string type's length |
| OCTETS | none | after USING in CHAR_LENGTH, POSITION and SUBSTRING, and after a character string type's length |
| FORMAT | none | after a CAST's target |

A column named CURRENT_ROLE is read qualified, as T.CURRENT_ROLE. NEXT,
which SQL-92 reserves, begins NEXT VALUE FOR.

### Columns and statements of data

| Word | Reserved by | Read only |
|---|---|---|
| GENERATED | none | before ALWAYS or BY, in a column's identity or generation and in ALTER COLUMN, and after INCLUDING or EXCLUDING in a LIKE clause |
| ALWAYS | none | in a column's identity or generation, and in ALTER COLUMN |
| EXPRESSION | none | in a column's identity or generation, and in ALTER COLUMN |
| OVERRIDING | none | in the override clause of an INSERT, or of a MERGE's insert |
| SYSTEM | SQL:2023 | in the override clause of an INSERT, or of a MERGE's insert |
| TRUNCATE | SQL:2023 | at the start of a statement, where TABLE follows it |
| RESTART | none | after the table of TRUNCATE TABLE, before IDENTITY |
| MERGE | SQL:2023 | at the start of a statement, where INTO follows it, and in ALTER RANGE, after the range's number |
| MATCHED | none | after WHEN or WHEN NOT, in a MERGE |
| SAVEPOINT | SQL:2023 | at the start of a statement before a savepoint's name, after RELEASE and ROLLBACK TO, and in NEW SAVEPOINT LEVEL and OLD SAVEPOINT LEVEL |
| RELEASE | SQL:2023 | at the start of a statement, where SAVEPOINT follows it |
| CHAIN | none | after AND, in COMMIT and ROLLBACK |
| INCLUDING | none | in a LIKE clause of CREATE TABLE, and in its WITH DATA and WITH NO DATA |
| EXCLUDING | none | in a LIKE clause of CREATE TABLE, and in its WITH DATA and WITH NO DATA |
| DEFAULTS | none | in a LIKE clause of CREATE TABLE, and in its WITH DATA and WITH NO DATA |
| DATA | none | in a LIKE clause of CREATE TABLE, in its WITH DATA and WITH NO DATA, and in SCRIPT DATABASE's WITH DATA |
| NULLS | none | after UNIQUE before DISTINCT or NOT DISTINCT, in a table constraint and the UNIQUE predicate, and after a sort key before FIRST or LAST |
| RECURSIVE | SQL:2023 | after WITH, unless AS or a column list follows it |
| SEARCH | SQL:2023 | in a WITH, after a query of the list |
| CYCLE | SQL:2023 | in a WITH, after a query of the list |
| DEPTH | none | after SEARCH |
| BREADTH | none | after SEARCH |

So a column may be of a domain named GENERATED, a table or a column may
be named TRUNCATE, MERGE, SAVEPOINT or RELEASE, and
`WITH RECURSIVE AS (...)` names a query RECURSIVE.

### Arrays, multisets and types

| Word | Reserved by | Read only |
|---|---|---|
| ARRAY | SQL:2023 | after a data type, and before `[` or a parenthesis where a value is |
| ROW | SQL:2023 | before a parenthesis where a data type or a value is |
| UNNEST | SQL:2023 | before a parenthesis where a table is |
| CARDINALITY | SQL:2023 | before a parenthesis, as a function |
| ARRAY_MAX_CARDINALITY | SQL:2023 | before a parenthesis, as a function |
| TRIM_ARRAY | SQL:2023 | before a parenthesis, as a function |
| ARRAY_AGG | SQL:2023 | before a parenthesis, as a function |
| ORDINALITY | none | after WITH, after the arrays of UNNEST |
| DEGREE | none | as items of a descriptor, as CARDINALITY is too |
| RETURNED_CARDINALITY | none | as items of a descriptor, as CARDINALITY is too |
| KEY_MEMBER | none | as items of a descriptor, as CARDINALITY is too |
| PARAMETER_ORDINAL_POSITION | none | as items of a descriptor, as CARDINALITY is too |
| PARAMETER_SPECIFIC_CATALOG | none | as items of a descriptor, as CARDINALITY is too |
| PARAMETER_SPECIFIC_SCHEMA | none | as items of a descriptor, as CARDINALITY is too |
| PARAMETER_SPECIFIC_NAME | none | as items of a descriptor, as CARDINALITY is too |
| TOP_LEVEL_COUNT | none | as header items of a descriptor |
| KEY_TYPE | none | as header items of a descriptor |
| NESTING | none | after the descriptor of DESCRIBE |
| WITHOUT | SQL:2023 | after the descriptor of DESCRIBE |
| MULTISET | SQL:2023 | after a data type, before `[` or a parenthesis where a value is, and before UNION, EXCEPT or INTERSECT after a value |
| MEMBER | SQL:2023 | after a value, where a predicate is |
| SUBMULTISET | SQL:2023 | after a value, where a predicate is |
| ELEMENT | SQL:2023 | before a parenthesis, as a function |
| COLLECT | SQL:2023 | before a parenthesis, as a function |
| FUSION | SQL:2023 | before a parenthesis, as a function |
| INTERSECTION | SQL:2023 | before a parenthesis, as a function |
| A | none | in IS A SET |
| TYPE | none | in CREATE TYPE, DROP TYPE, GRANT, REVOKE and COMMENT ON |
| FINAL | none | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| INSTANTIABLE | none | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| UNDER | none | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| SOURCE | none | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| REF | SQL:2023 | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| SPECIFIC | SQL:2023 | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| FUNCTION | SQL:2023 | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| ROUTINE | none | in CREATE TYPE, DROP TYPE, GRANT and REVOKE |
| USER_DEFINED_TYPE_CATALOG | none | as items of a descriptor |
| USER_DEFINED_TYPE_SCHEMA | none | as items of a descriptor |
| USER_DEFINED_TYPE_NAME | none | as items of a descriptor |
| USER_DEFINED_TYPE_CODE | none | as items of a descriptor |

SET and TABLE, key words of SQL-92, make a multiset before a parenthesis
where a value is. A column of one of the functions' names is written in
double quotes only before a parenthesis. A function a distinct type's
definition makes may be named by a key word, as one of a NUMERIC source
is, and is then invoked delimited, as `"NUMERIC"(p)`.

### Routines and their statements

| Word | Reserved by | Read only |
|---|---|---|
| FUNCTION | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| RETURNS | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| RETURN | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| SPECIFIC | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| ROUTINE | none | where a routine is defined, called, dropped, granted or revoked |
| DETERMINISTIC | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| READS | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| MODIFIES | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| CONTAINS | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| OUT | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| INOUT | SQL:2023 | where a routine is defined, called, dropped, granted or revoked |
| CALL | SQL:2023 | at the start of a statement |
| PASS | none | in CREATE FUNCTION, of a polymorphic table function |
| THROUGH | none | in CREATE FUNCTION, of a polymorphic table function |
| SEMANTICS | none | in CREATE FUNCTION, of a polymorphic table function |
| PRUNE | none | in CREATE FUNCTION, of a polymorphic table function |
| KEEP | none | in CREATE FUNCTION, of a polymorphic table function |
| EMPTY | SQL:2023 | in CREATE FUNCTION, of a polymorphic table function |
| PRIVATE | none | in CREATE FUNCTION, of a polymorphic table function |
| START | SQL:2023 | in CREATE FUNCTION, of a polymorphic table function |
| FULFILL | none | in CREATE FUNCTION, of a polymorphic table function |
| FINISH | none | in CREATE FUNCTION, of a polymorphic table function |
| COPY | SQL:2023 | in COPY DESCRIPTOR, and in CREATE and DROP DATABASE COPY |
| PTF | SQL:2023 | in COPY DESCRIPTOR |
| ATOMIC | SQL:2023 | in a compound statement, its declarations and FOR |
| CONDITION | SQL:2023 | in a compound statement, its declarations and FOR |
| SENSITIVE | SQL:2023 | in a compound statement, its declarations and FOR |
| ASENSITIVE | SQL:2023 | in a compound statement, its declarations and FOR |
| EXIT | none | in DECLARE HANDLER |
| UNDO | none | in DECLARE HANDLER |
| HANDLER | none | in DECLARE HANDLER |
| SQLEXCEPTION | SQL:2023 | in DECLARE HANDLER |
| SQLWARNING | SQL:2023 | in DECLARE HANDLER |
| IF | none | in IF, in a routine's body or a compound statement |
| ELSEIF | none | in IF, in a routine's body or a compound statement |
| LOOP | none | in LOOP, WHILE, REPEAT and FOR, in a routine's body or a compound statement |
| WHILE | none | in LOOP, WHILE, REPEAT and FOR, in a routine's body or a compound statement |
| DO | none | in LOOP, WHILE, REPEAT and FOR, in a routine's body or a compound statement |
| REPEAT | none | in LOOP, WHILE, REPEAT and FOR, in a routine's body or a compound statement |
| UNTIL | none | in LOOP, WHILE, REPEAT and FOR, in a routine's body or a compound statement |
| LEAVE | none | at the start of a statement, in a routine's body or a compound statement |
| ITERATE | none | at the start of a statement, in a routine's body or a compound statement |
| SIGNAL | none | at the start of a statement, with the names of their items after SET |
| RESIGNAL | none | at the start of a statement, with the names of their items after SET |
| STACKED | none | after GET, in GET DIAGNOSTICS |
| PIPE | none | at the start of PIPE ROW |

PROCEDURE, IN, BEGIN, END, DECLARE, CURSOR, CONTINUE and FOUND are key
words of SQL-92 wherever they stand.

### JSON

| Word | Reserved by | Read only |
|---|---|---|
| JSON_EXISTS | SQL:2023 | before a parenthesis, as the SQL/JSON query operators |
| JSON_VALUE | SQL:2023 | before a parenthesis, as the SQL/JSON query operators |
| JSON_QUERY | SQL:2023 | before a parenthesis, as the SQL/JSON query operators |
| PASSING | none | within the query operators |
| ENCODING | none | within the query operators |
| ERROR | none | within the query operators |
| CONDITIONAL | none | within the query operators |
| UNCONDITIONAL | none | within the query operators |
| WRAPPER | none | within the query operators |
| KEEP | none | within the query operators |
| OMIT | SQL:2023 | within the query operators |
| QUOTES | none | within the query operators |
| STRING | none | within the query operators |
| JSON_OBJECT | SQL:2023 | before a parenthesis, as the constructors |
| JSON_ARRAY | SQL:2023 | before a parenthesis, as the constructors |
| JSON_OBJECTAGG | SQL:2023 | before a parenthesis, as the constructors |
| JSON_ARRAYAGG | SQL:2023 | before a parenthesis, as the constructors |
| ABSENT | SQL:2023 | within the constructors |
| KEYS | none | within the constructors |
| RETURNING | none | within the query operators, and within the constructors unless VALUE, a colon or a comma follows it |
| FORMAT | none | within the query operators and the constructors, and in IS JSON and FORMAT JSON before IS |
| JSON | SQL:2023 | within the query operators and the constructors, and in IS JSON and FORMAT JSON before IS |
| ARRAY | SQL:2023 | within the query operators and the constructors, and after IS JSON as its type |
| OBJECT | none | within the query operators and the constructors, and after IS JSON as its type |
| EMPTY | SQL:2023 | within the query operators |
| SCALAR | none | within the query operators, and after IS JSON as its type |

So `SELECT JSON_VALUE FROM T` names a column, and
`JSON_VALUE(J, 'lax $.a' DEFAULT ERROR ON EMPTY)` gives a column ERROR's
value of no item. `SELECT ID JSON FROM T` still names a column JSON.
The words of an SQL/JSON path, within its literal, are the path
language's. None is reserved, and they are case-sensitive.

### Vectors and hints

| Word | Reserved by | Read only |
|---|---|---|
| VECTOR | none | where a data type is written, and after CREATE or DROP in the statements of vectors |
| INDEX | none | after CREATE, in CREATE VECTOR INDEX and CREATE HYBRID VECTOR INDEX |
| HYBRID | none | after CREATE, in CREATE VECTOR INDEX and CREATE HYBRID VECTOR INDEX |
| PIPELINE | none | after VECTOR, in CREATE and DROP VECTOR PIPELINE, VECTOR DISTANCE FUNCTION and COMMENT ON |
| DISTANCE | none | after VECTOR, in CREATE and DROP VECTOR PIPELINE and VECTOR DISTANCE FUNCTION |
| EMBEDDING | none | after CREATE, ALTER or DROP, in the statements of embedding models, and in COMMENT ON |
| MODEL | none | after CREATE, ALTER or DROP, in the statements of embedding models, and in COMMENT ON |
| APPROX | none | after FETCH |
| APPROXIMATE | none | after FETCH |
| EXACT | none | after FETCH |
| TARGET | none | after WITH, at the end of a fetch first clause |
| ACCURACY | none | after WITH, at the end of a fetch first clause |
| PARAMETERS | none | after WITH, at the end of a fetch first clause |
| EFSEARCH | none | after WITH, at the end of a fetch first clause |
| NEIGHBOR | none | after WITH, at the end of a fetch first clause |
| PARTITION | SQL:2023 | after WITH, at the end of a fetch first clause |
| PROBES | none | after WITH, at the end of a fetch first clause |
| SEARCH_LIST | none | after WITH, at the end of a fetch first clause |
| BEAM_WIDTH | none | after WITH, at the end of a fetch first clause |
| HINT | none | after a fetch first clause, with the vector hints |
| FROM_VECTOR | none | before a parenthesis, as a function |
| VECTOR_SEARCH | none | before a parenthesis, as a function |
| HYBRID_SEARCH | none | before a parenthesis, as a function |
| CHUNK_TEXT | none | before a parenthesis, as a function |
| VECTOR_CHUNKS | none | before a parenthesis, as a function |
| AI_GENERATE_CHUNKS | none | before a parenthesis, as a function |
| FLOAT64 | none | in CREATE VECTOR DISTANCE FUNCTION |
| PROPERTIES | none | in CREATE VECTOR DISTANCE FUNCTION |
| VALID | none | in CREATE VECTOR DISTANCE FUNCTION |
| FORMATS | none | in CREATE VECTOR DISTANCE FUNCTION |
| SOURCE | none | in CREATE VECTOR PIPELINE |
| CHUNK | none | in CREATE VECTOR PIPELINE |
| EMBED | none | in CREATE VECTOR PIPELINE |
| MODE | none | in CREATE VECTOR PIPELINE |
| FILE | none | in CREATE EMBEDDING MODEL |
| BLOB | SQL:2023 | in CREATE EMBEDDING MODEL |

The words within those statements and functions, as METRIC, QUANTIZER,
FUSION or RETURNING, are read only there, so a column may be named any
of them. A `/*+ ... */` comment that begins a statement holds hints,
whose words are read only there
([Lexical Elements](../sql/01-lexical.md#comments)).

## Standard

The reserved and non-reserved words are those of ISO/IEC 9075:1992 §5.2.
The words SQL:2023 adds are those of ISO/IEC 9075-2:2023 §5.2.
