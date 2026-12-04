# Turborel Documentation

Turborel is a relational database system. It is a library a program
embeds, a server, `turboreld`, that serves its databases over a network,
and a command-line client, `turborel`. This set of manuals describes them for
those who use, run and connect to them.

Turborel speaks the SQL of the international standards, ANSI X3.135-1986
("SQL-86"), ISO/IEC 9075:1992 ("SQL-92") and ISO/IEC 9075-2:2023
("SQL:2023"), read as one language, the newer prevailing where they
differ. SQL-86 is implemented in full and SQL-92 nearly so, and SQL:2023's
features are added to the same language as they are implemented. What is
implemented, clause by clause and feature by feature, is in
[CONFORMANCE.md](../CONFORMANCE.md). The other parts of SQL and of SQL/MM
that Turborel implements are cited by their editions where they apply.

These manuals describe Turborel 0.1.0. A later patch or minor release
keeps what they describe, and may add to it ([Versions](appendix/f-versions.md)). Each change
updates the pages it touches, so the manuals describe the release they
come with.

## The volumes

| Volume | For | |
|---|---|---|
| [I. User's Guide](user/README.md) | Anyone who writes SQL against Turborel | Concepts, and how to use them, chapter by chapter |
| [II. SQL Reference Manual](sql/README.md) | The same, looking something up | The language element by element; each statement on a page of its own |
| [III. Operator's Guide](operator/README.md) | Whoever installs and runs a server | Installing, running `turboreld`, databases, settings, users, connections |
| [IV. Client Reference](client/README.md) | Users of the client, and programs that connect or embed | The `turborel` command, the client library, and the embedded library |
| [V. Specialized Data](data/README.md) | SQL users working with full-text, spatial, JSON, vector, XML and graph data | Data models, practical queries, interchange and indexing, a guide each |
| [VI. Internals](internals/README.md) | Contributors, reviewers and anyone who wants to know how Turborel works | The lasting design, part by part, and the reasons for it |
| [Appendices](appendix/README.md) | Everyone | SQLSTATEs, key words, settings, limits, implementation-defined choices, versions, table options, a glossary |

Read the User's Guide from the start to learn Turborel. Turn to the
Reference Manual and the appendices to look a thing up.

## Conventions

Syntax is written in the notation of the SQL standard.

| Notation | Means |
|---|---|
| `<name>` | A syntactic element, defined elsewhere in the syntax |
| `::=` | Is defined as |
| `[ x ]` | `x` may be written, or left out |
| `{ x }` | `x`, grouped |
| `x \| y` | Either `x` or `y` |
| `x...` | `x`, once or more |
| `KEY WORD` | Written as shown, in any case |

Examples of SQL are set in a fixed-width font. Key words are in upper
case, and names are in upper case unless delimited, as the standard folds
them.

```sql
SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'ANN';
```

```
 SCHEMA_NAME
--------------------------------------------------------------
 ANN
(1 row)
```

The results of an example follow it, as the command-line client,
`turborel`, shows them when run with `--null NULL`. A null value is shown
as NULL, where by default the client shows nothing
([The turborel Command](client/01-turborel.md)). A statement that returns
no rows shows OK, and an UPDATE or DELETE that changes no row shows "no
data". An error is shown as the client prints it, as
`turborel: SQLCODE -103 (SQLSTATE 42000): ...`.

A command typed at a shell follows "$ ", and the client's own prompt is
not shown. An example of two sessions marks the session of each
statement in an SQL comment. An example of a statement only a program
runs, as FETCH, writes each statement on a line and what it gave on the
next, in the client's form, or the values it put in the program's
variables.

A citation names the clause of a standard a rule comes from.
[ISO/IEC 9075-2:2023 §7.17] is clause 7.17 of SQL:2023,
[ISO/IEC 9075:1992 §11.3] is clause 11.3 of SQL-92, and
[X3.135-1986 §8.7] is clause 8.7 of SQL-86. A rule is cited further as
Syntax Rule (SR), General Rule (GR) or Access Rule (AR) and its number,
so §11.9 AR1 is Access Rule 1 of clause 11.9. Turborel's own error
messages cite rules the same way, so a message can be looked up.

The other standards are cited by their editions in the same form.

| Citation | Standard |
|---|---|
| [ISO/IEC 9075-4:2006 draft §x] | SQL/PSM, the persistent stored modules |
| [ISO/IEC 9075-11:2006 draft §x] | SQL/Schemata, the Information and Definition Schemas |
| [ISO/IEC 9075-14:2006 draft §x] | SQL/XML |
| [ISO/IEC 9075-16:2023 §x] | SQL/PGQ, property graph queries |
| [ISO/IEC 39075:2024 §x] | GQL, the graph query language |
| [ISO/IEC 13249-2:2002 §x] | SQL/MM Full-Text |
| [ISO/IEC 13249-3:2016 §x] | SQL/MM Spatial, cited from its draft for international standard |
| [OGC 06-104r4 §x] | The OGC Simple Feature Access SQL option |

Extensions, the facilities the standards do not define, are marked
*(extension)* where they are described. A section is marked on its
heading when its whole subject is an extension, and a statement on its
line of the statements index. A standard facility is never marked.

A statement's NAME line may carry a mark of where it runs as well.
*(in a program)* marks a statement a program that embeds Turborel runs,
and no session of the client. *(in the client)* marks a command of the
client. *(in a compound statement)*, *(in a handler)*, *(in a labeled
statement)* and *(in a component procedure)* mark a statement that
stands only inside the construct named.

The words of the book are defined in the [Glossary](appendix/glossary.md).

Errors are given by SQLSTATE, the code the standard defines, and by
SQLCODE, the older number. [Appendix A](appendix/a-sqlstate.md) lists
every one.

## Pages of reference

A statement's reference page has these sections, in this order.

| Section | What it holds |
|---|---|
| NAME | The statement, and what it does in a line |
| SYNOPSIS | Its syntax |
| DESCRIPTION | What it does |
| RULES | What must hold for it to run, and what it does in each case |
| PRIVILEGES | What its user must hold |
| ERRORS | Each way it fails, by SQLSTATE |
| EXAMPLES | Statements, and what they give |
| STANDARD | The clauses it is defined by, and what is an extension |
| SEE ALSO | Related pages |

A page may add a section of its own before STANDARD, as SELECT does for
SELECT INTO.

A chapter has a title, a Contents line that links its volume, an opening
paragraph that says what it covers, and its sections, each example
followed by its output. A chapter of Volume II ends with Errors, a table
of SQLSTATE, SQLCODE and when, then Standard, then See also, each where
it applies. A chapter of the other volumes ends with See also. A chapter
of the volumes read in order, I, V and VI, ends with links to the chapter
before it and the chapter after it.
