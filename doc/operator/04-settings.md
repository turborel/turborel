# Settings *(extension)*

[Contents](README.md)

## Scopes

A setting has the database's value, kept with the database, and may have
a session's own. A session's value of a setting a session may set stays
above the database's for that session alone. The server's settings,
SERVER.*, are the database's too, and are kept with it.
[Appendix C](../appendix/c-settings.md) lists every setting, its default,
what values it takes, and when a change takes effect.

## SET DATABASE

The database's value is set as the server starts, by `--set NAME=VALUE`
or a [configuration file](02-turboreld.md#configuration-files). On a
running server its owner sets it in SQL, and a holder of OPERATOR sets
the operator's settings, those that bound the node's disk, memory,
files, threads and connections, what it tells and the TLS its clients
meet, DATABASE.READ_ONLY among them. A node's hold is the exception.
SQL never sets DATABASE.HOLD or DATABASE.HOLD_MESSAGE, and the program
sets the message before the hold, as it starts and on SIGHUP, so no
client is refused without it. A program that embeds the database and
sets both does the same
([A hold on a database](03-databases.md#a-hold-on-a-database)).

A value `--set` or the file gives in digits is a whole number, and a
text setting given one takes its digits as its text, so
`--set CLUSTER.RANGES=1` names range 1 and `--set REPLICATION.LISTEN=7423`
is the text 7423. A number's setting keeps the number, and a choice takes
the digits only if they are one of its words. A value `--set` gives in
digits, a period and digits is an exact number of that text, so a text
setting or a choice takes the text as written, and
`--set SERVER.TLS_LEAST_VERSION=1.2` is the word 1.2. In SQL a text
setting takes a character literal.

BACKUP.TARGETS, the locations BACKUP DATABASE and RESCAN BACKUP TARGET
may name, is the node operator's too. It is given by `--set` or the
configuration file, SIGHUP takes it again from the file, and SQL never
sets it, so it holds the owner as it holds every user. Empty allows every
target. SET DATABASE of an ARCHIVE.TARGET it does not hold is refused
with SQLSTATE 42T02
([Where backups may go](10-backups.md#where-backups-may-go)).

USERS.PINNED, the users whose sign-in and protection no SQL statement
changes, is the node operator's alike. It is given by `--set` or the
configuration file, SIGHUP takes it again from the file, and SQL never
sets it, so the owner cannot unpin a user. Empty pins none. A change holds
at once ([Pinned users](05-users.md#pinned-users)).

```sql
SET DATABASE LOCKS.WAIT = 'OFF';
SET DATABASE SERVER.MAX_CONNECTIONS TO 512;
SET DATABASE LOCKS.WAIT = DEFAULT;
```

```
OK
OK
OK
```

DEFAULT gives a setting its default again. A session sets its own value
with [SET](../sql/statements/set-setting.md). The owner sets the
database's ([SET DATABASE](../sql/statements/set-database.md)), and a
holder of OPERATOR sets the operator's settings so
([Running the database without the owner](05-users.md#running-the-database-without-the-owner)).

## When a change takes effect

INFORMATION_SCHEMA.SETTINGS tells when a change of each setting takes
effect, in its column TAKES_EFFECT, by one of five values. Appendix C
says the same in words.

| TAKES_EFFECT | Appendix C | When | Of |
|---|---|---|---|
| STATEMENT | at once | for each statement that begins after the change | most |
| TRANSACTION | from the next transaction | for each transaction that begins after the change | LOCKS.WAIT, TRANSACTION.ISOLATION, TRANSACTION.STRICT |
| CONNECTION | from the next connection | for each connection the server takes after the change, and REPLICATION's and SERVER.TLS_KEY_EXCHANGE's for each link a member makes or takes after it | SERVER.COMPRESSION_MIN_BYTES, SERVER.MAX_MESSAGE_BYTES, SERVER.TLS_CERTIFICATE, SERVER.TLS_KEY, SERVER.TLS_CLIENT_CA, SERVER.TLS_LEAST_VERSION, SERVER.TLS_KEY_EXCHANGE, SERVER.SCRAM_WITHOUT_TLS, SERVER.KEEPALIVE_*, REPLICATION.CA, REPLICATION.TLS_CERTIFICATE, REPLICATION.TLS_KEY |
| START | at the next start | as the server next starts, or the database is next opened | SERVER.HOST, SERVER.PORT, SERVER.SOCKET, SERVER.TLS, SERVER.TRUST_LOCAL, SERVER.PASSWORD_ITERATIONS, SERVER.OPEN_FILES_LIMIT, STORAGE.STORE, STORAGE.JOURNAL, PLUGINS.HOST, every CLUSTER setting ([The Cluster](14-cluster.md)), and every REPLICATION setting but REPLICATION.READ_AFTER and those of the members' certificates ([Replication](09-replication.md)) |
| CREATION | only when the database is made | as the database is made in its directory; fixed after | STORAGE.PAGE_BYTES, STORAGE.CHECKSUM, LOG.SEGMENT_BYTES |

```sql
SELECT SETTING_NAME, TAKES_EFFECT FROM INFORMATION_SCHEMA.SETTINGS
    WHERE TAKES_EFFECT <> 'STATEMENT' ORDER BY TAKES_EFFECT, SETTING_NAME;
```

```
 SETTING_NAME                                                 | TAKES_EFFECT
--------------------------------------------------------------+--------------
 REPLICATION.CA                                               | CONNECTION
 REPLICATION.TLS_CERTIFICATE                                  | CONNECTION
 REPLICATION.TLS_KEY                                          | CONNECTION
 SERVER.COMPRESSION_MIN_BYTES                                 | CONNECTION
 SERVER.KEEPALIVE_IDLE_MS                                     | CONNECTION
 SERVER.KEEPALIVE_INTERVAL_MS                                 | CONNECTION
 SERVER.KEEPALIVE_PROBES                                      | CONNECTION
 SERVER.LOGIN_EVENTS                                          | CONNECTION
 SERVER.MAX_MESSAGE_BYTES                                     | CONNECTION
 SERVER.SCRAM_WITHOUT_TLS                                     | CONNECTION
 SERVER.TLS_CERTIFICATE                                       | CONNECTION
 SERVER.TLS_CLIENT_CA                                         | CONNECTION
 SERVER.TLS_KEY                                               | CONNECTION
 SERVER.TLS_KEY_EXCHANGE                                      | CONNECTION
 SERVER.TLS_LEAST_VERSION                                     | CONNECTION
 LOG.SEGMENT_BYTES                                            | CREATION
 STORAGE.CHECKSUM                                             | CREATION
 STORAGE.PAGE_BYTES                                           | CREATION
 CLUSTER.ADDRESS                                              | START
 CLUSTER.CERTIFICATES                                         | START
 CLUSTER.KEEP_SECONDS                                         | START
 CLUSTER.LISTEN                                               | START
 CLUSTER.LOG_NODES                                            | START
 CLUSTER.LOG_WAIT_MS                                          | START
 CLUSTER.NODE                                                 | START
 CLUSTER.PAGE_NODES                                           | START
 CLUSTER.REQUEST_BYTES                                        | START
 CLUSTER.ROLE                                                 | START
 CLUSTER.STANDBY                                              | START
 CLUSTER.STORE                                                | START
 PLUGINS.HOST                                                 | START
 REPLICATION.LINK_BYTES                                       | START
 REPLICATION.LISTEN                                           | START
 REPLICATION.MEMBERS                                          | START
 REPLICATION.REPLICA                                          | START
 REPLICATION.RETAIN_BYTES                                     | START
 REPLICATION.SEED_ARCHIVE                                     | START
 REPLICATION.SEED_BACKUP                                      | START
 REPLICATION.TICK_MS                                          | START
 REPLICATION.TLS                                              | START
 SERVER.HOST                                                  | START
 SERVER.OPEN_FILES_LIMIT                                      | START
 SERVER.PASSWORD_ITERATIONS                                   | START
 SERVER.PORT                                                  | START
 SERVER.SOCKET                                                | START
 SERVER.TLS                                                   | START
 SERVER.TRUST_LOCAL                                           | START
 STORAGE.JOURNAL                                              | START
 STORAGE.STORE                                                | START
 LOCKS.WAIT                                                   | TRANSACTION
 TRANSACTION.ISOLATION                                        | TRANSACTION
 TRANSACTION.STRICT                                           | TRANSACTION
(52 rows)
```

A setting fixed when the database is made is refused after.

```
turborel: SQLCODE -103 (SQLSTATE 42000): STORAGE.PAGE_BYTES is fixed when the database is created
```

A database kept in memory, as `turboreld --memory` serves, is created in
no directory, so it takes none of them. `--set` of one is refused as the
server starts, and SET DATABASE of one is refused once the database holds
a schema, a table or a log.

A change of a setting taken at the next start waits for that start.
STARTED_VALUE shows the value the server, or the database as it opened,
started with, and IS_PENDING is YES while the value set differs from it.
Of a setting not taken so, or not started yet, STARTED_VALUE is null and
IS_PENDING is NO. A node's setting given as the node runs, as
BACKUP.TARGETS is, takes effect at once and is never pending. Until the
operator gives it, it shows its default, empty.

```sql
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME = 'BACKUP.TARGETS';
```

```
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 BACKUP.TARGETS                                               |                                                              | DEFAULT
(1 row)
```

```sql
COMMIT;
SET DATABASE SERVER.TLS = 'REQUIRED';
SELECT SETTING_NAME, SETTING_VALUE, STARTED_VALUE, IS_PENDING FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME = 'SERVER.TLS';
COMMIT;
SET DATABASE SERVER.TLS = DEFAULT;
```

```
OK
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | STARTED_VALUE                                                | IS_PENDING
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+------------
 SERVER.TLS                                                   | REQUIRED                                                     | OFF                                                          | YES
(1 row)
OK
OK
```

A setting of several words, as SERVER.TLS_KEY_EXCHANGE, takes some of
the words it lists, by commas, in the order given, each once and in any
case ([TLS](06-network.md#versions-and-key-exchange)).

```sql
SET DATABASE SERVER.TLS_KEY_EXCHANGE = 'mlkem1024, x25519mlkem768';
SET DATABASE SERVER.TLS_KEY_EXCHANGE = DEFAULT;
```

```
OK
OK
```

A list of no word, of a word the setting does not list, or of a word
twice is refused, and the setting keeps its value.

```
turborel: SQLCODE -301 (SQLSTATE 22000): SERVER.TLS_KEY_EXCHANGE takes SOME OF X25519MLKEM768, SECP256R1MLKEM768, MLKEM768, MLKEM1024, X25519, SECP256R1, SECP384R1, BY COMMAS, not 'MLKEM1024,X448'
```

## Reading settings

INFORMATION_SCHEMA.SETTINGS shows each setting's value for the session
reading it, and where it comes from.

```sql
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME LIKE 'SERVER.MAX%' ORDER BY SETTING_NAME;
```

```
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 SERVER.MAX_CONNECTIONS                                       | 512                                                          | DATABASE
 SERVER.MAX_LOGINS                                            | 4                                                            | DEFAULT
 SERVER.MAX_MESSAGE_BYTES                                     | 16777216                                                     | DEFAULT
 SERVER.MAX_REFUSALS                                          | 16                                                           | DEFAULT
 SERVER.MAX_STATEMENTS                                        | 1024                                                         | DEFAULT
(5 rows)
```

Every user reads every setting, but a setting that names an address, a
path or a target tells how the node is laid out or how it is reached.
Its SETTING_VALUE, DEFAULT_VALUE and STARTED_VALUE are NULL to all but
the owner and the role that acts on what it names, a holder of
REPLICATION_ADMIN for the group's members and a cluster's nodes, of
OPERATOR for the server's TLS files, of BACKUP for the targets of
backups and the archive. SERVER.HOST, SERVER.PORT and SERVER.SOCKET are
the owner's alone ([Who sees what](11-monitoring.md#who-sees-what)).
Each setting says at its declaration which it is, and a plug-in's
setting of the node's is the owner's.

A change of the database's value is told in the event log,
`setting_changed`. Each `--set` is told once as the server starts, and
a setting set to the value it has already is not told.

## A session's own

A session may set for itself, over the database's value, any setting
[Appendix C](../appendix/c-settings.md) marks *session*, with
[SET](../sql/statements/set-setting.md). These are among them.

- LOG.COMMIT_SYNC says whether its commits wait for the log.
- SQL.FUNCTION_CALLS says whether it takes calls of registered
  functions.
- XQUERY.STATIC_TYPING says whether the XQuery expressions of the
  statements it prepares are statically typed
  ([Static typing](../sql/20-xquery.md#static-typing)).
- OPTIMIZER and a rule's name turn each of the optimizer's rules on or
  off, as to see a plan made without it. A rule a program adds to the
  optimizer has its setting too.
- PLANNER.JOIN_ENUMERATION says how the planner orders joins, as to
  compare the enumerated plan with the greedy one
  ([EXPLAIN](../sql/statements/explain.md)).

A definition, such as a view, is typed as it is made by the
XQUERY.STATIC_TYPING of the session making it, and every session reads it
as it was made.

```sql
SET LOG.COMMIT_SYNC = 'OFF';
SET OPTIMIZER.PREDICATE_TRANSITIVITY = 'OFF';
SET PLANNER.JOIN_ENUMERATION = 'GREEDY';
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME IN ('LOG.COMMIT_SYNC', 'OPTIMIZER.PREDICATE_TRANSITIVITY', 'PLANNER.JOIN_ENUMERATION', 'SQL.FUNCTION_CALLS')
    ORDER BY SETTING_NAME;
SET LOG.COMMIT_SYNC TO DEFAULT;
SET OPTIMIZER.PREDICATE_TRANSITIVITY TO DEFAULT;
SET PLANNER.JOIN_ENUMERATION TO DEFAULT;
```

```
OK
OK
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 LOG.COMMIT_SYNC                                              | OFF                                                          | SESSION
 OPTIMIZER.PREDICATE_TRANSITIVITY                             | OFF                                                          | SESSION
 PLANNER.JOIN_ENUMERATION                                     | GREEDY                                                       | SESSION
 SQL.FUNCTION_CALLS                                           | ON                                                           | DEFAULT
(4 rows)
OK
OK
OK
```

A commit of LOG.COMMIT_SYNC OFF returns once its commit record is in the
log's buffer, before it is written and before the log is synced. Its
changes are seen by others at once. The log is next synced by a commit
that waits, a definition, a checkpoint or the database closing. A crash
before then loses the commit, as it loses every commit after it.

The buffer is written to the log's file when it fills, at each sync, and
within a second of a commit while others come. So a failure of the
database's process alone, the system going on, loses at most the commits
of that second. The database stays whole either way.

So that such a commit is not left unsynced while the database is at
rest, a job of the database's own, `turborel-log-sync`, syncs the log
within LOG.SYNC_AFTER_MS of it, a second by default, if nothing else has.
A value of 0 leaves it to those other syncs alone, and the job then only
writes the log's buffer, a second after the commit. The job runs as
JOBS.POLICY says ([Background work](03-databases.md#background-work)). A
sync of it that fails stops the database taking changes, as any failed
sync of the log does.

## Parallel queries

A query reading many rows runs on several threads at once. Its tables
are read in morsels, parts of about EXECUTOR.MORSEL_ROWS rows, each taken
by whichever thread is free. The operators over them are made of each
morsel's part. These are a grouping, DISTINCT, a sort, a hash join,
window functions, EXCEPT and INTERSECT.

The threads are the database's workers, `turborel-exec-0` and on, shared
by every statement. There are EXECUTOR.WORKERS of them, or 0 for as many
as the machine runs at once. The statement's own thread works beside
them. A statement takes at most EXECUTOR.DEGREE threads, its own among
them, 0 for as many as the workers, or 1 for its own thread alone. Its
own thread is always one of them, so it takes one worker fewer than its
degree. It takes the lowest-numbered while no other statement runs in
parallel, and the same ones from one statement to the next.

The planner runs a part on several threads only if its tables hold at
least EXECUTOR.PARALLEL_MIN_ROWS rows. So a query of a few rows, as one
by a key, stays on its own thread.

On a member of a replica group, a part may run some of its morsels on
the other members too, as EXECUTOR.SPREAD_MEMBERS asks
([Spreading Queries](13-spreading.md)).

A grouping or DISTINCT may make so many groups, as the optimizer
estimates them, that each morsel holds nearly as many groups as rows.
Such a grouping runs on several threads only when enough threads share
its work. Its morsels' groups are merged a few morsels at a time, so it
holds about what its groups hold. A morsel of few groups is merged on the
statement's thread at once, while the groups merged there are no more
than a morsel has rows.

A query of DISTINCT set functions, computed by two groupings, runs both
in one part. The first grouping's groups are split among the threads by
the query's grouping columns alone, so each thread makes the second
grouping's groups of its own. EXPLAIN shows both groupings under one
`Parallel`. COUNT(DISTINCT) with no GROUP BY runs so too, each thread
counting the distinct values of its own share and the statement's thread
adding the counts.

An index nested-loop join over a part, as of a correlated EXISTS, probes
its index on the part's threads. Each takes a sixteenth of a morsel's
rows of its left operand at a time. A semi join or an antijoin that holds
its left operand, shown as `HashRightSemiJoin` or `HashRightAntiJoin`,
holds a left run in parallel by the part's threads. Each gathers the rows
it read and puts them in the join's table.

A scan or a whole sort of a column store table stays on the statement's
thread while EXECUTOR.BATCHES is on, since its scan by batch is faster
alone. These still run in parallel over such a table.

- A join, window functions, a grouping or DISTINCT, a grouping taken a
  batch at a time on each thread.
- A sort under FETCH FIRST of a count of rows, ONLY. Its threads share
  the greatest key any of them still keeps, so each reads past rows no
  thread would keep.
- The scan of the operand a hash join run in parallel builds, shown as a
  `Parallel` part of its own under the join. Such an operand of more rows
  than a morsel is put together by those threads as well, its rows, its
  hash table and its filters.

A bare COUNT(*) of a row store table stays on the statement's thread as
well, since its storage counts it faster than any split.
[EXPLAIN](../sql/statements/explain.md) shows the part and its degree. The
rows, and their order, are the same on any number of threads.

An index is built on the workers too, by CREATE INDEX, by a UNIQUE
constraint added, by an index built again and by recovery. The table's
rows are read in morsels, each thread making the entries of those it
takes. A method that builds from its entries sorted, as `btree` does,
has each thread sort its own, and the runs merged or each loaded apart.
A `fulltext` index writes its postings in pieces on the threads. A
vector method has each thread insert its own, and a load that takes
every vector before it writes any runs its passes on the threads. Any
other is given its entries in the order one thread reads them. Either
way the index holds the same entries on any number of threads, and is
the same index but for the links of an approximate vector index's graph.
A build takes at most EXECUTOR.DEGREE threads, the session's value for a
statement and the database's for recovery, and a table of fewer rows
than EXECUTOR.PARALLEL_MIN_ROWS is built by one. It holds no more than
MEMORY.WORK_BYTES, shared among its threads, and spills what passes it.
The event `index_built` tells the threads each build took ([The event
log](08-diagnostics.md#the-event-log)).

An operator holds its rows in memory up to a grant of the memory budget,
then spills. The grants share half of what the buffer pools leave of
MEMORY.BUDGET_BYTES. A grant is half of that share left free as the
operator starts, and at most MEMORY.WORK_BYTES. Grants shrink as more
statements run at once, and never together pass the budget. A grant of
4 MiB or less is held unreserved, as a session that sets
MEMORY.WORK_BYTES below 4 MiB asks.

A part run in parallel holds one grant for all its threads, and the rows
a thread gathers of a morsel count against it until they are read. A
join may make too many rows of a morsel, as of one whose keys each match
thousands of rows. The operator above the part then reads that morsel
again as its rows are made. A sort or a window's partitions spill them,
and a hash join's build gives way to the join run alone. So the part
keeps to its grant however many rows its joins make. The rows of a part
that streams its result, waiting for a client to take them, are held to
those of two morsels a thread, of EXECUTOR.MORSEL_ROWS each, whatever the
grant.

```sql
SET EXECUTOR.DEGREE = 4;
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME IN ('EXECUTOR.DEGREE', 'EXECUTOR.MORSEL_ROWS', 'EXECUTOR.PARALLEL_MIN_ROWS', 'EXECUTOR.WORKERS', 'MEMORY.WORK_BYTES')
    ORDER BY SETTING_NAME;
SET EXECUTOR.DEGREE TO DEFAULT;
```

```
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 EXECUTOR.DEGREE                                              | 4                                                            | SESSION
 EXECUTOR.MORSEL_ROWS                                         | 16384                                                        | DEFAULT
 EXECUTOR.PARALLEL_MIN_ROWS                                   | 65536                                                        | DEFAULT
 EXECUTOR.WORKERS                                             | 0                                                            | DEFAULT
 MEMORY.WORK_BYTES                                            | 268435456                                                    | DEFAULT
(5 rows)
OK
```

Data changes write on the statement's own thread. The query choosing
the rows an INSERT, UPDATE, DELETE or MERGE changes may run in
parallel, as any query does.

### Batches and morsels

While EXECUTOR.BATCHES is on, a query reads its tables a batch of up to
2,048 rows at a time, each column a vector. Integers, approximate
numbers, strings, dates and timestamps, and truth values are each kept as
their own kind, with their nulls as bits. A filter comparing such a
column with a constant, testing it for null, or an OR of such tests,
judges a whole vector at once.

Any other expression of a batch's columns, in a filter, a select list or
a set function's argument, is compiled once and evaluated a vector at a
time. This covers arithmetic, comparisons, AND, OR and NOT, CASE,
COALESCE, NULLIF, CAST, and ABS, CHAR_LENGTH, OCTET_LENGTH, UPPER, LOWER
and EXTRACT. A batch in which some row would raise an error or a warning
is evaluated again a row at a time. So the error, the warnings and the
rows before them are those a row at a time gives.

A part run in parallel reads each morsel the same way, its filters,
projections, hash joins' probes and grouping done a batch at a time. So a
thread of a parallel query costs a row what the statement's own thread
alone does. A part whose morsels come of an index scan reads them a row
at a time.

An ORDER BY of a batch's rows makes each row's sort keys one string of
bytes, with numbers in as few bytes as their range needs and strings up
to their first 32 bytes. It sorts the strings, by radix sort when they
are 16 bytes or fewer, and makes its rows only as they are given. A sort
past MEMORY.WORK_BYTES writes the keys beside its rows and merges its
runs by them. Rows of equal keys keep the order they came in, whatever
the degree.

A sort under FETCH FIRST keeps a batch's rows only if their keys are
below the greatest of those it holds, so of a long input it makes only
the rows it gives. It tells the scan under it that greatest key. A column
store's scan then leaves out the rows past it before it decodes the other
columns a filter reads, so a filter of a long string under such a sort
reads the string of few rows.

A grouping or DISTINCT run in parallel groups each morsel apart, then
merges the groups each morsel made. Of very many groups, each morsel's
groups are nearly as many as its rows, so the merge costs more than the
threads save. The planner takes the groups the optimizer estimates from
the table's statistics, and keeps such a grouping, and the scan under
it, on the statement's thread.

```sql
CREATE SCHEMA AUTHORIZATION ANN
    CREATE TABLE VISITS (K INTEGER, VISITED DATE, PAID BOOLEAN);
INSERT INTO ANN.VISITS VALUES (1, DATE '2026-01-05', TRUE), (2, DATE '2026-02-10', FALSE),
    (3, DATE '2026-03-15', NULL), (4, DATE '2026-03-20', TRUE);
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
SELECT PAID, COUNT(*) AS N FROM ANN.VISITS WHERE VISITED >= DATE '2026-02-01' OR PAID = TRUE
    GROUP BY PAID ORDER BY PAID;
SET EXECUTOR.PARALLEL_MIN_ROWS TO DEFAULT;
```

```
OK
OK
OK
 PAID  |                    N
-------+----------------------
 FALSE |                    1
 TRUE  |                    2
 NULL  |                    1
(3 rows)
OK
```

## Defaults sized of the machine

A server sizes some defaults of the machine it runs on, so one program
fits a virtual machine of 512 MB with one processor and a host of
128 GB alike. A value set stands over each.

| Setting | Sized of |
|---|---|
| MEMORY.BUDGET_BYTES, STORAGE.POOL_BYTES, STORAGE.CACHE_BYTES, MEMORY.WORK_BYTES, STORAGE.SYSTEM_CACHE_BYTES | the memory limit followed, the least of the container's limit and the physical memory ([Following a memory limit](#following-a-memory-limit)) |
| SERVER.WORKERS, EXECUTOR.WORKERS of 0 | the processors the server may run on, its affinity within its control group's quota, eight workers for each ([Limits on connections](06-network.md#limits-on-connections)) |
| FILES.MAX_OPEN | the soft limit of open files, less what the connections and threads hold ([Open files](03-databases.md#open-files)) |

## Following a memory limit

A server follows the memory its machine gives it. That is the least of
its container's limit and the machine's physical memory. The
container's limit is the least `memory.max` of version 2 of Linux's
control groups, or `memory.limit_in_bytes` of version 1, of the
server's group and each group above it. The physical memory is
`MemTotal` of `/proc/meminfo` on Linux and `hw.memsize` on macOS. So a
virtual machine with no container follows its own memory, and a
container smaller than its machine follows the container. A raised or
lowered container limit is taken within seconds, with no restart. On
Windows neither can be read, so the limit is refused and told, and the
budgets keep their settings. MEMORY.LIMIT_BYTES set stands over the
machine's limit, and does where there is none. Zero, its default,
follows the machine's. A program that embeds Turborel gives the limit it
follows (`Database::follow_memory`, with `Machine` for the machine's),
and follows none until it does.

Under a limit five defaults are sized of it.

| Setting | Default under a limit |
|---|---|
| MEMORY.BUDGET_BYTES | three quarters of the limit |
| STORAGE.POOL_BYTES | a third of the budget, a quarter of the limit |
| STORAGE.CACHE_BYTES | a sixth of the budget, what the pool and eight work areas leave |
| MEMORY.WORK_BYTES | a sixteenth of the budget, at most 256 MiB |
| STORAGE.SYSTEM_CACHE_BYTES | what the budget leaves of the limit |

The quarter of the limit the budget leaves is the process's own, its
threads, its connections and what the allocator keeps, and the system's
cache of the database's files, which the planner prices reads from. The
buffer pool takes a quarter of the limit because a pool that holds what
the transactions read serves them fastest, even where the system's
cache holds the rest. Eight sorts or joins at once at their default
work area hold half the budget, which with the pool's third leaves a
sixth for the caches and temporary tables. A value set is held to three
quarters of the limit for the budget, and to half the budget for the
pool and the cache, so a pool set past what the budget admits is held
and never refused. A database the server serves beside its own follows
an equal share of the limit, the limit divided by the databases open.

| Machine | Budget | Pool | Cache | Work area | System's cache |
|---|---|---|---|---|---|
| 512 MiB | 384 MiB | 128 MiB | 48 MiB | 24 MiB | 128 MiB |
| 1 GiB | 768 MiB | 256 MiB | 96 MiB | 48 MiB | 256 MiB |
| 8 GiB | 6 GiB | 2 GiB | 768 MiB | 256 MiB | 2 GiB |
| 128 GiB | 96 GiB | 32 GiB | 12 GiB | 256 MiB | 32 GiB |

With no limit followed, as in a program that gives none, the defaults
are fixed, a budget of 1 GiB, a pool and a cache of 128 MiB, a work
area of 256 MiB and a system's cache of 4 GiB. Here the limit is set to
256 MiB.

```sql
COMMIT;
SET DATABASE MEMORY.LIMIT_BYTES = 268435456;
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME IN ('MEMORY.BUDGET_BYTES', 'MEMORY.LIMIT_BYTES', 'MEMORY.WORK_BYTES', 'STORAGE.CACHE_BYTES', 'STORAGE.POOL_BYTES', 'STORAGE.SYSTEM_CACHE_BYTES')
    ORDER BY SETTING_NAME;
SELECT MEMORY_LIMIT, MEMORY_LIMIT_SOURCE, MEMORY_BUDGET, POOL_BYTES FROM INFORMATION_SCHEMA.SERVER;
```

```
OK
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 MEMORY.BUDGET_BYTES                                          | 201326592                                                    | DEFAULT
 MEMORY.LIMIT_BYTES                                           | 268435456                                                    | NODE
 MEMORY.WORK_BYTES                                            | 12582912                                                     | DEFAULT
 STORAGE.CACHE_BYTES                                          | 33554432                                                     | DEFAULT
 STORAGE.POOL_BYTES                                           | 67108864                                                     | DEFAULT
 STORAGE.SYSTEM_CACHE_BYTES                                   | 67108864                                                     | DEFAULT
(6 rows)
         MEMORY_LIMIT | MEMORY_LIMIT_SOURCE              |        MEMORY_BUDGET |           POOL_BYTES
----------------------+----------------------------------+----------------------+----------------------
            268435456 | SETTING                          |            201326592 |             65885525
(1 row)
```

INFORMATION_SCHEMA.SERVER shows the limit followed, null for none, where
it is read from, SETTING, CONTAINER, MEMORY for the machine's physical
memory, PROGRAM or NONE, the budget and the buffer pool held to it, and MEMORY_RESERVED, the bytes reserved of the
budget. The pool shown is held to the connection logged in here too
([Connections and memory](#connections-and-memory)). A pool set past
half the budget is held to half, then to it.

```sql
COMMIT;
SET DATABASE STORAGE.POOL_BYTES = 1073741824;
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME = 'STORAGE.POOL_BYTES';
SELECT MEMORY_BUDGET, POOL_BYTES FROM INFORMATION_SCHEMA.SERVER;
COMMIT;
SET DATABASE STORAGE.POOL_BYTES = DEFAULT;
SET DATABASE MEMORY.LIMIT_BYTES = DEFAULT;
```

```
OK
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 STORAGE.POOL_BYTES                                           | 1073741824                                                   | DATABASE
(1 row)
        MEMORY_BUDGET |           POOL_BYTES
----------------------+----------------------
            201326592 |             98828288
(1 row)
OK
OK
OK
```

A raised limit grows the budget, and the buffer pool and the cache grow
in place to their new sizes. A lowered one shrinks them. The pools let
their clean pages past the new size go at once, a checkpoint is asked so
the dirty ones are written back and go too, and the memory freed is given
back to the system, so the server's resident memory falls under the
limit. A statement under way never fails for memory it had a moment
before. Every transaction open as the limit fell may still reserve up to
the budget before, until the last of them ends. A sort, hash join or
grouping that starts after takes its share of the lower budget, and
spills sooner. Each change of the limit is told in the event log,
`memory_limit` ([Diagnostics](08-diagnostics.md)), with the sizes that
follow it, a warning where the limit could not be read. The first is
told as the server starts, so its log shows the limit, where it is read
from and what was sized of it. The job `turborel-memory` reads the
limit again each second while one is followed. A server in a container
of 512 MiB on a larger machine starts so.

```
{"time":"2026-12-05T09:00:00.000Z","level":"info","event":"memory_limit","limit":536870912,"source":"CONTAINER","budget":402653184,"pool":134217728,"work":25165824,"system_cache":134217728}
```

## Connections and memory

The memory budget counts what the server allocates, so the process stays
under the limit it follows, and connections are charged against it too.
Each connection is charged against the budget of the database it logs
in to, in two parts.

- Its floor, 512 KiB, is what it holds however little it does. That is
  its session, its buffers and its thread's stack. The floor is reserved
  as it logs in and given back as it ends.
- The copies of pages its thread keeps for its reads are elastic, up to
  384 pages, 3 MiB of 8 KiB pages. The floors stand while their
  connections last, as the pool does while the database is open, and
  the work areas of statements share half of what those leave. Every
  connection's thread may keep the same number of copies, as many as
  are free of the other half. The copies of all the connections are one
  reservation, sized again as each connection comes and goes. A thread
  that keeps more than it may now drops the rest at its next read.

Under a limit, the buffer pool yields to the sessions. Each connection
may hold its floor and the most copies, 3.5 MiB, and the pool keeps the
share of itself that the budget keeps once that much for each
connection in is taken off. So the pool shrinks as connections log in,
down to a work area's sixteenth of the budget, and grows back as they
leave, all within a second. As connections log in, the copies shrink
too. Only a login whose floor does not fit beside the pool at its least
and the copies at none is refused (SQLSTATE 08004), as one past
SERVER.MAX_CONNECTIONS is, with a message that names the memory. So a
server is never killed by its container for the connections it took.
The table counts a database kept on disk with nothing else reserved. A
database kept on a store reserves its cache of a sixth of the budget
beside them.

| Machine | Budget | Pool alone | Pool beside 16 | Beside 64 | Beside 256 | Most connections |
|---|---|---|---|---|---|---|
| 128 MiB | 96 MiB | 32 MiB | 13 MiB | 6 MiB | 6 MiB | 168 |
| 512 MiB | 384 MiB | 128 MiB | 109 MiB | 53 MiB | 24 MiB | 672 |
| 1 GiB | 768 MiB | 256 MiB | 237 MiB | 181 MiB | 48 MiB | 1344 |
| 2 GiB | 1.5 GiB | 512 MiB | 493 MiB | 437 MiB | 213 MiB | 2688 |

The pool also yields to the system's cache of the database's files,
which serves what the pool misses. Where the limit is read of the
server's control group or its machine, not set, the server reads each
second how long the group's tasks stalled on memory, the total of
`some` in the group's `memory.pressure`, or the system's
`/proc/pressure/memory` where the group's cannot be read. A stall past
a thousandth of the second yields an eighth of what may still be
yielded, up to half the budget. Under half that, a sixty-fourth of the
budget comes back each second. The pool is held beside what is
yielded, and reserves no more. Nothing else is refused for it. Where
no pressure can be read, as off Linux or under a limit set, nothing is
yielded.

SERVER.MAX_CONNECTIONS keeps its default of 100 under any limit.

The floors show in INFORMATION_SCHEMA.MEMORY_RESERVATIONS as
`connection` and the copies as `connections' copies`. SERVER's
POOL_BYTES is the pool held to the connections and the yield. SERVER
shows MAX_CONNECTIONS, CONNECTIONS_CHARGED, COPIES_PER_THREAD and
REFUSED_OVER_MEMORY ([Monitoring](11-monitoring.md#the-servers-counts)).

Logins refused for memory are told in the event log at most once a
minute, `connections_over_memory`, with the logins refused since, the
bytes the connections are charged and the budget
([Diagnostics](08-diagnostics.md)).

```
{"time":"2026-12-06T09:00:00.000Z","level":"warning","event":"connections_over_memory","refused":3,"charged":201064448,"budget":402653184}
```

## A replica's log in memory

A member of a replica group holds the records of its log in memory, from
the first that retention keeps to the last. Each record is held once,
shared by the consensus, the log and the frames that carry it. The bytes
held are counted against MEMORY.BUDGET_BYTES in the reservation
`replication log`, which INFORMATION_SCHEMA.MEMORY_RESERVATIONS shows
with the logs of other members a view change holds. It grows past the
budget rather than refuse, as the group may need every record, so the
buffer pools and work areas are refused first.

Two bounds hold the log to its share. A checkpoint comes due once the
records logged since the last reach a sixteenth of the budget, whatever
CHECKPOINT.AFTER_BYTES and CHECKPOINT.AFTER_CHANGES say, a backup
counting only those it has replayed, as its checkpoint holds no more,
and retention keeps before the checkpoint no more than another
sixteenth, however much REPLICATION.RETAIN_BYTES asks. The log then holds
an eighth of the budget at most between checkpoints. A view change holds
at most three more copies of a window beside it, the DOVIEWCHANGE its
member sends, one taken from another member and the log decoded from
it, so the log peaks at half the budget. The links take at most another
quarter, as told below, and the last quarter is left to the pools and
work areas. Both bounds follow the budget as it is set. A
member that falls behind past what retention keeps is given a state
transfer, as it would be past REPLICATION.RETAIN_BYTES.

Beyond the bytes of its records, each record held costs a few words, its
shared count and its place in the window, and the reservation counts
them. A member restarted reads its log as shared records and copies each
only as it is applied, so catching up holds the window once.

A replicated database counts in its budget what its links to the other
members hold. Its frames waiting to be written are listed in
INFORMATION_SCHEMA.MEMORY_RESERVATIONS as `replication sends`, each
counted once however many links hold it, the pieces of a message read
and not yet whole as `replication frames taken`, and the frames read and
not yet taken by its replica as `replication inbox`. A node serving the
cluster's clients counts the pieces of a request not yet whole, as an
Append of a long transaction, as `replication service pieces`. The links
that carry a query's parts count what they hold of a message not yet
whole as `replication part pieces`, each within REPLICATION.LINK_BYTES
of a message. A link that would pass it ends, and the node that asked
the part reads it itself. Each link holds REPLICATION.LINK_BYTES of the
records waiting for it, and the inbox holds that much for each other
member before a frame arrived replaces the older of its kind. A newer
frame of a kind that makes the older useless replaces it in a link at
once, so a view change resent at each heartbeat is held once. These are
counted past the budget rather than refused, as what a replica must send
or take cannot wait for memory ([Replication](09-replication.md#what-the-links-hold)).

## Settings of plug-ins

The manifest of an installed extension
([Packages](../client/09-plugins-packages.md)) may declare settings of its own,
and so may a host plug-in's. Each is named after its plug-in, as
EXAMPLE.DEPTH, and from the time it is declared it is set and shown as a
built-in setting is, with the same scopes, privileges, checks, keeping
and reload. [Plug-ins](../client/07-plugins.md#settings) tells how they
are declared, kept and read. A host plug-in's are node settings, marked
*node* in Appendix C, given as PLUGINS.HOST is and listed in
INFORMATION_SCHEMA.HOST_PLUGINS
([Host Plug-ins](../client/12-plugins-host.md)). A configuration file may name a plug-in's setting before the plug-in is
loaded. A name in a group no built-in setting has is taken this way. Its
value waits for the setting, and is refused when the setting is declared
if it does not fit. A name in a built-in group must still be a setting of
it, so a misspelled built-in setting is refused as the file is read.

```toml
[VAULT]
KEEP_PAGES = 64
```

## See also

- [SET DATABASE](../sql/statements/set-database.md)
- [SET](../sql/statements/set-setting.md)
- [Running the Server](02-turboreld.md)
- [Appendix C: Settings](../appendix/c-settings.md)
