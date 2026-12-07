# Lexical Elements

[Contents](README.md)

## Characters

SQL text is Unicode. Its characters are those of the one character set,
SQL_TEXT, which holds every Unicode character. A character string holds
any of them. A line ends with a newline, `\n` or `\r\n`.

Key words, operators and punctuation are written in the characters of
ASCII. Identifiers and string literals may hold any character.

## Tokens and separators

SQL text is a sequence of tokens, which are key words, identifiers,
literals, operators and punctuation. A separator, one or more spaces,
newlines or comments, goes between two tokens that would otherwise run
together. So a key word, an identifier or a number is followed by a
separator or by a delimiter, as `(`, `,`, `'` or an operator.

A tab is not a separator, as SQL-92's separators are the space character,
newlines and comments alone.

```sql
VALUES	1;
VALUES 1abc;
VALUES 1 @;
```

```
turborel: SQLCODE -101 (SQLSTATE 42000): "VALUES" must be followed by a <delimiter token> or a <separator>, not '\t' [X3.135-1986 §5.3 SR2] (at character 6)
turborel: SQLCODE -101 (SQLSTATE 42000): "1" must be followed by a <delimiter token> or a <separator>, not 'a' [X3.135-1986 §5.3 SR2] (at character 8)
turborel: SQLCODE -101 (SQLSTATE 42000): character '@' cannot start a <token> [X3.135-1986 §5.3 Format] (at character 9)
```

The operators and delimiters are `( ) , . ; ' " + - * / = < > <= >= <>
|| ?` and `:`. Not equal is written `<>`, as `!=` is not SQL. The distance
operators of vectors, `<-> <=> <#> <+> <~> <%>`, are delimiters too
([Vectors](14-vectors.md#distances)).

## Identifiers

An identifier names a table, a column, a schema or another object.

A regular identifier is a letter, then letters, digits and
underscores, at most 128 of them. It is taken in upper case, whatever
case it is written in, so `staff`, `Staff` and `STAFF` are one name,
STAFF. A key word is not a regular identifier.

A delimited identifier is written in double quotes, a double quote
in it written twice. It is taken as written, its case kept, and may be
a key word or hold any character, as `"select"` and `"Mixed Case"`. A
delimited identifier of upper case letters, digits and underscores is
the regular one, so `"STAFF"` is STAFF.

```sql
CREATE TABLE "select" ("Mixed Case" INTEGER, abc INTEGER);
SELECT COLUMN_NAME FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_NAME = 'select' ORDER BY 1;
CREATE TABLE value (K INTEGER);
```

```
OK
 COLUMN_NAME
--------------------------------------------------------------
 ABC
 Mixed Case
(2 rows)
turborel: SQLCODE -102 (SQLSTATE 42000): expected an <identifier>, found VALUE (at character 13)
```

A name of an object in a schema may be qualified by the schema's,
`ANN.STAFF`, and a schema's by the catalog's. A column's may be
qualified by its table's, or a correlation name's, `S.NAME`
([Names and Qualification](03-names.md)).

## Literals

| Literal | Written | Of type |
|---|---|---|
| Character string | `'it''s'`, `''` | CHARACTER of its length |
| National character string | `N'text'` | CHARACTER of its length |
| Unicode character string | `U&'two\000Alines'`, `U&'a!0041' UESCAPE '!'` | CHARACTER of its length |
| Binary string | `X'1F'`, `X'0A 0B'` | BINARY of its octets, two hexits each |
| Exact number | `42`, `-3.75`, `.5`, `5.`, `1_000_000` | NUMERIC of its digits |
| Approximate number | `1.5E3`, `-2E-1` | FLOAT(53), of DOUBLE PRECISION's precision |
| Boolean | `TRUE`, `FALSE`, `UNKNOWN` | BOOLEAN, UNKNOWN its null |
| Date | `DATE '2026-10-28'` | DATE |
| Time | `TIME '13:45:30.25'`, `TIME '13:45:30+02:00'` | TIME of its fraction's digits |
| Timestamp | `TIMESTAMP '2026-10-28 13:45:30'` | TIMESTAMP of its fraction's digits |
| Interval | `INTERVAL '1-6' YEAR TO MONTH`, `INTERVAL -'3' DAY` | INTERVAL of its qualifier |

A quote in a character string is written twice. A string may be written
in parts, each quoted, separated by a separator holding a newline, and
the parts are one string. A character string may begin with an introducer
naming its character set, `_SQL_TEXT'text'`, of SQL_TEXT alone. A
Unicode character string writes a character by its code point, a
backslash and four hexits or a backslash, a plus sign and six, and a
backslash by two. UESCAPE names another escape character, not a hexit,
a plus sign, a quote or a space. So a string that holds a line break,
which no quoted part holds, is written `U&'a\000Ab'`, as SCRIPT DATABASE
writes one. A binary string holds an even number of hexits, spaces
among them passed over, and may be written in parts as a character
string may. The
letters X, N, U and E may be written in either case. There is no bit
string literal, as SQL:2023 has none, so SQL-92's `B'1010'` is not
read.

An exact number holds at most 38 digits, and an approximate number is
within the range of DOUBLE PRECISION. A literal of more digits, or
beyond that range, is one no type holds, so it breaks a Syntax Rule
(SQLSTATE 42000, SQLCODE -103), as written in a statement run or one
prepared [ISO/IEC 9075-2:2023 §5.3 SR29, SR30]. One too near zero for
DOUBLE PRECISION is zero. Text of such a number cast, or given as a
parameter, is a value, so it is out of range of an exact type (SQLSTATE
22003), read exactly and never as the approximate number nearest it, and
cast to DOUBLE PRECISION is the number, if within its range. A
datetime literal is a valid date or time.

```sql
VALUES ('ab'
  'cd', 'it''s', '', N'n', X'1F', x'0a 0b'
  'FF', 1.5E3, .5, 5.);
VALUES 'ab' 'cd';
VALUES 99999999999999999999999999999999999999;
VALUES 999999999999999999999999999999999999999;
VALUES 1E400;
VALUES CAST('999999999999999999999999999999999999999' AS DECIMAL(38));
VALUES TIME '25:00:00';
```

```
      |      |  |   |    |        |                          |     |
------+------+--+---+----+--------+--------------------------+-----+-----
 abcd | it's |  | n | 1F | 0A0BFF |                    1.5E3 | 0.5 |   5
(1 row)
turborel: SQLCODE -102 (SQLSTATE 42000): expected end of statement, found 'cd' (at character 12)

------------------------------------------
   99999999999999999999999999999999999999
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): no exact type holds 999999999999999999999999999999999999999, of 39 digits; the maximum precision is 38 [ISO/IEC 9075-2:2023 §5.3 SR29] (at character 7)
turborel: SQLCODE -103 (SQLSTATE 42000): 1E400 is outside the range of this implementation's approximate numbers [ISO/IEC 9075-2:2023 §5.3 SR30] (at character 7)
turborel: SQLCODE -301 (SQLSTATE 22003): '999999999999999999999999999999999999999' has more whole digits than an exact number holds [ISO/IEC 9075-2:2023 §6.13 GR8b ii, GR8a ii]
turborel: SQLCODE -103 (SQLSTATE 42000): TIME '25:00:00' is no valid <datetime literal> [ISO/IEC 9075:1992 §5.3 SR21, SR22; ISO/IEC 9075-2:2023 §5.3 SR43] (at character 7)
```

The parts of `'ab' 'cd'` on one line are two strings, not one.

A number may hold an underscore between two of its digits, in its whole
part, its fraction or its exponent, to group them. It is the same number
without them, and they count toward no limit. One anywhere else, first,
last, beside a period or another underscore, is refused. CAST reads a
string's number the same way, but a datetime's or an interval's string
holds no underscore.

```sql
VALUES (1_000_000, 3.141_592, 6.022_140_76E23, CAST('1_000' AS INTEGER));
VALUES 1__000;
```

```
           |           |                          |
-----------+-----------+--------------------------+--------------
   1000000 |  3.141592 |            6.02214076E23 |         1000
(1 row)
turborel: SQLCODE -101 (SQLSTATE 42000): "1" must be followed by a <delimiter token> or a <separator>, not '_' [X3.135-1986 §5.3 SR2] (at character 8)
```

## Comments

A comment begins with two minus signs and runs to the end of the line.

```sql
SELECT SCHEMA_NAME   -- the name alone
  FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'ANN';
```

```
 SCHEMA_NAME
--------------------------------------------------------------
 ANN
(1 row)
```

```
 NAME
------
 Ada
(1 row)
```

A comment is a separator. It needs the newline that ends it, and the
command-line client ends one that the end of its input cuts short.

A bracketed comment, of SQL:2023's Feature T351, begins with `/*` and
ends with `*/`, across lines if need be. One begun within it is nested
and ends first, so a comment may hold one. A statement whose comment is
not ended is refused (SQLSTATE 42000, SQLCODE -101).

```sql
VALUES (1 /* one /* nested */ still the comment */ + 2);
```

```

------
    3
(1 row)
```

A bracketed comment that begins a statement and whose text begins with
`+` is a hint, a request of how the statement is run. A hint
not known is a comment alone. Hints are also written in clauses of their
own, HINT ( ... ) after FETCH APPROX
([Query Expressions](06-queries.md#fetch-approx-and-fetch-exact-extension))
and OPTIONS ( ... ) of GRAPH_TABLE
([Property Graphs](21-property-graphs.md)). The comment hint
`/*+ VECTOR_WAIT_FRESH */` waits for the embeddings the vector pipelines
still owe for changes already committed, so the statement reads them
([CREATE VECTOR PIPELINE](statements/create-vector-pipeline.md)).

## Key words

The key words are SQL-92's reserved words, in any case, so `select` is
SELECT. None is an identifier, so a column named as one, VALUE or
POSITION, is written delimited, `"VALUE"`. Every other word is an
identifier, and a key word only where a statement writes it. That holds
of SQL-92's non-reserved words that Turborel reads, as SERIALIZABLE and
COMMITTED, of the words of later standards, as BOOLEAN, BIGINT, DECFLOAT,
EVERY, GREATEST and the names of functions such as LPAD and JSON_VALUE,
and of the words of Turborel's extensions, as INDEX, PASSWORD, DATABASE
and OWNER. A column may be named by any of them.

`SET DATABASE` followed by a setting's name is
[SET DATABASE](statements/set-database.md). Otherwise, as in
`SET DATABASE = 1`, DATABASE is the name of the setting
[SET](statements/set-setting.md) sets.
[Appendix B: Key Words](../appendix/b-key-words.md) lists them all, and
where each [non-reserved word](../appendix/b-key-words.md#non-reserved-words)
is read.

## Standard

ISO/IEC 9075:1992 §5.1 to §5.3 and X3.135-1986 §5.1 to §5.3.
Underscores, binary string literals and boolean literals are ISO/IEC
9075-2:2023 §5.3. What is implemented is in
[CONFORMANCE.md](../../CONFORMANCE.md#lexical-elements-and-errors).

## See also

- [Data Types](02-data-types.md)
- [Names and Qualification](03-names.md)
- [Appendix B: Key Words](../appendix/b-key-words.md)
- [The turborel Command](../client/01-turborel.md)
