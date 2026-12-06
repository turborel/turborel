# Running the Server

[Contents](README.md)

![The icon of turboreld](../images/turboreld-icon.svg)

## The turboreld command line

```
turboreld (--dir PATH | --memory) [options]
turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... [--password-file FILE] user COMMAND
turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... alone
turboreld --dir PATH [--keys DIR] reseal AUTH.TABLE
turboreld --dir PATH [--keys DIR] rekey
turboreld --dir PATH tls init [--name NAME]... [--valid-years N]
turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... --discard-journal ID
turboreld --dir PATH [--keys DIR] [--config FILE] [--set NAME=VALUE]... --restore TARGET [--backup ID]
          [--archive TARGET] [--until-time 'YYYY-MM-DD HH:MM:SS' | --until-lsn N | --until-point NAME]
turboreld [--keys DIR] [--config FILE] [--set NAME=VALUE]... --verify-backup TARGET [--backup ID]
```

| Option | Meaning |
|---|---|
| `--dir PATH` | serve the database kept in the directory PATH, made if there is none |
| `--memory` | serve a database kept in memory, lost when the server stops |
| `--owner NAME` | make NAME the database's first user and owner, if it has no owner as the server starts, its password typed or read from standard input or `--password-file`; a database that has an owner keeps it ([Users and Authentication](05-users.md#the-owner-as-the-server-starts)) |
| `--password-file FILE` | read the password of `--owner`, `user add`, `user password` or `user recover` from FILE, all of it but one line end at its close; refused if others may read it, on Unix ([Users and Authentication](05-users.md#passwords-from-a-file)) |
| `--set NAME=VALUE` | set the database's setting NAME as the server starts, kept with the database; more than once for more |
| `--config FILE` | set the database's settings FILE gives, as `--set` does; a setting `--set` gives too is set as `--set` gives it ([Configuration files](#configuration-files)) |
| `--log FILE` | append the event log, a line of JSON each event, to FILE; standard error by default ([Diagnostics](08-diagnostics.md)) |
| `--keys DIR` | the encryption keys, a file in DIR each ([Encryption](07-encryption.md)) |
| `--checksum-key NAME` | the key of `--keys` that HMAC-SHA-256 checksums are keyed by ([Encryption](07-encryption.md#checksums)) |
| `--help` | print the usage |
| `--version` | print the release |

The commands do these things.

- `user COMMAND` manages the users of a database no server holds
  ([Users and Authentication](05-users.md)). On a member of a replica
  group, stopped, `user recover` alone is taken, and stages the owner's
  new password for the group
  ([Replication](09-replication.md#recovering-the-owners-password)).
- `alone` takes a member of a replica group, stopped, out of its group,
  to start as a new group of one that keeps its data
  ([Replication](09-replication.md#taking-a-member-out-as-a-group-of-one)).
- `reseal AUTH.TABLE` seals a table's rows again through the encodings
  the table names, so a key it named before may be retired
  ([Encryption](07-encryption.md#retiring-a-key)).
- `rekey` writes the database's files again, at once, in the formats
  STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name
  ([The files' formats](07-encryption.md#the-files-formats)).
- `tls init` makes the database a certificate authority of its own and
  a certificate it signs for the server, of this machine's loopback and
  each `--name`, valid for `--valid-years`, 2 by default, and turns
  SERVER.TLS on with them, so a client trusting PATH/tls/ca.pem verifies
  the server by its default
  ([TLS](06-network.md#tls)). PATH/tls is the node's own, which no
  backup or member fetching the database takes.
- `--discard-journal ID` gives up the journal ID of a database kept in
  a store, refused with SQLSTATE TBS02 for want of it, and opens the
  database as its newest manifest holds it, without the commits the
  journal acknowledged since. It logs `journal_discarded` and closes the
  database. Nothing else gives a journal up
  ([A journal for commits](12-stores.md#a-journal-for-commits)).
- `--restore` restores a backup of TARGET into PATH, a directory not
  there yet. `--verify-backup` checks a backup without restoring it.
  Either takes the one `--backup` names. Otherwise `--verify-backup`
  takes the newest backup, and `--restore` the newest that ended before
  its `--until` option's point, or the newest for none. `--archive` and
  an `--until` option recover it to a point in time, and the line
  printed names the backup and why it was taken
  ([Backups and Recovery](10-backups.md)). Of the settings `--set` and
  `--config` give, `--verify-backup` reads PLUGINS.HOST alone, for the
  host plug-in that serves a target's scheme. `--restore` reads
  PLUGINS.HOST too, and with STORAGE.STORE given it restores into PATH's
  space of that store, taking STORAGE.CACHE_BYTES too
  ([Restoring into a store](12-stores.md#restoring-into-a-store)).

The settings `--set` sets, and those of a `--config` file, are those of
[Appendix C](../appendix/c-settings.md), set as
[Configuration files](#configuration-files) tells.

A setting fixed when the database is made (TAKES_EFFECT CREATION,
[Settings](04-settings.md#when-a-change-takes-effect)) takes the value
given when `--dir` names a directory of no database, which the server
then makes. For a directory that holds a database already, it may be
given only as the database was made, and then it changes nothing. Given
otherwise, the database is not opened, and the server does not start.

```
$ turboreld --dir /var/lib/turborel/main --set STORAGE.PAGE_BYTES=4096
turboreld: cannot open /var/lib/turborel/main: SQLCODE -910 (SQLSTATE TB910): the database was created with STORAGE.PAGE_BYTES = 8192, fixed then: it cannot be 4096
```

With `--memory`, no directory holds the database, so a setting fixed
when it is made is refused, and the server does not start.

```
$ turboreld --memory --set STORAGE.PAGE_BYTES=4096
turboreld: cannot set STORAGE.PAGE_BYTES: it is fixed when a database is created in its directory, and --memory keeps it in memory
```

## Configuration files

`--config FILE` names a file of settings. Each is set as the server
starts, as `--set` sets it. Those read as the database opens are set
before it opens, and the others after, and each is kept with the
database.

The file is a source of the database's settings, not a configuration of
its own. Each key names a setting of
[Appendix C](../appendix/c-settings.md), and each value is the setting's. A
setting given by the file and by `--set` too is set as `--set` gives it,
so the command line wins. The options of the command line, as `--dir`,
`--log` and `--keys`, say where the database, its event log and its
keys are, not how the database behaves. They are not in the file.

```toml
# The settings of the main database's server, set as it starts.
[SERVER]
HOST = ["127.0.0.1"]
PORT = 7422
WORKERS = 2
SHUTDOWN_TIMEOUT_MS = 5_000
SCRAM_WITHOUT_TLS = false

[STORAGE]
PAGE_BYTES = 16_384        # fixed as the database is made
POOL_BYTES = 67_108_864
```

```
$ turboreld --dir /var/lib/turborel/main --config /etc/turborel/main.toml
turboreld: listening at 127.0.0.1:7422
```

The file is in a subset of TOML 1.0, and what it reads means what TOML
means. A setting's name is the key of the last table header and the
pair's own key, joined by periods. So `PORT = 7422` under `[SERVER]` sets
SERVER.PORT, as `SERVER.PORT = 7422` does before the first header. A
name is in any case, as setting names are. A value is written in one of
these forms.

| Written | Is |
|---|---|
| `"text"`, `'text'` | a character string |
| `7422`, `-1`, `16_384` | a whole number, of 64 bits |
| `0.5`, `1e3`, `-2.5E-2` | an approximate number, finite |
| `true`, `false` | ON, OFF |
| `["a", 'b']` | the strings joined by commas, `a,b`, for a setting that takes a list, as SERVER.HOST and STORAGE.ENCODINGS do; `[]` for none |

In the notation of SQL's standard, the subset is this.

```
<configuration file> ::= [ <line> [ { <newline> <line> }... ] ]
<line> ::= [ <blank> ] [ <table header> | <key value pair> ] [ <blank> ] [ <comment> ]
<table header> ::= <left bracket> [ <blank> ] <key> [ <blank> ] <right bracket>
<key value pair> ::= <key> [ <blank> ] <equals operator> [ <blank> ] <value>
<key> ::= <simple key> [ { [ <blank> ] <period> [ <blank> ] <simple key> }... ]
<simple key> ::= <bare key> | <basic string> | <literal string>
<bare key> ::= { <ASCII letter> | <digit> | <underscore> | <minus sign> }...
<value> ::= <basic string> | <literal string> | <integer> | <float> | <boolean> | <array>
<basic string> ::= <double quote> [ { <basic character> | <escape> }... ] <double quote>
<escape> ::= <reverse solidus>
      { b | t | n | f | r | <double quote> | <reverse solidus>
      | u <hex digit>4 | U <hex digit>8 }
<literal string> ::= <quote> [ <literal character>... ] <quote>
<integer> ::= [ <sign> ] <whole digits>
<whole digits> ::= 0 | <nonzero digit> [ { [ <underscore> ] <digit> }... ]
<float> ::= <integer> { <fraction> [ <exponent> ] | <exponent> }
<fraction> ::= <period> <digits>
<exponent> ::= { e | E } [ <sign> ] <digits>
<digits> ::= <digit> [ { [ <underscore> ] <digit> }... ]
<boolean> ::= true | false
<array> ::= <left bracket> <array blank>
      [ <string> [ { <array blank> <comma> <array blank> <string> }... ]
      <array blank> [ <comma> <array blank> ] ] <right bracket>
<string> ::= <basic string> | <literal string>
<array blank> ::= [ { <space> | <tab> | <newline> | <comment> }... ]
<blank> ::= { <space> | <tab> }...
<comment> ::= <number sign> [ <comment character>... ]
<newline> ::= <line feed> | <carriage return> <line feed>
```

A `<basic character>` is any character but a double quote, a reverse
solidus, and a control character other than tab. A `<literal character>`
is any but a quote and such a control character. A
`<comment character>` is any but such a control character and a newline.
A string is on one line, and a string of an array holds no comma. A `<hex digit>4` is
four hexadecimal digits, of a Unicode scalar value. A leading byte order
mark is passed over.

The rest of TOML is refused. That covers multi-line strings, integers
other than decimal, infinite and not-a-number floats, dates and times,
arrays of anything but strings, inline tables, and arrays of tables. A
setting or a table header given twice is refused too.

The file is read, and each of its keys checked to name a setting, before
any setting is set. What is wrong is told with the file's path, line and
column, and the server does not start.

```
$ turboreld --dir /var/lib/turborel/main --config /etc/turborel/main.toml
turboreld: /etc/turborel/main.toml:3:1: no setting is named STORAGE.NO_SUCH
```

A value its setting does not take is told the same way, as `--set`'s
is, as in `/etc/turborel/main.toml:1:1: cannot set SERVER.WORKERS: ...`.

## Starting and stopping

```
$ turboreld --dir /var/lib/turborel/main --set SERVER.HOST=0.0.0.0
turboreld: listening at 0.0.0.0:7422
```

The server opens the database, recovering it if it stopped without
closing ([Databases](03-databases.md)). Once it takes connections it
says where it listens, and the event log tells it first, as `listening`.
By then it hears SIGHUP, SIGTERM and Ctrl-C ([Signals](#signals)), so a
supervisor may rotate the event log, or stop the server cleanly, as soon
as it is told.

By default the server listens at 127.0.0.1, port 7422. Only clients of
its own machine reach it, and each proves it is a user.

One server holds a database at a time. Another server started on the
same directory, or a user command, is refused while one does.

```
turboreld: cannot open /var/lib/turborel/main: SQLCODE -915 (SQLSTATE TB915): /var/lib/turborel/main/lock is locked: another process, or another database of this one, holds it
```

## Signals

Ctrl-C, or SIGTERM on Unix, stops the server. It takes no new
connections. Each connection finishes the statement it runs, and its
transaction is rolled back. The database is then closed cleanly, which
the event log tells as `stopping`, then `closed`. Each database the
server serves beside its default is closed too, after its connections
([Several databases in one server](03-databases.md#several-databases-in-one-server)). The replies of the
request a connection runs are sent whole before it closes. A request its
client sent behind that one is not run, and the client is told so.

```
turborel: SQLCODE -919 (SQLSTATE 08006): the server is stopping
```

A statement that runs on is given SERVER.SHUTDOWN_TIMEOUT_MS, 30,000
milliseconds by default, or 0 for no limit. Past it, or at a second
Ctrl-C or SIGTERM, the server hurries, which the event log tells as
`stop_hurried`. The statement each session runs is canceled, as a
client's cancel does. Every connection is closed, its transaction rolled
back, and the database is then closed cleanly. Here the server is
started with a timeout of five seconds.

```
$ turboreld --dir /var/lib/turborel/main --set SERVER.SHUTDOWN_TIMEOUT_MS=5000
turboreld: listening at 127.0.0.1:7422
```

A server killed without closing, as by SIGKILL or a crash, loses no
committed transaction. The database is recovered as it is next opened.

SIGHUP, on Unix, opens the `--log` file again, for the default and for
each database served beside it. A log rotation moves the file away, then
sends SIGHUP, and the lines after go to a new file at the same path, readable by the server's user alone
([Diagnostics](08-diagnostics.md#rotating-the-event-log)). SIGHUP also takes
TLS's certificate, key and client authorities again from their files, so
a certificate renewed in place secures the connections after
([TLS](06-network.md#tls)), and those each replica presents to its group's
other members ([Certificates of the members](09-replication.md#certificates-of-the-members)).
It has each database served count again the processors the server may
run on. They are those its threads may run on, as `taskset -a -p` gives
them, within its control group's cpuset, and no more than the group's
quota. A thread held to one processor is taken as placed there and not
counted, and if every thread is, the processors the server started on
are counted. To hold a running server to one processor, narrow its
control group's cpuset or quota. The default of SERVER.WORKERS and the threads parallel
statements use follow the count, so a container given more or fewer
processors uses them without a restart
([Limits on connections](06-network.md#limits-on-connections)).
SIGHUP reads each database's
configuration file again for its hold, DATABASE.HOLD and
DATABASE.HOLD_MESSAGE, `--config` for the default and `turboreld.toml`
for one served beside it, and sets it as the file now says, a value
`--set` gave kept and one the file no longer names put back to its
default ([A hold on a database](03-databases.md#a-hold-on-a-database)).
It takes BACKUP.TARGETS again the same way, the targets backups may name
([Where backups may go](10-backups.md#where-backups-may-go)), and
USERS.PINNED, the users no statement changes the sign-in of
([Pinned users](05-users.md#pinned-users)), a line taken out pinning no
one, a page node's CLUSTER.RANGES, CLUSTER.DROP_RANGES and seed
settings, which it acts on within a tick, a seed setting and
CLUSTER.DROP_RANGES taken only as their lines change
([Adding and dropping ranges](14-cluster.md#adding-and-dropping-ranges)),
and its CLUSTER.RANGE_STORES, for the ranges it has not placed yet
([Ranges of different owners](14-cluster.md#ranges-of-different-owners)).
A file that cannot be read, or a value refused, leaves the hold as it
was and is told in the event log as a failure. It does not stop the
server. Windows has no such signal. There the event log is rotated with
the server stopped, TLS's files are taken again as their settings
change, and a hold, BACKUP.TARGETS, USERS.PINNED or
CLUSTER.RANGE_STORES is changed by a restart.

The server follows its machine's memory with no signal, the least of
its container's limit and the physical memory, read each second. Each
database served takes an equal share of it, its budget, buffer pool,
cache, work area and the system's cache the planner prices sized of
that share, and a lowered limit gives the memory freed back to the
system ([Following a memory limit](04-settings.md#following-a-memory-limit)).
As it starts it raises its soft limit of open files to the hard limit,
as SERVER.OPEN_FILES_LIMIT asks, sizes the files each database holds
open of the limit it then holds, and refuses a connection past what
that limit leaves room for ([Open files](03-databases.md#open-files)).

The server's threads are named `turborel-server-<n>`, with at most
SERVER.WORKERS running a statement at once
([Limits on connections](06-network.md#limits-on-connections)), and the
thread that writes the event log is `turborel-server-log`. The server
has one I/O thread for every two processors it may run on as it
starts, its affinity within its control group's quota, so under a quota
of one processor on a larger machine it has one, and its threads do not
spend the quota early in each period and wait out the rest. A quota
raised while it runs gives its workers the processors added, and its
I/O threads stay as they started. A thread of the server's that no
connection keeps and that runs nothing is let go after ten seconds, so
the threads the busiest moment made do not stay. The
database's own threads are told in
[Background work](03-databases.md#background-work).

## Thread stacks

Every thread Turborel makes has a stack of 8 MiB, the server's, the
database's and the command-line client's alike. A statement is checked,
planned and run by recursion over its parts, and each recursion has a
limit ([Appendix D: Limits](../appendix/d-limits.md#nesting)). The size
is twice the most the deepest statements those limits allow were
measured to need, on Linux, macOS and Windows. So no valid statement
runs out of stack, and one past a limit is refused with SQLCODE -900
instead. The size is no setting, and RUST_MIN_STACK and the system's
limit on stacks do not change it. A stack is address space set aside,
and a thread uses only what it touches, so a server of many threads
holds far less memory than their stacks add up to.

## See also

- [Installing](01-installing.md)
- [Databases](03-databases.md)
- [Settings](04-settings.md)
- [Diagnostics](08-diagnostics.md)
- [Appendix C: Settings](../appendix/c-settings.md)
