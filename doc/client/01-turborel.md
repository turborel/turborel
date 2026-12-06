# The turborel Command

[Contents](README.md)

![The icon of turborel](../images/turborel-icon.svg)

## Synopsis

```
turborel [options]
```

`turborel` connects to a Turborel server and runs SQL there, typed,
given on its command line, or read from files. It shows a query's rows
as a table as they come, and each statement's outcome.

## Options

| Option | Meaning |
|---|---|
| `-h`, `--host HOST` | the server's host, localhost by default |
| `-p`, `--port PORT` | its port, 7422 by default |
| `--socket PATH` | the server's Unix socket instead, or on Windows its named pipe, as `\\.\pipe\turborel` |
| `--tls-mode MODE` | how TLS is used over TCP, `disable` (plain TCP), `prefer`, `require`, `verify-ca` or `verify-full`, by default TURBOREL_TLS_MODE's or `verify-full` ([TLS by mode](#tls-by-mode)) |
| `--tls FILE` | trust the certificate authorities of the PEM file FILE, by default TURBOREL_TLS_ROOTS's |
| `--tls-system-roots` | trust the platform's certificate authorities too, or alone without `--tls` |
| `--channel-binding MODE` | whether a password's SCRAM binds the TLS carrying it, `disable`, `prefer` or `require`, by default `require` where the mode verifies the server and `prefer` elsewhere |
| `--server-name NAME` | the name the server's certificate is checked against, the host by default |
| `--certificate FILE` | over TLS, present the certificate chain of the PEM file FILE |
| `--key FILE` | the private key of that certificate, in the PEM file FILE |
| `--tls-least-version VERSION` | over TLS, take TLS 1.2 too when VERSION is `1.2`; TLS 1.3 alone by default |
| `--tls-key-exchange GROUPS` | over TLS, offer the key exchange groups GROUPS, by commas, in order, X25519MLKEM768, X25519, SECP256R1 and SECP384R1 by default ([Versions and key exchange](../operator/06-network.md#versions-and-key-exchange)) |
| `-U`, `--user NAME` | who connects, the user of the environment by default |
| `-d`, `--database NAME` | the database, of those the server serves, by default TURBOREL_DATABASE's or the server's own *(extension)* ([Several databases in one server](../operator/03-databases.md#several-databases-in-one-server)) |
| `--role NAME` | the role the session sets as it signs in, as SET ROLE of it would, by default TURBOREL_ROLE's or the user's default role; refused with SQLSTATE 0P000 if not granted *(extension)* ([Default role](../operator/05-users.md#default-role)) |
| `-W`, `--password` | prove it by a password, typed without its echo |
| `-c`, `--command SQL` | run SQL's statements, more than once for more |
| `-f`, `--file FILE` | run FILE's statements, more than once for more |
| `--stop-on-error` | end the run at the first statement that fails |
| `--null TEXT` | show a null value as TEXT, and import a field written TEXT as null, by default nothing |
| `--import FILE` | insert FILE's rows into the table `--table` names, more than once for more, in turn with `-c` and `-f` ([Importing](#importing)) |
| `--table NAME` | the table rows are imported into |
| `--format FORMAT` | how an imported file is written: `csv`, the default, or `tsv` |
| `--header` | an imported file's first line names the columns of its fields |
| `--delimiter CHAR` | the character between an imported file's fields, by default a comma for `csv` and a tab for `tsv` |
| `--batch ROWS` | commit each ROWS rows imported, 1000 by default, or 0 for all at once |
| `--skip-bad-rows` | tell a row that fails to import, and import the rest |
| `--jobs N` | import each file over N connections at once, each a contiguous range of it, 1 by default ([Importing](#importing)) |
| `--connect-timeout SECONDS` | wait at most SECONDS to connect, begin TLS and for each step of the login, 30 by default, or 0 for no limit |
| `--read-timeout SECONDS` | wait at most SECONDS for each reply of the server, by default 0 for no limit, as a statement may run long |
| `-v`, `--set NAME=VALUE` | set a variable before the first statement ([Variables](02-turborel-commands.md#variables)) |
| `-1`, `--single-transaction` | run every statement in one transaction, committed if all succeed, rolled back if any fails |
| `-e`, `--echo` | write each statement before it runs |
| `-q`, `--quiet` | write no `OK` after a statement that is not a query |
| `--safe-updates` | refuse an UPDATE or DELETE without WHERE |
| `-A`, `--unaligned` | write rows unaligned, their values between the separator ([Output formats](02-turborel-commands.md#output-formats)) |
| `-B`, `--tab-separated` | write rows tab-separated, after a line of the columns' names, without a count |
| `--csv`, `--html`, `--json` | write rows as CSV, an HTML table, or a JSON array |
| `--style STYLE` | `aligned`, `wrapped`, `unaligned`, `csv`, `html`, `json` or `tabs` |
| `--border N` | 0, 1 or 2 lines about aligned rows, 1 by default |
| `-F`, `--separator TEXT` | what is between unaligned values, `\|` by default |
| `-t`, `--tuples-only` | write the rows alone, without the columns' names or the count |
| `-x`, `--expanded` | write each row as lines of a column's name and value |
| `--auto-expanded` | expand only a row wider than the screen |
| `--help` | print the usage |
| `--version` | print the release |

A password may be given in the environment variable TURBOREL_PASSWORD
instead of typed. The client proves it by SCRAM-SHA-256 and never sends
it ([Passwords](../operator/05-users.md#passwords)).

The client proves a password only over TLS, a Unix socket or a named
pipe. Over plain TCP it refuses to begin, and connects to nothing
(SQLSTATE 28000). Over a named pipe, `--read-timeout` does not apply,
and once the pipe is open the client waits on it as long as it must.

## TLS by mode

Over TCP the client verifies the server by default. It connects over TLS
and checks that the server's certificate is signed by an authority it
trusts and is of the name it connects to, the mode `verify-full`.
`--tls-mode`, or TURBOREL_TLS_MODE, names a weaker mode knowingly, as
the client library's `tls_mode` does
([TLS by mode](04-library-connections.md#tls-by-mode)). `require`
encrypts without checking who signed the certificate, `prefer` falls
back to plain TCP when the server offers no TLS, and `disable` is plain
TCP. A Unix socket or a named pipe takes no TLS whatever the mode.

A server whose certificate does not verify, or that offers no TLS, is
refused, and so is a client that trusts no authority. Each refusal says
what to do.

```
turborel: SQLCODE -919 (SQLSTATE 08006): the TLS handshake failed: invalid peer certificate: UnknownIssuer; the server's certificate does not verify: trust the authority that signed it by tls_roots (the turborel command's --tls FILE), or choose a weaker tls_mode knowingly (--tls-mode), as require, which encrypts without verifying
```

A server of one's own gets a certificate a client verifies from
`turboreld --dir DB tls init`, and the client trusts it by `--tls
DB/tls/ca.pem` ([TLS](../operator/06-network.md#tls)). The typed
session's banner says "over TLS" of a connection that is. The manual's
other examples leave out the options that reach the server.

Over TLS the client trusts the authorities of the file `--tls` names,
and only them, unless `--tls-system-roots` asks for the platform's too.
These are the keychain's on macOS, the system store's on Windows, and
the system's bundle elsewhere. If the environment sets SSL_CERT_FILE or
SSL_CERT_DIR, the authorities of the files they name are taken instead.

The platform's authorities are never trusted unless asked for. A
platform trusts many authorities, any of which could certify a server of
any name, while a server of one's own is usually certified by an
authority of one's own. A platform's store that cannot be read, or holds
no certificate, is a failure that says so.

```
turborel: SQLCODE -919 (SQLSTATE 08006): cannot trust the platform's certificate authorities: it holds none
```

The client takes TLS 1.3 alone, and offers the hybrid X25519MLKEM768
first, then the curves alone. `--tls-least-version 1.2` lets it take TLS
1.2 of a server that has no TLS 1.3, and `--tls-key-exchange` names the
groups it offers, as `MLKEM1024` alone for a server that takes only
ML-KEM-1024. Like `--server-name`, `--certificate` and `--key`, each is
of TLS, and is refused with `--tls-mode disable` or `--socket`.

Without a password, a certificate presented by `--certificate` and
`--key` together, over TLS, proves the user
its common name names, to a server that asks for one
([Certificates](../operator/05-users.md#certificates)). With a password,
the password proves the user, and the certificate is still presented.
Without either, the client asks the server to trust it as the user it
names. A server does so only for a client of its own machine, and only
if its setting SERVER.TRUST_LOCAL is ON. It is OFF by default ([Trusted
local clients](../operator/05-users.md#trusted-local-clients)).

## Typed sessions

Without `-c` or `-f`, the client reads statements from its standard
input. Typed at a terminal, it begins with a banner, of its release and
the server's. It prompts for each statement with `turborel>`, and with
`turborel-` for a line that goes on with one begun. A statement runs
once a semicolon ends it. The end of input, Ctrl-D (on Windows Ctrl-Z
then Enter), quits.

```
turborel 0.1.0, the command-line client
Copyright 2026, Turborel Inc.
Distributed under the BSD-2-Clause Plus Patent License.

Connected to turborel 0.1.0 at localhost:7422 over TLS, as ANN.
End each statement with a semicolon; end of input (Ctrl-D) quits.

turborel> SELECT ID, NAME
turborel-   FROM STAFF
turborel-  WHERE ID < 3;
           ID | NAME
--------------+--------------------------------
            1 | Ada
            2 | Grace
(2 rows)
turborel>
```

A statement's outcome is shown after it. It is the statement's rows, or
`OK`, or a warning or error with its SQLCODE, SQLSTATE and message, and
where in the statement it is.

```
turborel: SQLCODE -103 (SQLSTATE 42000): table ANN.NOPE is not defined [X3.135-1986 §5.4 SR5] (at character 14)
OK, with a warning: SQLSTATE 01007
```

A query that completes with a warning, as a set function that leaves out
a null does, says so after its count of rows, as `(1 row, with a
warning: SQLSTATE 01003)`.

Lines are typed with the client's own line editor, kept in a history
and completed by Tab, and may hold backslash commands, done by the
client itself ([Working in the turborel Command](02-turborel-commands.md)).

A statement left without its semicolon at the end of the input runs as
the input ends. Semicolons in strings, delimited identifiers and
comments do not end a statement.

## Running files and commands

`-c` and `-f` run their statements, each in the order given, in one
session, and then the client ends, as in `turborel -c "SELECT ..." -f
setup.sql -c "COMMIT"`. Input piped to the client runs the same way,
without banner or prompts. A statement that fails is told, and the run
goes on, unless `--stop-on-error` ends it there. A statement canceled
ends the run, with exit status 1, whether Ctrl-C canceled it, or another
session by CANCEL CONNECTION, or STATEMENT.TIMEOUT_MS
([Interrupting a statement](#interrupting-a-statement)).

```
$ turborel -U ann -f run.sql
-----
   1
(1 row)
turborel: SQLCODE -301 (SQLSTATE 22012): a divisor shall not be 0 [X3.135-1986 §5.9 GR5]

-----
   2
(1 row)
$ echo $?
1
```

A transaction a run leaves open is committed as the session ends,
unless SESSION.COMMIT_AT_END is OFF ([Appendix C](../appendix/c-settings.md)). A commit
that fails then, as one of a deferred constraint not satisfied (SQLSTATE
40002), is told, the transaction is rolled back, and the program exits
with 1.

## Timing

A session typed at a terminal, its output on a screen, writes
`Time: N ns` to standard error after each SQL statement, including one
that fails or is canceled. Each statement gets its own time, and the
results on standard output keep their usual format. Nothing else is
timed. Commands given with `-c`, files given with `-f` or included with
`\i`, piped input and output sent to a file or a pipe never show a
time, so a script's output is the same on every run. No option or
command turns timing on or off.

The client measures elapsed time with a monotonic clock, from starting
the statement through receiving its outcome and writing any result rows.
This includes server work, network transfer, formatting and streamed
output, so a slow terminal or a large result increases it. Writing a
failure's diagnostic is not included. It is not a measurement of server
execution alone. Reading SQL input, the initial connection and login,
and `--import` are outside the measurement. The unit shown is the
nanosecond, and the clock's precision depends on the platform.

When the server reports the time it spent on a statement, the line
shows it after the round trip, as in `Time: 9000 ns, server 6000 ns
(waiting 1000 ns, queued 2000 ns)`. Waiting is the time the statement
waited for locks, within the server's time, and queued the time its
request waited for a worker before it began, outside it. Only the parts
the server reports are listed. A server that reports no time leaves
the line as the round trip alone.

## Importing

`--import FILE` inserts the rows of FILE into the table `--table` names,
in its turn among the statements `-c` and `-f` name. A file is CSV, as
RFC 4180 writes it, unless `--format tsv` says it is tab-separated. The
two formats are these.

- CSV has a record a line, ended by CR LF or LF, the last one's ending
  optional. Fields are split at commas, or at the character
  `--delimiter` names, their spaces kept. A field may be enclosed in
  double quotes, and must be to hold the delimiter, a quote or a line
  break. A quote in it is written twice. A quote in a field not
  enclosed, or anything but the delimiter after a closing quote, is
  refused.
- Tab-separated has a record a line, with fields split at tabs and never
  quoted. A field holds no tab and no line break.

A field not enclosed in quotes is null if it is written as `--null`
says. By default that is an empty field, so `1,,x` has a null between,
and `1,"",x` the empty string. Text is UTF-8, and a byte order mark
beginning the file is passed over. A record is at most 16 MiB.

With `--header`, the first line names the columns the fields go into,
each name read as an identifier. So `name` is the column NAME, and
`"Name"`, written in the file as `"""Name"""`, is the column Name. A
column not named takes its default. Without `--header`, each record has
a field for each column of the table, in order.

Each value is cast to its column's type, as a dynamic parameter's is. A
string too long for a character string column is refused (SQLSTATE
22001), not cut. A field for a binary string column, BINARY, VARBINARY
or BLOB, is its octets in hexits, two to each, of either case, as
`\export` writes them. One that is not is refused (SQLSTATE 22018,
SQLCODE -301).

The rows are inserted through one prepared INSERT, `--batch` rows to a
transaction, each batch committed. Where the server grants it, the
client sends them by bulk copy instead, a batch to a copy. Where the
server grants `columns` too, it sends them by column. Each field's text
then goes as it is, and the server parses it into its column's type
([The Native Protocol](05-protocol.md#copycolumns-o)).

An import begins with no transaction active. One a statement before it
left open is refused, as the import would commit it. A row that fails
stops the import. The client tells the record, the line it began on and
why, and how many rows were committed before, and the batch under way is
rolled back. The run then goes on, unless `--stop-on-error` ends it.

With `--skip-bad-rows`, a row that fails, or has too many or too few
fields, is told and skipped, and the rest are imported. A run with a row
skipped exits with 1. A record that cannot be read, as one whose quote
is never closed, stops the import even so.

A table, and a file with a header, imported into it.

```sql
CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, NAME VARCHAR(20), HIRED DATE);
COMMIT;
```

```
OK
OK
```

```
$ cat staff.csv
id,name,hired
1,Ada,1980-01-02
2,"Hopper, Grace",
$ turborel -U ann --import staff.csv --table STAFF --header
OK, 2 rows imported
```

A row that fails stops the import, and its batch is rolled back. Told
to, the client skips it, and imports the rest.

```
$ cat more.csv
3,Eve,1999-12-31
4,Bob,someday
5,Carol,2001-05-06
$ turborel -U ann --import more.csv --table STAFF
turborel: more.csv: record 2, line 2: SQLCODE -301 (SQLSTATE 22018): 'someday' is no DATE literal's string [ISO/IEC 9075:1992 §6.10 GR9a ii, GR10a ii, GR11a ii]; 0 rows committed, 1 rolled back
$ turborel -U ann --import more.csv --table STAFF --skip-bad-rows
turborel: more.csv: record 2, line 2: SQLCODE -301 (SQLSTATE 22018): 'someday' is no DATE literal's string [ISO/IEC 9075:1992 §6.10 GR9a ii, GR10a ii, GR11a ii]; skipped
OK, 2 rows imported, 1 skipped
```

```sql
SELECT ID, NAME, HIRED FROM STAFF ORDER BY ID;
```

```
           ID | NAME                 | HIRED
--------------+----------------------+------------
            1 | Ada                  | 1980-01-02
            2 | Hopper, Grace        | NULL
            3 | Eve                  | 1999-12-31
            5 | Carol                | 2001-05-06
(4 rows)
```

With `--jobs N`, a file is imported over N connections at once. The
file is split into N ranges of about equal size, each a run of whole
lines, the first beginning after the header. Each connection imports
its own range as an import of its own, so the server loads them side
by side. Each job reads the header too, and
a record it tells is told by its line in the whole file. The rows said
are those of every job. A job that fails stops the others at their next
record, and the import is told by the first in the file that failed,
with the rows every job committed and rolled back. The batches each job
committed are kept, as they are of an import on one connection.

A range begins just after a line break. A CSV file whose quoted field
holds a line break where the file would be split cannot be imported so,
as neither job could read the record whole. The client finds this
before any row is committed, and refuses the import, saying to use
`--jobs 1`. Standard input, and any file that is not a regular one,
cannot be read in ranges, so with `--jobs` above 1 it is refused. Each
job's connection proves its user as the first did, by the password
typed for the first, not asked for again. Ctrl-C cancels every job, and
the import is told once, with the rows the jobs committed.

```
$ cat later.csv
id,name,hired
6,Dan,2003-03-04
7,Fay,2004-05-06
8,Gus,
9,Hal,2005-07-08
$ turborel -U ann --import later.csv --table STAFF --header --jobs 2
OK, 4 rows imported
```

## Connections

The client connects as it starts, and its connection is the default one.
[CONNECT](../sql/statements/connect.md), [SET
CONNECTION](../sql/statements/set-connection.md) and
[DISCONNECT](../sql/statements/disconnect.md) make others, choose among
them and end them. The client runs these statements itself, as the
SQL-agent. A connection CONNECT makes is to an address, and proves its
user as the first did, a typed password being asked for again.

## Interrupting a statement

Ctrl-C cancels the statement running. The server stops it, and it fails
with SQLCODE -920, SQLSTATE TB920, undone as a statement that fails is.
In a typed session the client then prompts again, and a run of `-c`,
`-f` or piped input ends there, with exit status 1. It ends so too when
another session cancels the statement by CANCEL CONNECTION, or it runs
past STATEMENT.TIMEOUT_MS, which fail it alike. Before the client has connected, Ctrl-C
ends it. A cancel the server does not answer within 10 seconds is given
up, and Ctrl-C may be pressed again.

A server that does not answer within `--read-timeout` loses the
connection, and the statement fails.

```
turborel: SQLCODE -919 (SQLSTATE 08006): cannot receive: the server did not answer in time (Resource temporarily unavailable (os error 35))
```

```
turborel: SQLCODE -920 (SQLSTATE TB920): the statement was canceled
```

## Packages

`turborel extension COMMAND` manages the packages of installed extensions in a
server's plug-in directory, on the server's machine, and needs no
connection. Turborel has no registry. A package is a `.tbx` file the
operator copies to the machine. The command also starts and packs a
plug-in's project for its author. [Packages](09-plugins-packages.md)
describes packages, every command and its options, and [Writing a
Plug-in](08-plugins-sdk.md) walks through a project.

```
turborel extension install FILE|DIR... [--lock FILE]
turborel extension remove NAME
turborel extension autoremove
turborel extension list
turborel extension info NAME
turborel extension license NAME
turborel extension verify
turborel extension why NAME
turborel extension lock export FILE
turborel extension new NAME [--kind KIND]... [--dir DIR] [--sdk DIR]
turborel extension pack [DIR] [--key FILE] [--out FILE]
turborel extension keygen --out FILE
```

```
turborel extension list --set PLUGINS.DIRECTORIES=/var/lib/turborel/plugins
```

## Exit status

The exit status is 0 if every statement and import succeeded. It is 1
if one failed, an import skipped a row, the client could not connect,
or its command line is wrong. It is 2 if the connection was lost, 3 if
STOP_ON_ERROR ended a run at a statement that failed, and 130 if Ctrl-C
ended it before it connected.

`turborel admin` exits with 0 if its command succeeded, 1 if it failed,
and 2 if the connection was lost. `turborel extension` and `turborel
range` exit with 0 if their command succeeded and 1 if it failed.

```
$ turborel -p 1 -U ann --tls ca.pem -c "VALUES 1"
turborel: SQLCODE -919 (SQLSTATE 08006): cannot connect: Connection refused (os error 61)
$ echo $?
1
```

A server's refusal is told as the server gave it, and the command tries
no other address of the host after one. A refusal of SQLSTATE 08T01, as
of a database its node's operator holds REFUSED, is not to be retried,
and its message is the operator's
([A hold on a database](../operator/03-databases.md#a-hold-on-a-database)).

```
$ turborel -U ann -c "VALUES 1"
turborel: SQLCODE -919 (SQLSTATE 08T01): The account is suspended. Call support to restore it.
```

## See also

- [Working in the turborel Command](02-turborel-commands.md), for the backslash commands and the line editor.
- [The Client Library](03-library.md), which the command connects with.
- [Connections](../operator/06-network.md) and [Users and Authentication](../operator/05-users.md), for the server's side of connecting.
- [Packages](09-plugins-packages.md), for `turborel extension`.
