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
of a database made under SQL-92 may be named any of them. The sections
below say where the words of each area are read, and how a name that is
one of them is written where it would be read as a key word. The words
of property graphs, XML, full-text search and spatial data are read only
in their own statements and functions, as their chapters of the
[SQL Reference Manual](../sql/README.md) give them, and are not listed
here.

### Turborel's statements

These words of Turborel's extensions are key words only in their
statements.

- INDEX, of CREATE, ALTER and DROP INDEX
- PASSWORD, of CREATE and ALTER USER
- DATABASE, of SET DATABASE and ALTER DATABASE
- OWNER, of ALTER DATABASE
- CANCEL, of CANCEL CONNECTION, only where CONNECTION follows it at the
  start of a statement
- RESEAL, of ALTER TABLE

DATABASE begins SET DATABASE only when a setting's name follows it. In
`SET DATABASE = 1` it is the name of the setting SET sets.

The words of backups are BACKUP, INCREMENTAL, LABEL, RESTORE, POINT,
RESCAN and TARGET. They are key words only where those statements read
them. BACKUP DATABASE and RESCAN BACKUP begin a statement, and RESTORE
POINT follows CREATE ([BACKUP DATABASE](../sql/statements/backup-database.md)).

### Data types and functions of SQL:2023

SQL:2023 reserves these words, which SQL-92 does not.

ABSENT · ANY_VALUE · BEGIN_FRAME · BEGIN_PARTITION · BIGINT · BINARY · BOOLEAN · BTRIM · CONDITION · CUBE · CUME_DIST · CURRENT_ROW · CYCLE · DECFLOAT · DENSE_RANK · END_FRAME · END_PARTITION · EVERY · FILTER · FIRST_VALUE · FRAME_ROW · GREATEST · GROUPING · GROUPS · JSON_ARRAY · JSON_ARRAYAGG · JSON_EXISTS · JSON_OBJECT · JSON_OBJECTAGG · JSON_QUERY · JSON_VALUE · LAG · LAST_VALUE · LEAD · LEAST · LIKE_REGEX · LISTAGG · LPAD · LTRIM · NTH_VALUE · NTILE · OCCURRENCES_REGEX · OVER · PARTITION · PERCENTILE_CONT · PERCENTILE_DISC · PERCENT_RANK · POSITION_REGEX · RANGE · RANK · ROLLUP · ROW_NUMBER · RPAD · RTRIM · START · SUBSTRING_REGEX · TRANSLATE_REGEX · VALUE_OF · VARBINARY · WIDTH_BUCKET · WINDOW · WITHIN

They stay identifiers here, and key words only where they are read.

BIGINT, BINARY, BOOLEAN, DECFLOAT and VARBINARY are data types where a
data type is written. So a domain cannot be named BINARY, BOOLEAN or
VARBINARY, and one named BIGINT or DECFLOAT is never the type a column
of that type is.

BTRIM, EVERY, GREATEST, LEAST, LPAD, LTRIM, PERCENTILE_CONT,
PERCENTILE_DISC, RPAD, RTRIM and WIDTH_BUCKET are functions before a
parenthesis. A table's column of one of those names is written in double
quotes, as `"LPAD"`, only where a parenthesis follows it.

LIKE_REGEX is a predicate after a value. FLAG, which SQL:2023 does not
reserve, is read only after its pattern, so
`LIKE_REGEX LIKE_REGEX 'a' FLAG FLAG` compares two columns of those
names. OCCURRENCES_REGEX, POSITION_REGEX, SUBSTRING_REGEX and
TRANSLATE_REGEX are functions before a parenthesis, as the trims are.
Within POSITION_REGEX, START and AFTER are words unless IN or FLAG
follows, so `POSITION_REGEX(START IN S)` searches S for the value of a
column START.

PARTITION is read only where BY follows it after an operand of a join,
so `FROM T PARTITION` still names T PARTITION. In CREATE TABLE it is
read before BY or OF, and in ALTER TABLE after ATTACH or DETACH, words
read only there *(extension)*.

In a GROUP BY, ROLLUP and CUBE are read only before a parenthesis, and
GROUPING only before SETS, which SQL:2023 does not reserve. GROUPING is
the grouping operation before a parenthesis in a value, so
`GROUP BY ROLLUP, CUBE` groups by two columns of those names.

ANY_VALUE and LISTAGG are set functions only before a parenthesis.
WITHIN is read only before GROUP after LISTAGG's arguments, and OVERFLOW,
which SQL:2023 does not reserve, only after ON there. So
`SELECT LISTAGG, WITHIN FROM T` names two columns.

CONDITION is read only in GET DIAGNOSTICS, where no = follows it, so a
parameter named CONDITION is still a target there.

### Windows

OVER is read only after a function's closing parenthesis, where a
parenthesis or a window's name follows it. So `SELECT COUNT(*) OVER FROM T`
names the count OVER. FILTER is read only after a set function's closing
parenthesis, where a parenthesis and WHERE follow it, so
`SELECT COUNT(*) FILTER FROM T` names the count FILTER.

ROW_NUMBER, RANK, DENSE_RANK, PERCENT_RANK and CUME_DIST are window
functions only where `( ) OVER` follows. The four other than ROW_NUMBER
are hypothetical set functions only where values between parentheses are
followed by WITHIN GROUP, so a function registered as RANK stays
callable.

NTILE, LEAD, LAG, FIRST_VALUE, LAST_VALUE and NTH_VALUE are window
functions only where OVER follows the closing parenthesis of their
arguments, perhaps after FROM FIRST or FROM LAST and RESPECT NULLS or
IGNORE NULLS. RESPECT and IGNORE, which neither SQL-92 nor SQL:2023
reserves, are read only there.

In a window, PARTITION is read only before BY too. WINDOW begins the
WINDOW clause only where a name and AS follow it, after the table
expression's other clauses.

RANGE and GROUPS begin a frame only where ROWS, which SQL-92 reserves,
may. PRECEDING, FOLLOWING, UNBOUNDED, EXCLUDE, TIES and OTHERS, which
SQL:2023 does not reserve, are read only in a frame. A column may be
named any of them but ROWS.

ROW_NUMBER is a nested window function only where one row marker alone
is between its parentheses. VALUE_OF is one only where AT and a row
marker are among its arguments, outside any parentheses within them. The
six row markers are read only there, so each names a column elsewhere,
and a function registered as VALUE_OF stays callable. Within VALUE_OF's
value, AT is a time zone's only before LOCAL or TIME.

### Row patterns

MATCH_RECOGNIZE, MEASURES, PATTERN, DEFINE, SUBSET, PERMUTE, PREV,
CLASSIFIER, MATCH_NUMBER, RUNNING, FINAL, INITIAL, SEEK, ONE, PER, SHOW,
OMIT, EMPTY, MATCHES, UNMATCHED, AFTER, SKIP and PAST are identifiers,
read only in a row pattern. SQL:2023 reserves some of them, and SQL-92
none.

- MATCH_RECOGNIZE is read only after a table, so it is never taken for
  a correlation name.
- MEASURES begins a window's measures unless `)`, ORDER, PARTITION,
  ROWS, RANGE or GROUPS follows it, where it names a window.
- PREV, CLASSIFIER and MATCH_NUMBER are read only before a parenthesis,
  so a column of one of those names stays a column.
- NEXT is navigation only before a parenthesis, and begins NEXT VALUE
  FOR elsewhere.
- FIRST and LAST are navigation only before a parenthesis at the start
  of a value, so NULLS FIRST and FETCH FIRST keep their meaning.
- RUNNING and FINAL are read only before FIRST, LAST or a set function
  and a parenthesis.

In a pattern, `?` and `*` are quantifiers, never a parameter or a
product. `??)` is the right bracket trigraph, so a reluctant `?` before a
parenthesis is written `?? )`. A name followed by OVER and a parenthesis
or a window's name is a window row pattern measure.

### Triggers, roles and sequences

TRIGGER, BEFORE, AFTER, INSTEAD, REFERENCING, OLD, NEW, ROW, EACH,
STATEMENT and ATOMIC, which SQL-92 does not reserve, are identifiers.
They are key words only where CREATE TRIGGER, DROP TRIGGER, and GRANT
and REVOKE of TRIGGER write them, and where another statement above
does. A table or column may be named any of them.

ROLE, ADMIN, GRANTED and NONE, which SQL-92 does not reserve, are
identifiers. They are key words only where CREATE ROLE, DROP ROLE, SET
ROLE, and GRANT and REVOKE of roles and GRANTED BY write them.
CURRENT_ROLE is an identifier too, read as the value function where it
stands alone. A column named CURRENT_ROLE is read qualified, as
T.CURRENT_ROLE.

SEQUENCE, INCREMENT, MAXVALUE, MINVALUE and RESTART, which SQL:2023 does
not reserve, and CYCLE and START, are key words only in CREATE, ALTER and
DROP SEQUENCE and in GRANT and REVOKE ON SEQUENCE. So a table may have
columns of those names. NEXT, which SQL-92 reserves, begins NEXT VALUE
FOR.

OCCURRENCE, CHARACTERS and OCTETS are read only where those functions
take them, after USING in CHAR_LENGTH, POSITION and SUBSTRING, and after
a character string type's length. FORMAT, which SQL:2023 does not
reserve either, is read only after a CAST's target.

### Columns and statements of data

GENERATED, ALWAYS, EXPRESSION and OVERRIDING, which SQL:2023 does not
reserve, and SYSTEM, which it does, are key words only in a column's
identity or generation, in ALTER COLUMN and in an INSERT's override
clause. GENERATED begins a column's identity or generation only where
ALWAYS or BY follows it, so a column may be of a domain named GENERATED.

TRUNCATE, which SQL:2023 reserves and SQL-92 does not, begins TRUNCATE
TABLE only where TABLE follows it at the start of a statement. So a
table or a column may be named TRUNCATE. RESTART is read after its
table's name too, before IDENTITY.

MERGE, which SQL:2023 reserves and SQL-92 does not, begins MERGE only
where INTO follows it at the start of a statement. So a table or a column
may be named MERGE. MATCHED, which SQL:2023 does not reserve, is read
only after WHEN or WHEN NOT in a MERGE, and OVERRIDING in its insert as
in an INSERT's.

SAVEPOINT and RELEASE, which SQL:2023 reserves and SQL-92 does not,
begin a savepoint statement only at the start of a statement, where a
savepoint's name follows SAVEPOINT or SAVEPOINT follows RELEASE. So a
table or a column may be named either. SAVEPOINT is read after ROLLBACK
TO too, and in NEW SAVEPOINT LEVEL and OLD SAVEPOINT LEVEL. CHAIN, which
SQL:2023 does not reserve, is read only after AND in COMMIT and
ROLLBACK.

INCLUDING, EXCLUDING, DEFAULTS and DATA, which SQL:2023 does not reserve,
are key words only in a LIKE clause of CREATE TABLE and in its WITH DATA
and WITH NO DATA. GENERATED is read there too, after INCLUDING or
EXCLUDING.

NULLS, which SQL:2023 does not reserve either, is a key word only in two
places. One is after UNIQUE, in a table constraint and in the UNIQUE
predicate, where NULLS DISTINCT or NULLS NOT DISTINCT follows. The other
is after a sort key, where NULLS FIRST or NULLS LAST follows. A column
may be named NULLS.

RECURSIVE, SEARCH and CYCLE, which SQL:2023 reserves and SQL-92 does not,
are key words only in a WITH. RECURSIVE is one after WITH unless AS or a
column list follows it, so `WITH RECURSIVE AS (...)` names a query
RECURSIVE. SEARCH and CYCLE are read after a query of the list, and
DEPTH and BREADTH after SEARCH. A column may be named any of them.

### Arrays, multisets and types

ARRAY, ROW, UNNEST, CARDINALITY, ARRAY_MAX_CARDINALITY, TRIM_ARRAY and
ARRAY_AGG, which SQL:2023 reserves and SQL-92 does not, are identifiers
too, key words only where they are read.

- ARRAY is one after a data type, and before `[` or a parenthesis where
  a value is.
- ROW is one before a parenthesis where a data type or a value is.
- UNNEST is one before a parenthesis where a table is.
- The four functions are ones before a parenthesis, so a column of one
  of those names is written in double quotes only there.

ORDINALITY, which SQL:2023 does not reserve, is read only after WITH,
after UNNEST's arrays. Of the descriptor items, DEGREE, CARDINALITY,
RETURNED_CARDINALITY, KEY_MEMBER, PARAMETER_ORDINAL_POSITION and the
three PARAMETER_SPECIFIC fields are read only as items. TOP_LEVEL_COUNT
and KEY_TYPE are read only as header items, and NESTING and WITHOUT only
after DESCRIBE's descriptor.

MULTISET, MEMBER, SUBMULTISET, ELEMENT, COLLECT, FUSION and
INTERSECTION, which SQL:2023 reserves and SQL-92 does not, are
identifiers too.

- MULTISET is a key word after a data type, before `[` or a parenthesis
  where a value is, and before UNION, EXCEPT or INTERSECT after a value.
- MEMBER and SUBMULTISET are key words after a value where a predicate
  is.
- The four functions are key words before a parenthesis.

SET and TABLE, key words of SQL-92, make a multiset before a parenthesis
where a value is, and A is read only in IS A SET.

TYPE, FINAL, INSTANTIABLE, UNDER, SOURCE, REF, SPECIFIC, FUNCTION and
ROUTINE, which SQL-92 does not reserve, are key words only in CREATE
TYPE, DROP TYPE, GRANT and REVOKE, so a column may be named TYPE. A
function a distinct type's definition makes may be named by a key word,
as one of a NUMERIC source is, and is then invoked delimited, as
`"NUMERIC"(p)`. Of the descriptor items, USER_DEFINED_TYPE_CATALOG,
USER_DEFINED_TYPE_SCHEMA, USER_DEFINED_TYPE_NAME and
USER_DEFINED_TYPE_CODE are read only as items.

### Routines

FUNCTION, RETURNS, RETURN, CALL, SPECIFIC, ROUTINE, DETERMINISTIC, READS,
MODIFIES, CONTAINS, OUT and INOUT, which SQL-92 does not reserve, are
read as words where a routine is defined, called, dropped, granted or
revoked. So a table or column may still be named by one. PROCEDURE and
IN are SQL-92 key words.

### JSON

JSON_EXISTS, JSON_VALUE and JSON_QUERY are the SQL/JSON query operators
only before a parenthesis, so `SELECT JSON_VALUE FROM T` names a column.
Within them PASSING, RETURNING, FORMAT, JSON, ENCODING, ERROR, EMPTY,
ARRAY, OBJECT, WITHOUT, CONDITIONAL, UNCONDITIONAL, WRAPPER, KEEP, OMIT,
QUOTES, SCALAR and STRING are read only where the operators take them.
So `JSON_VALUE(J, 'lax $.a' DEFAULT ERROR ON EMPTY)` gives a column
ERROR's value of no item. The words of an SQL/JSON path, within its
literal, are the path language's. None is reserved, and they are
case-sensitive.

JSON_OBJECT, JSON_ARRAY, JSON_OBJECTAGG and JSON_ARRAYAGG are functions
only before a parenthesis too. Within them ABSENT, which SQL:2023
reserves, and KEYS, ARRAY, OBJECT, FORMAT, JSON and RETURNING are read
only where the constructors take them. RETURNING is the output clause's
unless VALUE, a colon or a comma follows it, so a column RETURNING may
be a member's name. In a predicate, IS [NOT] JSON and FORMAT JSON before
IS are IS JSON, and VALUE, ARRAY, OBJECT and SCALAR after it are its
type. So `SELECT ID JSON FROM T` still names a column JSON.

### Vectors and hints

The words of vectors, none reserved, are identifiers too. They are key
words only where they are read, as this table shows.

| Words | Read only |
|---|---|
| VECTOR | where a data type is written, and after CREATE or DROP in the statements below |
| VECTOR INDEX, HYBRID VECTOR INDEX | after CREATE |
| VECTOR PIPELINE, VECTOR DISTANCE FUNCTION | after CREATE or DROP |
| EMBEDDING MODEL | after CREATE, ALTER or DROP |
| APPROX, APPROXIMATE, EXACT | after FETCH |
| TARGET, ACCURACY, PARAMETERS, EFSEARCH, NEIGHBOR, PARTITION, PROBES, SEARCH_LIST, BEAM_WIDTH | after WITH, at the end of a fetch first clause |
| HINT and the vector hints | after a fetch first clause |
| FROM_VECTOR, VECTOR_SEARCH, HYBRID_SEARCH, CHUNK_TEXT, VECTOR_CHUNKS, AI_GENERATE_CHUNKS | before a parenthesis |

The words within those statements and functions, as METRIC, QUANTIZER,
FUSION or RETURNING, are read only there, so a column may be named any
of them. A `/*+ ... */` comment that begins a statement holds hints,
whose words are read only there
([Lexical Elements](../sql/01-lexical.md#comments)).

## Standard

The reserved and non-reserved words are those of ISO/IEC 9075:1992 §5.2.
The words SQL:2023 adds are those of ISO/IEC 9075-2:2023 §5.2.
