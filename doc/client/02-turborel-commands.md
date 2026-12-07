# Working in the turborel Command

[Contents](README.md)

The `turborel` command ([The turborel Command](01-turborel.md)) reads
lines of SQL and lines of its own commands. Each command begins with a
backslash and is done by the client, not sent to the server. The
commands set how results are written, describe what the database holds,
run files, keep variables and decide which lines run. This chapter
describes them, and the line editor that reads typed lines.

## Backslash commands

A backslash outside a literal, a delimited identifier or a comment
begins a command, which runs to the end of its line. A command may
follow the text of a statement on the same line, so `SELECT 1 \g` runs
the statement begun. Arguments are split at spaces. One in single
quotes may hold spaces, with a quote inside written twice. One in
double quotes keeps its quotes. `\?` lists every command.

```sql
\echo 'Hello, world' again
```

```
Hello, world again
```

A typed session reads each statement and command after a prompt. A
run of a file or of `-c` reads the same lines without a prompt.

The examples of this chapter are of this table.

```sql
CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(20) NOT NULL, SALARY DECIMAL(9,2) DEFAULT 0);
INSERT INTO STAFF VALUES (1, 'Ada', 52000), (2, 'Grace', 61000), (3, 'Edsger', NULL);
COMMIT;
```

```
OK
OK
OK
```

## Typing

At a terminal, lines are read by the client's own line editor. Left and
Right move the cursor. Home and End, or Ctrl-A and Ctrl-E, move it to
the ends of the line. Ctrl-Left and Ctrl-Right, or Alt-B and Alt-F, move
it a word at a time. Backspace and Delete delete a character. Ctrl-U
cuts what is before the cursor, Ctrl-K what is after it, and Ctrl-W the
word before it. Ctrl-L redraws the line, Ctrl-C throws it away, and
Ctrl-D on an empty line ends the session.

Up and Down walk the history of statements and commands typed. A
statement typed over several lines is one entry, its lines shown
together. Ctrl-R searches the history backwards for the text typed
after it, and Ctrl-R again finds an older entry. Enter runs the entry
found, another key takes it to edit, and Escape leaves the line as it
was. An entry that begins with a space is not kept, nor one the same as
the entry before. The history is kept in the file HISTORY_FILE names.
By default that is the environment's TURBOREL_HISTORY, else
`.turborel_history` in the home directory. At most HISTORY_SIZE entries
are kept, 500 by default.

Tab completes the word before the cursor. What it offers depends on
the word before.

| After | Tab offers |
|---|---|
| a backslash | a command's name |
| FROM, JOIN, INTO, UPDATE, TABLE or a describe command | a table's name |
| SCHEMA | a schema's name |
| USER, ROLE, AUTHORIZATION or TO | a user's or role's name |
| SELECT, WHERE, BY, SET or a comparison | a column's name or a key word |
| anything else | a key word |

A word begun in lower case is completed in lower case. A single
candidate replaces the word. With several, Tab adds what they share, or
lists them if that adds nothing. The names are read from the
Information Schema the first time they are needed, and again after a
statement that may change them, as CREATE, ALTER or DROP does.

The line editor puts the terminal in raw mode with the `stty` program.
It restores the terminal after each line and when the client ends.
Where standard input or output is not a terminal, or `stty` cannot set
its modes, lines are read whole and edited by the terminal alone.

## Variables

`\set NAME VALUE` sets a variable, joining the words of VALUE.
`\set NAME` sets it empty, and `\set` alone lists every variable.
`\unset NAME` unsets one. `-v NAME=VALUE` on the command line sets one
before the first statement. A name is letters, digits and underscores.

Within a statement, outside its literals, delimited identifiers and
comments, `:NAME` is the variable's value as written. `:'NAME'` is the
value as a character string literal, and `:"NAME"` is the value as a
delimited identifier. `:{?NAME}` is `true` if the variable is set and
`false` if not. A variable not set is left as written, as is the second
colon of `::`. The arguments of commands read variables the same way.

```sql
\set low 55000
\set name NAME
SELECT :"name" FROM STAFF WHERE SALARY < :low ORDER BY ID;
\echo :ROW_COUNT rows, :{?low} :{?high}
```

```
 NAME
----------------------
 Ada
(1 row)
1 rows, true false
```

These variables are the client's own.

| Variable | Means |
|---|---|
| AUTOCOMMIT | `on` makes each statement a transaction of its own, committed as it ends, and `off` is the default |
| STOP_ON_ERROR | `on` ends a run that is not typed at the first statement that fails, and `--stop-on-error` sets it |
| ECHO | `queries` writes each statement before it runs, and `errors` writes a failed statement with its failure. `-e` sets `queries` |
| QUIET | `on` writes no `OK` after a statement that is not a query, and `-q` sets it |
| SAFE_UPDATES | `on` refuses an UPDATE or DELETE without WHERE before it is sent, and `--safe-updates` sets it |
| FETCH_COUNT | a number of rows, so that a query's rows are fetched that many at a time by a cursor, rather than all at once |
| VERBOSITY | `terse` shows a failure's codes and message, `default` adds its rule and character, and `verbose` also shows the statement's line, with the place marked |
| ROW_COUNT | the rows the last query gave |
| ERROR | `true` if the last statement failed, else `false` |
| SQLSTATE | the SQLSTATE of the last statement |
| LAST_ERROR_MESSAGE, LAST_ERROR_SQLSTATE | the message and SQLSTATE of the last statement that failed |
| PROMPT, PROMPT_MORE | the prompts ([Prompts](#prompts)) |
| HISTORY_FILE, HISTORY_SIZE | where the history is kept, and how many entries |
| USER, SERVER | the session's user, and the server's product and release |

## Conditionals

`\if VALUE` begins a block, `\elif VALUE` and `\else` begin a branch
of it, and `\endif` ends it. The lines of the first branch whose value
is true run. The other branches are read only for the commands that
begin and end blocks. A value is `true`, `on`, `yes` or `1`, or `false`,
`off`, `no` or `0`, in any case, and is usually a variable. Blocks may
be nested.

```sql
SELECT COUNT(*) AS N FROM STAFF \gset
\if :ERROR
  \echo cannot count
\elif :{?N}
  \echo :N people
\else
  \echo nobody
\endif
```

```
3 people
```

## Output formats

`\format OPTION VALUE` sets how rows are written. `\format OPTION`
shows one option, and `\format` alone shows every one.

| Option | Values |
|---|---|
| style | `aligned`, the default, makes columns as wide as their types. `wrapped` is aligned with the widest columns narrowed to fit the screen and their values wrapped. `unaligned` puts values between the separator. `csv` is RFC 4180's, `html` is a table, and `json` is an array with one object a row. `tabs` is tab-separated, after a line of the columns' names |
| expanded | `on` writes a heading line for each row, then a line for each column with its name and value. `auto` does so only where a row is wider than the screen, and `off` never does |
| border | 0 draws no lines between aligned columns, 1 draws them, and 2 adds a frame. 1 is the default |
| null | what a null is shown as |
| separator | what is between unaligned values, `\|` by default |
| tuples | `on` writes the rows alone, without the names of the columns or the count of rows |
| footer | `off` writes no count of rows after them |
| pager | `on`, `off` or `always` ([The pager](#the-pager)) |

`\x` toggles expanded rows, and `\x on`, `\x off` or `\x auto` sets
them. `\a` toggles aligned and unaligned rows. `\t` toggles the rows
alone. A statement ended by `\G` rather than a semicolon has its rows
expanded, for that statement only. The options `-A`, `--csv`, `--html`,
`--json`, `-B`, `--style`, `--border`, `-F`, `-t`, `-x` and
`--auto-expanded` set these on the command line.

```sql
\format border 2
SELECT ID, NAME FROM STAFF WHERE ID < 3 ORDER BY ID;
```

```
+--------------+----------------------+
|           ID | NAME                 |
+--------------+----------------------+
|            1 | Ada                  |
|            2 | Grace                |
+--------------+----------------------+
(2 rows)
```

```sql
SELECT ID, NAME, SALARY FROM STAFF WHERE ID = 3\G
```

```
-[ ROW 1 ]-----
ID     | 3
NAME   | Edsger
SALARY | NULL
(1 row)
```

```sql
\format style json
SELECT ID, NAME, SALARY FROM STAFF ORDER BY ID;
```

```
[
{"ID":1,"NAME":"Ada","SALARY":52000.00},
{"ID":2,"NAME":"Grace","SALARY":61000.00},
{"ID":3,"NAME":"Edsger","SALARY":null}
]
```

```sql
\format style csv
SELECT ID, NAME FROM STAFF ORDER BY ID;
```

```
ID,NAME
1,Ada
2,Grace
3,Edsger
```

A value's width is the number of columns a terminal gives it. A
combining mark, a format character or a control character takes none.
A character of the wide scripts of East Asia takes two, and any other
takes one.

## The pager

At a terminal, rows taller than the screen are shown through a pager.
It is the program TURBOREL_PAGER names, else PAGER, else `less -S` if a
`less` is found in the directories of PATH. An empty value names no
pager. Output is held until it fills the screen, so a short result is
written as it is, and a long one is paged from its first screen while
it streams. `\format pager off` writes every result directly, and
`\format pager always` pages every one. Output sent elsewhere by `\o`
is never paged.

## Describing the database

The describe commands read the Information Schema, so they show what
any session of the user may see.

| Command | Shows |
|---|---|
| `\d` | the tables, views and sequences |
| `\d PATTERN` | each table or view it matches, with its columns and their types, nullability and defaults, then its indexes, constraints, foreign keys, the tables that reference it, and its triggers, or a view's definition |
| `\dt`, `\dv` | tables, views |
| `\di`, `\ds` | indexes, sequences |
| `\df` | routines |
| `\dn` | schemas |
| `\du` | users, and the roles granted |
| `\dT`, `\dD` | user-defined types, domains |
| `\dx` | the installed extensions the server runs, and with `+` their processes, calls and the license of each package |
| `\dG` | property graphs |
| `\dp` | privileges on tables |
| `\l` | the catalog |

A pattern is `NAME` or `SCHEMA.NAME`, where `*` matches any text and
`?` one character. A part not in double quotes is taken in upper case,
as SQL takes a name. `+` after a command shows more columns, and `S`
adds the system's own schemas, as in `\dtS+ INFORMATION_SCHEMA.T*`. A
section with no rows is left out.

```sql
\d staff
```

```
Table ANN.STAFF
 Column | Type              | Nullable | Default
--------+-------------------+----------+---------
 ID     | INTEGER           | NO       | NULL
 NAME   | CHARACTER VARYING | NO       | NULL
 SALARY | DECIMAL           | YES      | 0.00
(3 rows)
Indexes
 Index             | Method | Unique | Columns
-------------------+--------+--------+---------
 ANN.STAFF.UNIQUE1 | btree  | YES    | ID
(1 row)
Constraints
 Constraint     | Type        | Check
----------------+-------------+------------------
 STAFF_NOTNULL1 | CHECK       | NAME IS NOT NULL
 STAFF_PRIMARY1 | PRIMARY KEY | NULL
(2 rows)
```

```sql
\dt
```

```
 Schema | Name  | Type
--------+-------+------------
 ANN    | STAFF | BASE TABLE
(1 row)
```

## Scripts

A run of `-f`, `-c` or piped input runs its statements and commands in
turn. Its exit status tells how it ended ([Exit
status](01-turborel.md#exit-status)).

```
$ cat check.sql
\set STOP_ON_ERROR on
SELECT COUNT(*) AS N FROM STAFF;
SELECT NOPE FROM STAFF;
\echo never
$ turborel -U ann -f check.sql
                    N
----------------------
                    3
(1 row)
turborel: SQLCODE -103 (SQLSTATE 42000): no table in the FROM clause has a column NOPE [X3.135-1986 §5.7 SR3b] (at character 7)
```

`-1`, `--single-transaction`, runs every statement in one transaction.
It is committed as the run ends if all succeeded, and rolled back if
any failed. Without it, a statement that fails leaves no effect and the
transaction goes on, so nothing is needed to undo a failed statement
alone.

`\i FILE` runs a file's lines where it stands. `\ir FILE` finds the
file from the directory of the file being run, so files that include
one another may be moved together. Files are included at most 16 deep.

```
$ cat main.sql
\ir part.sql
\echo main done
$ cat part.sql
\echo part done
$ turborel -U ann -f main.sql
part done
main done
```

`\o FILE` sends results to a file from then on, `\o |PROGRAM` sends
them to a program's input, and `\o` alone sends them back to the
output. `\g FILE` and `\g |PROGRAM` do the same for one statement's
results. `\tee FILE` copies all that is written, failures too, to a
file until `\notee`.

`\g` runs the statement begun, or runs the last statement again if
none is begun. `\gset` runs it and stores the columns of its one row as
variables, each named by the prefix given and the column's name. A null
unsets its variable. `\gexec` runs it, then runs each value of its
result as a statement, row by row.

```sql
SELECT 'DELETE FROM STAFF WHERE ID = ' || CAST(ID AS VARCHAR(9)) FROM STAFF WHERE SALARY IS NULL \gexec
SELECT MAX(SALARY) AS TOP, MIN(SALARY) AS BOTTOM FROM STAFF \gset pay_
\echo from :pay_BOTTOM to :pay_TOP
ROLLBACK;
```

```
OK
from 52000.00 to 61000.00
OK
```

`\gdesc` describes the statement begun, or the last, without running
it. It shows each column of the statement's result, its name and its
type as it was declared, as the server tells it to a client that asks
for declared types, which this one does. A statement with no result
shows no columns.

```sql
SELECT ID, NAME, SALARY, CAST(ID AS SMALLINT) AS SHORT FROM STAFF \gdesc
```

```
 Column | Type
--------+-----------------------
 ID     | INTEGER
 NAME   | CHARACTER VARYING(20)
 SALARY | DECIMAL(9,2)
 SHORT  | SMALLINT
(4 rows)
```

`\watch SECONDS COUNT` runs the statement again every SECONDS, 2 by
default, COUNT times or until Ctrl-C or a failure. It writes a line
before each run.
`\e` edits the statement begun, or the last, in the editor
TURBOREL_EDITOR or EDITOR names, `vi` by default. What is saved is read
as if typed. `\e FILE` edits a file the same way. `\p` writes the
statement begun and `\r` throws it away.

`\delimiter TEXT` ends statements with TEXT rather than a semicolon, so
a statement may hold semicolons outside literals, as a routine's body
does. `\delimiter ;` goes back to the semicolon.

```sql
\delimiter //
VALUES 1; //
\delimiter ;
```

```

-----
   1
(1 row)
```

## Importing and exporting

`\import TABLE FILE` inserts a file's rows into a table, as `--import`
does ([Importing](01-turborel.md#importing)). Its options are words
after the file, which are `csv` or `tsv`, `header`, `escape`,
`delimiter C`, `null TEXT`, `batch N` and `skip`. Where the server takes a bulk copy,
the rows go a batch to a copy, each committed as it ends. With `skip`
they go through one prepared INSERT, so a bad row is passed over.

`\export TABLE FILE`, or `\export (QUERY) FILE`, writes a table's or a
query's rows to a file as they come. It writes CSV, or tab-separated
text with `text`, and takes the options `header`, `escape`,
`delimiter C` and `null TEXT`. In CSV a value that would read back as a
null, as an empty string does, is quoted, so `\import` reads back what
`\export` wrote. Text has no quotes, and refuses a value that holds a
tab or a line break or is the null text, unless it is written with
`escape`. Then a backslash is written `\\`, a tab `\t`, a line feed `\n`
and a carriage return `\r`, and a null `\N` unless `null` says
otherwise, so it holds every value, and `\import` with `escape` reads it
back.
With `native` it writes the protocol's own frames, which keep each
value's type, for a program to read back with the client library.

A large object is written as its value. A CLOB or an NCLOB is written as
its text, a BLOB, as every binary string, as its octets in hexits, two
to each, which `\import` reads back. One longer than the server sends
whole is read a chunk at a time as it is written, and in CSV is quoted.
Text refuses a value that holds the delimiter or a line break, and says
to export as CSV.

```
turborel> \export (SELECT ID, NAME FROM STAFF WHERE ID < 3) two.csv header
OK, 2 rows exported
turborel> \import STAFF_COPY two.csv header
OK, 2 rows imported
```

`\dump FILE` writes the script of the database to FILE, the statements
[SCRIPT DATABASE](../sql/statements/script-database.md) gives, each
ended so the client runs it back. One that holds a semicolon, as a
routine's body does, is set between `\delimiter` lines. After the file,
`inserts` writes each table's rows as INSERTs in the script, and `csv`
or `text` each table's rows to a file of its own beside it, as
`\export` writes them with a header, the script importing each by
`\import`. Each such file is named after the script, a number and the
table, as `shop.sql.3.SHOP.ITEMS.csv`. A text file is written with
`escape`, so it holds every value, an empty string apart from a null. `schema` and names after it
write those schemas alone. The script and every file are read in one
transaction, REPEATABLE READ and READ ONLY, so they are of one moment of
the database while it goes on serving, and `\dump` is refused in a
transaction already open. It takes the database's owner, or a holder
of BACKUP.

The script is run back by the owner of an empty database, as
`turborel -d copy -f shop.sql` does, or by `\i`, and makes the database
again. It writes no password. A user who signed in by one is given one
again by `ALTER USER ... SIGN IN BY PASSWORD`. Of the two tables of the
schema SHOP of [Database Scripts](../sql/27-scripts.md), it writes

```
turborel> \dump shop.sql csv schema SHOP
OK, 7 statements written
```

## Prompts

PROMPT is written before a statement, `turborel> ` by default.
PROMPT_MORE is written before a line that continues one, `turborel- `
by default. They may hold these escapes.

| Escape | Shows |
|---|---|
| `%n` | the session's user |
| `%c` | the catalog |
| `%s` | the default schema |
| `%#` | `#` for the database's owner, `>` for anyone else |
| `%x` | `*` while a transaction is active |
| `%R` | `>` before a statement, `-` within one |
| `%S` | the server's product and release |
| `%%` | a percent sign |

```
turborel> \set PROMPT '%n@%c.%s%x%# '
ANN@TURBOREL.ANN> INSERT INTO STAFF VALUES (4, 'Barbara', 70000);
OK
ANN@TURBOREL.ANN*> COMMIT;
OK
ANN@TURBOREL.ANN>
```

## The connection

`\conninfo` names the server, the user, and where they are connected.
`\c SERVER USER` connects anew. SERVER is `HOST:PORT`, or `-` for the
one the command line named. USER defaults to the command line's user.
The old connection ends once the new one is made.

`\password USER` sets a user's password, typed twice. The client sends
the password's SCRAM-SHA-256 verifier, never the password, to a server
that takes one, and the password to any other only over TLS or a local
socket ([Passwords](../operator/05-users.md#passwords)).

```
turborel> \conninfo
Connected to turborel 0.1.0 as ANN, at localhost:7422.
turborel> \c - BOB
Connected to turborel 0.1.0 as BOB, by the connection TURBOREL_1.
```

## Debugging routines

`\debug` and a word drive the routines another
connection's session runs, one call of the client's debugger each
([Debugging Routines](../user/11-debugging.md)). `\debug id` names this
connection's ID, and `\debug attach ID` attaches to the session of the
connection ID. `\debug break KIND NAME LINE [CONDITION]` sets a
breakpoint, KIND `procedure`, `function` or `trigger`, the condition the
rest of the line as typed. `\debug clear N` and `\debug breakpoints`
clear and list them. `\debug wait [SECONDS]` waits for the session to
pause, without limit if no time is given, and shows its call stack.
`\debug step [into | over | out]` and `\debug continue` let the pause
it is in go on, `\debug interrupt` pauses it, and `\debug stack` shows
it again. `\debug text KIND NAME` writes the text of a routine or a
trigger, its lines numbered as a breakpoint's line counts them.
`\debug detach` ends the debugging, and the session goes on at once.
It says `Detached.` after the session's end detached it too.

## Statement help

`\h` lists the statements, and `\h NAME` writes one statement's
syntax. Both read the reference pages of
[Statements](../sql/statements/README.md) the client was built with.

```sql
\h release savepoint
```

```
RELEASE SAVEPOINT: destroy a savepoint, keeping the changes since

<release savepoint statement> ::= RELEASE SAVEPOINT <savepoint name>

See doc/sql/statements/release-savepoint.md.
```

## Administration

`turborel admin COMMAND` administers a server from the shell, over a
session the connection options open. Each command is one or two
statements the server runs. What it shows comes from the Information
Schema, and what it changes goes through the operator's statements.

| Command | Does |
|---|---|
| `ping` | whether the server answers, and how soon |
| `status` | the server's state, with its workers, the statements waiting and its connections |
| `processlist` | the connections the server holds |
| `host-plugins` | the host plug-ins the node started, each object with its license, processes and calls, and why the node stopped |
| `kill ID` | ends the connection ID, as [END CONNECTION](../sql/statements/end-connection.md) does |
| `cancel ID` | cancels the statement the connection ID runs, as [CANCEL CONNECTION](../sql/statements/cancel-connection.md) does |
| `variables PATTERN` | the settings whose names match PATTERN, or every one |
| `password USER` | sets a user's password, as `\password` does |
| `create-schema NAME` | creates a schema |
| `drop-schema NAME` | drops a schema, after asking. `--yes` drops it unasked, and `--cascade` with all it holds |
| `version` | the server's product and release |
| `tls CERTIFICATE KEY` | names the server's certificate chain and key by [SET DATABASE](../sql/statements/set-database.md), taken for the connections after |
| `databases` | the databases the server serves beside its default, each with its state, connections and failure, from INFORMATION_SCHEMA.DATABASES *(extension)* |
| `open-database NAME` | opens the database NAME, listed in SERVER.DATABASES, as [OPEN DATABASE](../sql/statements/open-database.md) does *(extension)* |
| `close-database NAME` | closes the database NAME, ending its connections, as [CLOSE DATABASE](../sql/statements/close-database.md) does *(extension)* |

```
$ turborel admin -U ann variables server.tls*
 SETTING_NAME             | SETTING_VALUE
--------------------------+-------------------------------------------
 SERVER.TLS               | OFF
 SERVER.TLS_CERTIFICATE   |
 SERVER.TLS_CLIENT_CA     |
 SERVER.TLS_KEY           |
 SERVER.TLS_KEY_EXCHANGE  | X25519MLKEM768,X25519,SECP256R1,SECP384R1
 SERVER.TLS_LEAST_VERSION | 1.3
(6 rows)
```

The files `tls` names are taken for later connections. Files changed
in place are taken again when `turboreld` is sent SIGHUP
([Signals](../operator/02-turboreld.md#signals)).
[The turborel Command](01-turborel.md#exit-status) gives its exit status.

## Ranges

`turborel range COMMAND` moves the keys of a cluster's ranges between
them, with the calls of the ranges client
([Library Connections](04-library-connections.md)). The connection
options name any node of the cluster, and each range is reached at the
node that writes it, over TLS and proved by the password or certificate
given, as any session is, each node verified for its own host.
`--schema NAME` names the schema of the ranges'
tables, RANGES unless given. *(extension)*

| Command | Does |
|---|---|
| `bounds RANGE...` | the bounds each range keeps, its state, its lowest key, the key past its last and the ranges next to it |
| `bound RANGE` | gives the range, keeping no bounds, every key |
| `split SOURCE KEY TARGET` | moves the keys SOURCE holds from KEY up to TARGET, which holds nothing |
| `merge LEFT RIGHT` | moves every key RIGHT holds to LEFT, the range next below it |

After a move, the bounds of the ranges it moved keys between are
written, one line each. A split or a merge cut off is finished by
running it again.

A move copies rows in batches of `--batch-bytes N` bytes, 262144 unless
given, from 1 to 4194304, a quarter of the longest message a server
takes by default. A larger batch moves the keys in fewer statements, and
a smaller one holds back steps on the keys being moved for less time.
A step held back by another, as a transaction that read the bounds a
move changes, is tried again after waits that double from a millisecond,
for as long as `--connect-timeout` says, or 30 seconds.
[Splitting and merging ranges](../operator/14-cluster.md#splitting-and-merging-ranges)
shows a run.

## See also

- [The turborel Command](01-turborel.md), for the command line, importing and the exit status.
- [The Information Schema](../sql/07-information-schema.md), which the describe commands read.
- [Debugging Routines](../user/11-debugging.md), for `\debug`.
