# XQuery

[Contents](README.md)

XMLQUERY, XMLEXISTS and XMLTABLE evaluate a query of XQuery 1.0 over XML
values and SQL values passed to it, as SQL/XML (ISO/IEC 9075-14:2006
draft) defines them. The query is written in a character string
literal, and its language is that of the W3C Candidate Recommendation
of 3 November 2005. A query validates nodes by the XML Schemas
registered, imports them by their namespaces, and imports XQuery
library modules registered in the database. The values a query reads
and makes are those of [XML Values](19-xml.md).

The examples on this page are run in order, by the user ANN, in its
schema, after those of [XML Values](19-xml.md).

## Syntax

```
XMLQUERY ( <XQuery expression>
           [ PASSING { BY REF | BY VALUE } <argument> [ , <argument> ]... ]
           [ RETURNING { CONTENT | SEQUENCE } [ BY REF | BY VALUE ] ]
           { NULL | EMPTY } ON EMPTY )
XMLEXISTS ( <XQuery expression> [ PASSING { BY REF | BY VALUE } <argument> [ , ... ] ] )
XMLTABLE ( [ XMLNAMESPACES ( ... ) , ] <row pattern>
           [ PASSING { BY REF | BY VALUE } <argument> [ , ... ] ]
           COLUMNS <column> [ , <column> ]... ) [ AS ] <correlation name> [ ( <column name list> ) ]

<argument> ::= <value expression> [ AS <identifier> ] [ BY REF | BY VALUE ]
<column>   ::= <column name> FOR ORDINALITY
             | <column name> <data type> [ BY REF | BY VALUE ] [ DEFAULT <default option> ] [ PATH <column pattern> ]
```

The XQuery expression, the row pattern and each column pattern are
character string literals. The expression is parsed and analyzed as the
statement is prepared, so a syntax error or a name it does not know
fails then. Every error the query raises, as it is analyzed or
evaluated, is SQLSTATE 10000, XQuery error, its message naming the
error's code, such as `err:XPST0008`.

## Arguments

An argument with no name is the context item, `.`, of which there is at
most one. One with a name is a variable, `$name`. A regular identifier is
upper case, so `AS n` is `$N`, and a delimited one, `AS "n"`, keeps its
case. An XML value is passed BY REF, its nodes themselves, or BY VALUE,
a copy. The mechanism after PASSING applies to every argument that
writes none. Another value is cast to XML(SEQUENCE) as XMLCAST casts it,
and writes no mechanism. A null context item makes the result null, and
a null variable is the empty sequence. A context item of more than one
item fails with SQLSTATE 2200V.

The XMLNAMESPACES declarations in scope, of an XMLELEMENT, XMLFOREST or
XMLTABLE around the query, or of the query, statement or definition it
is in ([XML options](19-xml.md#xml-options-of-a-scope)), are the query's
namespaces too, beside `xml`, `xs`, `xsi`, `fn`, `xdt`, `local` and
`sqlxml`.

## XMLQUERY

XMLQUERY gives the query's value. RETURNING SEQUENCE gives it as it is,
of XML(SEQUENCE), BY REF or a copy BY VALUE. It needs a mechanism, its
own or the one after PASSING. RETURNING CONTENT, the default, gives a
document node of it, as XMLDOCUMENT does, of XML(CONTENT(UNTYPED)). NULL
ON EMPTY makes the empty sequence null, and EMPTY ON EMPTY keeps it.

```sql
CREATE TABLE ORDERS2 (ID INTEGER, DOC XML);
INSERT INTO ORDERS2 VALUES (1, XMLPARSE(DOCUMENT '<order><item price="10">pen</item><item price="25">ink</item></order>' STRIP WHITESPACE)), (2, XMLPARSE(DOCUMENT '<order><item price="5">cap</item></order>' STRIP WHITESPACE));
SELECT ID, XMLSERIALIZE(XMLQUERY('<total items="{count(//item)}">{//item[last()]/text()}</total>' PASSING BY REF DOC NULL ON EMPTY) AS VARCHAR(60)) FROM ORDERS2 ORDER BY ID;
SELECT ID, XMLCAST(XMLQUERY('(for $i in //item where $i/@price > $min return string($i))[last()]' PASSING BY VALUE DOC, 8 AS "min" RETURNING SEQUENCE NULL ON EMPTY) AS VARCHAR(20)) FROM ORDERS2 ORDER BY ID;
SELECT XMLQUERY('$x div 0' PASSING BY REF 1 AS "x" EMPTY ON EMPTY) FROM ORDERS2;
```

```
OK
OK
           ID |
--------------+--------------------------------------------------------------
            1 | <total items="2">ink</total>
            2 | <total items="1">cap</total>
(2 rows)
           ID |
--------------+----------------------
            1 | ink
            2 | NULL
(2 rows)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:FOAR0001: a divisor is zero [XQueryFO §6.2.4] [ISO/IEC 9075-14:2006 draft §6.18 GR3]
```

## XMLEXISTS

XMLEXISTS is true if the query's value is not the empty sequence, false
if it is, and unknown if the context item passed is null. It is a
predicate, and a boolean value.

```sql
SELECT ID FROM ORDERS2 WHERE XMLEXISTS('//item[. = $name]' PASSING BY REF DOC, 'ink' AS "name");
SELECT ID, XMLEXISTS('/order[count(item) > 1]' PASSING BY REF DOC) FROM ORDERS2 ORDER BY ID;
```

```
           ID
--------------
            1
(1 row)
           ID |
--------------+-------
            1 | TRUE
            2 | FALSE
(2 rows)
```

## XMLTABLE

XMLTABLE is a table of FROM. It may refer to the columns of the tables
before it, as a lateral derived table does. Each item of its row
pattern's value is a row. FOR ORDINALITY numbers the rows from 1. A
regular column's pattern, PATH or the column's name, is evaluated with
the row's item as the context item. Of the empty sequence its value is
the column's DEFAULT, or null. Otherwise it is cast to the column's
type, in one of these ways:

- of XML(SEQUENCE), the value as it is, passed by the column's
  mechanism or the one after PASSING
- of another XML type, a document node of it, copied
- of another type, XMLCAST of a document node of it

An attribute cannot be made a document node, so a column of an
attribute's value writes `data(@name)`, not `@name`.

```sql
SELECT O.ID, I.N, I.NAME, I.PRICE FROM ORDERS2 O, XMLTABLE('/order/item' PASSING BY REF O.DOC COLUMNS N FOR ORDINALITY, NAME VARCHAR(10) PATH '.', PRICE DECIMAL(5,2) DEFAULT 0 PATH 'data(@price)') AS I ORDER BY O.ID, I.N;
SELECT * FROM XMLTABLE(XMLNAMESPACES('urn:t' AS "t"), '<t:r xmlns:t="urn:t"><t:v>1</t:v><t:v>2</t:v></t:r>/t:v' COLUMNS V INTEGER PATH '.') AS X;
```

```
           ID |            N | NAME       |   PRICE
--------------+--------------+------------+---------
            1 |            1 | pen        |   10.00
            1 |            2 | ink        |   25.00
            2 |            1 | cap        |    5.00
(3 rows)
            V
--------------
            1
            2
(2 rows)
```

## What XQuery evaluates

Every expression of XQuery 1.0 is evaluated. That is paths on every axis, in
document order, predicates, sequences and ranges, arithmetic and
comparisons, FLWOR expressions with order by, quantified, conditional
and typeswitch expressions, instance of, treat, cast and castable, direct
and computed constructors, ordered and unordered expressions, validate
expressions ([below](#the-validate-expression)), and a prolog's
namespaces, setters, variables and functions, recursive ones too. A type
error is found as the query is evaluated, unless static typing is in
effect ([below](#static-typing)).

A prolog may import a registered XML Schema
([below](#schema-imports)), whose types and declarations a query then
names. A prolog may import a library module registered by CREATE XQUERY
MODULE ([below](#xquery-modules)) and call its functions. A library
module given as a query is refused with `err:XPST0003`, as a query is a
main module.

An element a query constructs has the type annotation `xs:anyType`, and
an element it copies keeps its own, and a validated element its type.
After `declare construction strip;` each is `xdt:untyped`. An element test
such as `element(*, xdt:untyped)` tells them apart. XMLELEMENT and
XMLFOREST RETURNING SEQUENCE make an element of `xs:anyType` too. A
value of XML(CONTENT(UNTYPED)), as RETURNING CONTENT makes, has every
element `xdt:untyped`.

```sql
SELECT XMLCAST(XMLQUERY('<a/> instance of element(*, xdt:untyped)' NULL ON EMPTY) AS BOOLEAN), XMLCAST(XMLQUERY('declare construction strip; <a/> instance of element(*, xdt:untyped)' NULL ON EMPTY) AS BOOLEAN) FROM ORDERS2 WHERE ID = 1;
SELECT XMLCAST(XMLQUERY('./* instance of element(*, xdt:untyped)' PASSING BY REF XMLELEMENT(NAME "e") NULL ON EMPTY) AS BOOLEAN) FROM ORDERS2 WHERE ID = 1;
```

```
       |
-------+-------
 FALSE | TRUE
(1 row)

-------
 TRUE
(1 row)
```

A cast to `xs:QName`, and its constructor function, takes a string
literal alone, as `xs:QName("h:td")` or `"td" cast as xs:QName`. Any
other operand fails as the query is prepared, with `err:XPST0083`. The
prefix is resolved by the query's namespaces, those of its prolog and
of the XMLNAMESPACES in scope among them, a name with none by the
default element namespace. A prefix bound to none fails with
`err:FONS0004`.

```sql
WITH XMLNAMESPACES ('urn:shop' AS "s") SELECT XMLCAST(XMLQUERY('namespace-uri-from-QName(xs:QName("s:item"))' NULL ON EMPTY) AS VARCHAR(20)) FROM ORDERS2 WHERE ID = 1;
SELECT XMLQUERY('xs:QName(concat("s", ":item"))' NULL ON EMPTY) FROM ORDERS2 WHERE ID = 1;
```

```

----------------------
 urn:shop
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XPST0083: a value cast to xs:QName, or a type derived from it or xs:NOTATION, is a string literal [XQuery §3.12.3, §3.12.5] [ISO/IEC 9075-14:2006 draft §6.18 GR3] (at character 7)
```

## Static typing

XQuery's static typing gives each expression of a query a type before
it is evaluated, and refuses a query whose types do not fit, as XQuery
1.0 and XPath 2.0 Formal Semantics types it. It is off by default. The
setting [XQUERY.STATIC_TYPING](../appendix/c-settings.md) ON puts it in
effect for the statements a session, or with
[SET DATABASE](statements/set-database.md) every session, prepares. A query puts it
in effect for itself with the option `static-typing` of Turborel's
namespace of options, `urn:turborel:option`. Its value `off` takes
nothing out of effect.

```
declare namespace t = "urn:turborel:option";
declare option t:static-typing "on";
```

In effect, every type error, `err:XPTY0004` and the others XQuery names,
is raised as the statement is prepared, SQLSTATE 10000, before any row
is read. An expression whose type is empty, such as a path to an element
no type has, is `err:XPST0005`, and the context item read where none is
passed is `err:XPST0001`.

A value passed is of the type its SQL type gives. An XML(DOCUMENT) or
XML(CONTENT) value is an optional document of elements of its kind, of
a registered XML Schema's declarations for XMLSCHEMA. An SQL value is
of the XML Schema type it maps to. A value passed that cannot be null,
a NOT NULL column or a literal, is one, not optional.

The typing is pessimistic. A query refused may evaluate without error
on every value, as `$x/a + 1` of a document whose elements `a` are many
in type though one in fact. `exactly-one`, `zero-or-one` and a
predicate `[1]` state what the types cannot.

A definition such as a view, a CHECK or a routine is typed as it is
made, as XQUERY.STATIC_TYPING of the session making it or its query's
option asks, and keeps that typing. It is read as it was made, whatever
the session reading it asks.

```sql
SET XQUERY.STATIC_TYPING = 'ON';
VALUES (XMLSERIALIZE(XMLQUERY('exactly-one(./order/qty) + 1' PASSING BY REF XMLPARSE(DOCUMENT '<order><qty>2</qty></order>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY) AS VARCHAR(20)));
VALUES (XMLSERIALIZE(XMLQUERY('./order/qty + 1' PASSING BY REF XMLPARSE(DOCUMENT '<order><qty>2</qty></order>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY) AS VARCHAR(20)));
VALUES (XMLSERIALIZE(XMLQUERY('./order/@qty/x' PASSING BY REF XMLPARSE(DOCUMENT '<order><qty>2</qty></order>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY) AS VARCHAR(20)));
SET XQUERY.STATIC_TYPING TO DEFAULT;
VALUES (XMLSERIALIZE(XMLQUERY('declare namespace t = "urn:turborel:option"; declare option t:static-typing "on"; upper-case(1)' RETURNING SEQUENCE BY REF EMPTY ON EMPTY) AS VARCHAR(20)));
```

```
OK

----------------------
 3
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XPTY0004: an operand of + is of (xs:double)* and xs:integer, not each of one atomic value or none [XQueryFS Appendix B.2] [ISO/IEC 9075-14:2006 draft §6.18 GR3] (at character 21)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XPST0005: the step child::x of a context item of attribute qty of type xdt:untypedAtomic selects nothing [XQuery §2.3.1] [XQueryFS §4] [ISO/IEC 9075-14:2006 draft §6.18 GR3] (at character 21)
OK
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XPTY0004: argument 1 of upper-case is of xs:integer, which cannot be promoted to (xs:string)? [XQueryFS §4.1.5, §8.5.1] [ISO/IEC 9075-14:2006 draft §6.18 GR3] (at character 21)
```

## Functions

A query calls every function of XQuery 1.0 Functions and Operators, the
W3C Candidate Recommendation of 3 November 2005, by its name in the
namespace `fn`, the default, so `count(//item)` is `fn:count(//item)`.
Each converts its arguments as its signature says. That is a node's typed value
where a value is wanted, an untyped value cast to the type wanted, an
integer promoted to a decimal or double, and the empty sequence where
`?` allows it.

| Kind | Functions |
|---|---|
| Accessors | `node-name`, `nilled`, `string`, `data`, `base-uri`, `document-uri` |
| Errors and tracing | `error`, `trace` |
| Constructing | `dateTime`, and `xs:TYPE($arg)` of each atomic type, which casts |
| Numbers | `abs`, `ceiling`, `floor`, `round`, `round-half-to-even` |
| Strings | `codepoints-to-string`, `string-to-codepoints`, `compare`, `codepoint-equal`, `concat`, `string-join`, `substring`, `string-length`, `normalize-space`, `normalize-unicode`, `upper-case`, `lower-case`, `translate`, `encode-for-uri`, `iri-to-uri`, `escape-html-uri` |
| Substrings | `contains`, `starts-with`, `ends-with`, `substring-before`, `substring-after` |
| Regular expressions | `matches`, `replace`, `tokenize` |
| URIs | `resolve-uri` |
| Booleans | `true`, `false`, `not`, `boolean` |
| Durations | `years-from-duration`, `months-from-duration`, `days-from-duration`, `hours-from-duration`, `minutes-from-duration`, `seconds-from-duration` |
| Dates and times | `year-from-dateTime`, `month-from-dateTime`, `day-from-dateTime`, `hours-from-dateTime`, `minutes-from-dateTime`, `seconds-from-dateTime`, `timezone-from-dateTime`, `year-from-date`, `month-from-date`, `day-from-date`, `timezone-from-date`, `hours-from-time`, `minutes-from-time`, `seconds-from-time`, `timezone-from-time`, `adjust-dateTime-to-timezone`, `adjust-date-to-timezone`, `adjust-time-to-timezone` |
| QNames | `resolve-QName`, `QName`, `prefix-from-QName`, `local-name-from-QName`, `namespace-uri-from-QName`, `namespace-uri-for-prefix`, `in-scope-prefixes` |
| Nodes | `name`, `local-name`, `namespace-uri`, `number`, `lang`, `root` |
| Sequences | `index-of`, `empty`, `exists`, `distinct-values`, `insert-before`, `remove`, `reverse`, `subsequence`, `unordered`, `zero-or-one`, `one-or-more`, `exactly-one`, `deep-equal`, `count`, `avg`, `max`, `min`, `sum` |
| Documents and IDs | `id`, `idref`, `doc`, `doc-available`, `collection` |
| The context | `position`, `last`, `current-dateTime`, `current-date`, `current-time`, `implicit-timezone`, `default-collation`, `static-base-uri` |

No document or collection is available to a query, so `fn:doc` of a URI
fails with `err:FODC0005`, `fn:doc-available` is false, and
`fn:collection` fails with `err:FODC0004`, or `err:FODC0002` of none. The
current dateTime is the statement's, the same through it, in the
session's time zone, which is the implicit time zone. `fn:error` fails
with SQLSTATE 10000, its message the error's code and description.
`fn:trace` gives its value and writes nothing.

`xs:integer` and `xs:decimal` values have up to 1,024 digits, and an
operation past them fails with `err:FOAR0002`. A quotient of decimals is
exact when it ends within 18 digits after the point, or within the
scale of an operand, and is cut there otherwise. Floats and doubles
compute as IEEE 754 does. `fn:normalize-unicode` normalizes by Unicode
13.0, to NFC, NFD, NFKC, NFKD or FULLY-NORMALIZED. A fully normalized
string is its NFC, as XML 1.1 defines full normalization, the string
being its one construct. A string whose NFC begins with a composing
character, a combining mark or a character second in a canonical
composition, has none and fails with `err:FOCH0003`.

`fn:upper-case` and `fn:lower-case` map each character in full, as
Unicode's tables do apart from language and context.
`fn:matches`, `fn:replace` and `fn:tokenize` read XQuery 1.0's regular
expressions, with the flags `s`, `m`, `i` and `x`.

```sql
SELECT XMLCAST(XMLQUERY('string-join(for $i in //item order by xs:decimal($i/@price) descending return upper-case($i), ", ")' PASSING BY REF DOC NULL ON EMPTY) AS VARCHAR(40)) FROM ORDERS2 WHERE ID = 1;
SELECT ID, XMLCAST(XMLQUERY('sum(//item/@price) div count(//item)' PASSING BY REF DOC NULL ON EMPTY) AS DECIMAL(9,2)) FROM ORDERS2 ORDER BY ID;
SELECT XMLCAST(XMLQUERY('replace("2026-11-17", "(\d+)-(\d+)-(\d+)", "$3.$2.$1")' NULL ON EMPTY) AS VARCHAR(20)), XMLCAST(XMLQUERY('tokenize("a, b,c", ",\s*")[last()]' NULL ON EMPTY) AS VARCHAR(5)) FROM ORDERS2 WHERE ID = 1;
SELECT XMLCAST(XMLQUERY('year-from-date(xs:date("2026-11-17") + xdt:yearMonthDuration("P1Y2M"))' NULL ON EMPTY) AS INTEGER), XMLCAST(XMLQUERY('days-from-duration(xs:date("2026-12-25") - xs:date("2026-11-17"))' NULL ON EMPTY) AS INTEGER) FROM ORDERS2 WHERE ID = 1;
SELECT XMLCAST(XMLQUERY('count(distinct-values(("b", "a", "B", "a")))' NULL ON EMPTY) AS INTEGER), XMLCAST(XMLQUERY('string-join(for $n in (round-half-to-even(2.5), round(2.5), abs(-3)) return string($n), " ")' NULL ON EMPTY) AS VARCHAR(20)) FROM ORDERS2 WHERE ID = 1;
SELECT XMLQUERY('exactly-one(())' EMPTY ON EMPTY) FROM ORDERS2 WHERE ID = 1;
SELECT XMLCAST(XMLQUERY('string-join(for $c in string-to-codepoints(normalize-unicode("e&#x301;t", "FULLY-NORMALIZED")) return string($c), " ")' NULL ON EMPTY) AS VARCHAR(20)) FROM ORDERS2 WHERE ID = 1;
SELECT XMLQUERY('normalize-unicode("&#x301;e", "FULLY-NORMALIZED")' NULL ON EMPTY) FROM ORDERS2 WHERE ID = 1;
```

```

------------------------------------------
 INK, PEN
(1 row)
           ID |
--------------+-------------
            1 |       17.50
            2 |        5.00
(2 rows)
                      |
----------------------+-------
 17.11.2026           | c
(1 row)
              |
--------------+--------------
         2028 |           38
(1 row)
              |
--------------+----------------------
            3 | 2 3 3
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:FORG0005: fn:exactly-one is given 0 items [XQueryFO §15.2.3] [ISO/IEC 9075-14:2006 draft §6.18 GR3]

----------------------
 233 116
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:FOCH0003: a string beginning with a composing character has no fully normalized form [XQueryFO §7.4.6] [XML 1.1 Appendix B] [ISO/IEC 9075-14:2006 draft §6.18 GR3]
```

Strings compare by Unicode code points unless the query declares
another collation or a function is given one. A collation of the
database is the URI `urn:turborel:collation:` then its name, as
`urn:turborel:collation:UNICODE`. Another fails with `err:FOCH0002`.
`fn:contains`, `fn:starts-with`, `fn:ends-with`, `fn:substring-before`
and `fn:substring-after` match by the collation's collation units. Of
the code point collation, and of one that compares one character at a
time as `CASE_INSENSITIVE` does, each character is a unit. Of `UNICODE`
and its tailorings a unit is a character and the marks after it, or a
contraction, as `ch` is in `UNICODE_CS`, so a match never splits one. A
precomposed `é` matches `e` and a combining acute accent, and `c` is
not found in `chata` by `UNICODE_CS`. A unit matches another of the same
weights at every level the collation compares, so `UNICODE` tells case
and accents apart. A match is minimal. It begins and ends at a unit of
some weight, so a character ignored at every level, as a control
character is, is left outside it.

```sql
SELECT XMLCAST(XMLQUERY('compare("pen", "PEN", "urn:turborel:collation:CASE_INSENSITIVE")' NULL ON EMPTY) AS INTEGER), XMLCAST(XMLQUERY('contains("Pen and Ink", "INK", "urn:turborel:collation:CASE_INSENSITIVE")' NULL ON EMPTY) AS BOOLEAN) FROM ORDERS2 WHERE ID = 1;
SELECT XMLCAST(XMLQUERY('contains("re&#x301;sume&#x301;", "&#xE9;s", "urn:turborel:collation:UNICODE")' NULL ON EMPTY) AS BOOLEAN), XMLCAST(XMLQUERY('declare default collation "urn:turborel:collation:UNICODE_CS"; concat(contains("chata", "c"), " ", substring-after("ochota", "ch"))' NULL ON EMPTY) AS VARCHAR(20)) FROM ORDERS2 WHERE ID = 1;
```

```
              |
--------------+-------
            0 | TRUE
(1 row)
       |
-------+----------------------
 TRUE  | false ota
(1 row)
```

## The validate expression

```
validate [ lax | strict ] { <expression> }
```

XQuery's validate expression, in a query of XMLQUERY, XMLEXISTS or
XMLTABLE, validates one document or element node and gives a new one,
of no parent, whose elements and attributes carry their types, as
XMLVALIDATE's do. It validates by the registered XML Schemas the user may
use, of each target namespace the one of the least name, chosen as the
statement is prepared. The element validated, the node or a document
node's element, is validated by the one of its namespace, with whatever
that one imports. Of a namespace none of them has, it is validated by
INFORMATION_SCHEMA.XS, XSI or SQLXML. A view, a constraint, a trigger or
a routine whose query has a validate expression keeps the ones chosen
when it was created, and depends on each of them, as on a registered
XML Schema it names.

strict, the default, needs a global declaration of the element. lax
takes one if there is one, else gives the element the type `xs:anyType`,
its attributes `xdt:untypedAtomic`, and validates each child element the
same way. A document node's IDs and identity constraints are checked,
and an element node's are not. Each error is SQLSTATE 10000, the message
naming XQuery's code:

| Code | When |
|---|---|
| `err:XQTY0030` | The expression is not one document or element node |
| `err:XQDY0061` | A document node's children are not one element among comments and processing instructions |
| `err:XQDY0084` | strict, and no registered XML Schema in scope declares the element |
| `err:XQDY0027` | The node is not valid |

```sql
VALUES (XMLCAST(XMLQUERY('data((validate { . })/size) + 1' PASSING BY REF XMLPARSE(DOCUMENT '<size>12</size>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY) AS INTEGER));
VALUES (XMLQUERY('validate { . }' PASSING BY REF XMLPARSE(DOCUMENT '<size>0</size>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY));
VALUES (XMLQUERY('validate { <note/> }' RETURNING SEQUENCE BY REF EMPTY ON EMPTY));
VALUES (XMLSERIALIZE(CONTENT XMLQUERY('let $v := validate lax { <note>see <size>4</size></note> } return ($v instance of element(note, xs:anyType), data($v/size) instance of xs:positiveInteger)' RETURNING SEQUENCE BY REF EMPTY ON EMPTY) AS VARCHAR(20)));
```

```

--------------
           13
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XQDY0027: [Schema1 §3.3.4 cvc-type.3.1.3] '0' is no value of the element's type (against registered XML Schema ANN.SIZES) [ISO/IEC 9075-14:2006 draft §6.18 GR3]
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XQDY0084: [XQuery §3.13] note has no top-level element declaration (against registered XML Schema ANN.SIZES) [ISO/IEC 9075-14:2006 draft §6.18 GR3]

----------------------
 true true
(1 row)
```

## Schema imports

```
import schema [ namespace <prefix> = | default element namespace ]
    "<target namespace>" [ at "<location>" [ , "<location>" ]... ]
```

A query's prolog imports a registered XML Schema the user may use by
its target namespace. Of several, it imports the one whose schema location is one
of the locations after `at`, else the one of the least name,
INFORMATION_SCHEMA.XS, XSI or SQLXML after the others. The prefix is
bound to the namespace, or the namespace made the default element
namespace. The schema's type definitions, element declarations and
attribute declarations then name sequence types. `element(*, p:t)`
matches an element whose type is `p:t` or derived from it,
`schema-element(p:e)` one of the declaration `p:e` or of the
substitution group it heads, nilled only if `p:e` is nillable, and
`schema-attribute(p:a)` an attribute of the declaration `p:a`. A view,
a constraint, a trigger or a routine depends on what its queries
import.

A simple type the schema defines, restricting a built-in atomic type,
is an atomic type of the query as the built-in ones are. `$v instance
of p:t` holds of a value of `p:t` or of a type derived from it,
`treat as`, typeswitch and a function's parameters and result take it,
and `cast as p:t` and the constructor function `p:t(...)` make a value
of it, checking the type's facets. A value they refuse fails with
`err:FORG0001`. A string is read as the type's literal, its whitespace
normalized and its patterns matched first. Another value is cast to the
built-in type the type restricts, then its patterns are matched against
its canonical form. A cast to a type derived from `xs:QName` is of a
string literal alone. The typed value of an element or attribute a
validation typed is of its own type, a list's items of the item type
and a union's of the member that validated each, and a value keeps its
type when stored. Otherwise a value of `p:t` is a value of the built-in
type it restricts. It compares, computes and serializes as one, and a
cast to that type keeps the value and drops `p:t`. A list or union type
is no atomic type (`err:XPST0051`).

| Code | When |
|---|---|
| `err:XQST0058` | The prolog imports one target namespace twice |
| `err:XQST0059` | No registered XML Schema the user may use has the target namespace |
| `err:XQST0035` | Two schemas imported define one name from different schema documents |
| `err:XQST0057` | A prefix is bound to no target namespace |

```sql
VALUES (XMLSERIALIZE(CONTENT XMLQUERY('import schema default element namespace ""; (validate { . })/size instance of schema-element(size)' PASSING BY REF XMLPARSE(DOCUMENT '<size>12</size>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY) AS VARCHAR(10)));
VALUES (XMLQUERY('import schema "urn:nowhere"; 1' RETURNING SEQUENCE BY REF EMPTY ON EMPTY));
CREATE XML SCHEMA SHOES AS '<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:s="urn:shoes" targetNamespace="urn:shoes"><xs:simpleType name="shoesize"><xs:restriction base="xs:integer"><xs:minInclusive value="1"/><xs:maxInclusive value="50"/></xs:restriction></xs:simpleType><xs:element name="shoe" type="s:shoesize"/></xs:schema>';
VALUES (XMLSERIALIZE(CONTENT XMLQUERY('import schema namespace s = "urn:shoes"; let $v := data((validate { . })/s:shoe) return ($v instance of s:shoesize, $v + 1, s:shoesize("42") instance of xs:integer, 42 instance of s:shoesize)' PASSING BY REF XMLPARSE(DOCUMENT '<shoe xmlns="urn:shoes">44</shoe>' PRESERVE WHITESPACE) RETURNING SEQUENCE EMPTY ON EMPTY) AS VARCHAR(40)));
VALUES (XMLQUERY('import schema namespace s = "urn:shoes"; 51 cast as s:shoesize' RETURNING SEQUENCE BY REF EMPTY ON EMPTY));
```

```

------------
 true
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XQST0059: no registered XML Schema the current user may use has the target namespace 'urn:nowhere' [XQuery §4.10] [ISO/IEC 9075-14:2006 draft §6.18 GR3] (at character 8)
OK

------------------------------------------
 true 45 true false
(1 row)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error: '51' is not valid for {urn:shoes}shoesize: it is not within its maxInclusive [Schema2 §4.3.7.3] 50 [Schema2 §4.1.4] [XQueryFO §17.1.1] err:FORG0001 [ISO/IEC 9075-14:2006 draft §6.18 GR3]
```

## XQuery modules

```
import module [ namespace <prefix> = ] "<target namespace>"
    [ at "<location>" [ , "<location>" ]... ]
```

A query's prolog imports an XQuery library module registered by [CREATE
XQUERY MODULE](statements/create-xquery-module.md) by its target
namespace, and calls its functions and reads its variables. Of the
modules of that namespace the user may use, it imports the one whose
location, or name, alone or after its schema's, is one of the locations
after `at`, else the one of the least name. The prefix is bound to the
namespace.

A query imports a module's own functions and variables, not those of the
modules it imports. Each module is analyzed in its own static context. A
module sees none of the namespaces the statement declares, and its
functions keep its own setters, such as its construction mode. A library
module imports the modules it imported as it was registered, whoever
runs the query, so a user needs USAGE alone on the modules its query
imports. A module imports modules registered before it, or, once
[ALTER XQUERY MODULE](statements/alter-xquery-module.md) replaces its
text, after it, so modules of one namespace may import one another and
call each other's functions. A cycle of modules not all of one
namespace is refused (`err:XQST0073`). The modules a user may use are
those of its own schemas and those it holds USAGE on
([GRANT](statements/grant.md)). A view, a constraint, a trigger or a
routine depends on the modules its queries import, and keeps them. It
imports those it imported as it was defined, never one registered
later.

| Code | When |
|---|---|
| `err:XQST0047` | The prolog imports one target namespace twice |
| `err:XQST0059` | No registered XQuery module the user may use has the target namespace |
| `err:XQST0034` | A function imported has the name and arity of one declared or imported |
| `err:XQST0049` | A variable imported has the name of one declared or imported |
| `err:XQST0036` | A function or variable imported is of a schema type the prolog does not import |
| `err:XQST0073` | Modules import one another, not all of one namespace |
| `err:XQST0088` | The target namespace is the empty string |

```sql
CREATE XQUERY MODULE ORDERS_LIB AS
  'module namespace o = "urn:orders";'
  'declare function o:total($order as element(order)) as xs:double { fn:sum($order/item/@price) };';
SELECT ID, XMLCAST(XMLQUERY('import module namespace o = "urn:orders" at "ORDERS_LIB"; o:total(/order)' PASSING BY REF DOC RETURNING CONTENT NULL ON EMPTY) AS INTEGER) FROM ORDERS2 ORDER BY ID;
VALUES (XMLQUERY('import module "urn:nowhere"; 1' RETURNING SEQUENCE BY REF EMPTY ON EMPTY));
```

```
OK
           ID |
--------------+--------------
            1 |           35
            2 |            5
(2 rows)
turborel: SQLCODE -301 (SQLSTATE 10000): XQuery error err:XQST0059: no registered XQuery module the module may import has the target namespace 'urn:nowhere' [XQuery §4.11] [ISO/IEC 9075-14:2006 draft §6.18 GR3] (at character 8)
```

## Standard

Its queries are those of XQuery 1.0, and XMLQUERY, XMLEXISTS, XMLTABLE,
the validate expression and schema imports those of ISO/IEC
9075-14:2006 draft, SQL/XML, as [CONFORMANCE.md](../../CONFORMANCE.md)
lists clause by clause. XQuery modules registered in the database are
an extension.

## See also

[XML Values](19-xml.md),
[XML Guide](../data/05-xml.md),
[CREATE XQUERY MODULE](statements/create-xquery-module.md),
[CREATE XML SCHEMA](statements/create-xml-schema.md),
[Appendix C: Settings](../appendix/c-settings.md)
