# Monitoring *(extension)*

[Contents](README.md)

A database shows what its sessions are doing and what its statements
have done, in views of the Information Schema. A server's connections are in
CONNECTIONS, and the statements run since the database was opened are in
STATEMENT_STATISTICS. What each table holds and takes is in
TABLE_STATISTICS, what is done to it in TABLE_ACTIVITY, and how each
index is used in INDEX_STATISTICS. What it keeps of its history is in
RETAINED_HISTORY. All six are this implementation's own
([The Information Schema](../sql/07-information-schema.md#this-implementations-own-views-extension)).

Each view an operator reads is told in a chapter of its own.

| View | What it shows | Where |
|---|---|---|
| SETTINGS | each setting's value, where it comes from and when a change takes effect | [Settings](04-settings.md#reading-settings) |
| CONNECTIONS, SERVER | the connections served and the server's counts | [Connections](06-network.md#ending-a-connection), and [below](#the-servers-counts) |
| STATEMENT_PROGRESS | how far each running statement has gone, node by node | [How far a statement has gone](#how-far-a-statement-has-gone) |
| STATEMENT_STATISTICS, STATEMENT_LATENCY | the statements run since the database was opened, and their calls by latency | [Statement statistics](#statement-statistics) |
| STATEMENT_PLANS | the text of each plan a statement noted, by its PLAN_ID | [Plans by their identifier](#plans-by-their-identifier) |
| TABLE_STATISTICS, INDEX_STATISTICS, COLUMN_STATISTICS | what each table, index and column holds and takes | [Table and index statistics](#table-and-index-statistics) |
| TABLE_ACTIVITY | the scans of each table, the rows they read and the rows written | [Table activity](#table-activity) |
| FILES | each file of the database and its reads, writes and syncs | [Open files](03-databases.md#open-files) |
| USERS, JOBS, MEMORY_RESERVATIONS | the users and the owner, the background work, and what holds the memory budget | [The Information Schema](../sql/07-information-schema.md#this-implementations-own-views-extension) |
| FILE_FORMATS | the files not yet in the formats their settings name | [The files' formats](07-encryption.md#the-files-formats) |
| REPLICAS | the members of the group, their roles and their lag | [Serving](09-replication.md#serving) |
| OWNER_RECOVERY | where the latest owner recovery a member staged stands | [Where a recovery stands](09-replication.md#where-a-recovery-stands) |
| CLUSTER_NODES, CLUSTER_RANGES, CLUSTER_LOG_GROUPS | on a node of a cluster, the nodes it knows, its ranges and, on a log node, each range's group | [What a node shows](14-cluster.md#what-a-node-shows) |
| CLUSTER_TRANSACTIONS | on a compute node taking range links, the transactions over ranges in flight on its range or recently decided there | [Transactions over ranges shown](14-cluster.md#transactions-over-ranges-shown) |
| BACKUPS, ARCHIVED_SEGMENTS, RESTORE_POINTS | the backup history | [The backup history](10-backups.md#the-backup-history) |
| ARCHIVE_STATUS | where archiving of the log stands, and a timeline another database holds | [Backups and Recovery](10-backups.md) |
| RETAINED_HISTORY | the bytes kept so a restore or a copy can reach back | [History kept](#history-kept) |
| HOST_PLUGINS, EXTENSION_OBJECTS | the host plug-ins running and what each installed extension declares | [Host Plug-ins](../client/12-plugins-host.md), [Plug-ins](../client/07-plugins.md) |

## Who sees what

Statement texts carry the values written in them, so who sees them is
narrowed. The database's owner sees everything. So does a user granted
the role MONITOR, a role of every database. The right is given and taken
back by the standard's own statements, by the owner, and by a holder of
USER_ADMIN for the users it manages
([Monitoring and backup users](05-users.md#monitoring-and-backup-users)).

```sql
GRANT MONITOR TO BOB;
```

```
OK
```

REVOKE MONITOR FROM BOB RESTRICT takes it back. A holder of USER_ADMIN sees in CONNECTIONS
and STATEMENT_PROGRESS its own connections and those of the users it
manages ([Managing users without the
owner](05-users.md#managing-users-without-the-owner)). Any other user
sees their own connections in CONNECTIONS and STATEMENT_PROGRESS, and in
STATEMENT_STATISTICS every statement, other users' texts shown as NULL.
In STATEMENT_PLANS they see every plan, the text of one another user's
statement noted first shown as NULL.
In TABLE_STATISTICS, TABLE_ACTIVITY and INDEX_STATISTICS they see the
tables on which they hold a privilege, and those tables' indexes.

A holder of MONITOR also sees the rows of SERVER, FILES, JOBS,
MEMORY_RESERVATIONS, REPLICAS, OWNER_RECOVERY and a cluster node's
CLUSTER_NODES, CLUSTER_RANGES, CLUSTER_LOG_GROUPS, CLUSTER_TRANSACTIONS
and RANGES.TXNS, which other users
see empty, and every user in USERS, where another user sees itself. A
holder of OPERATOR sees the rows of REPLICAS and the cluster's views.
OWNER_RECOVERY tells whether a recovery of the owner's password
was recovered or superseded, which the owner may not sign in to read. What
would tell how the node is laid out, or how to reach it, stays the
owner's. A monitor sees in FILES.PATH a file's name with no directory, in
JOBS.LAST_ERROR the error's SQLCODE and SQLSTATE without its message,
and REPLICAS.ADDRESS, CLUSTER_NODES.ADDRESS and CLUSTER_RANGES'
WRITER_ADDRESS and PAGE_NODE as NULL, as does an operator, and
SERVER.BACKUP_TARGETS as NULL. `turboreld user add NAME --monitor` adds
a user granted MONITOR with no session, as the owner would grant it, the
role being every database's
([Users](05-users.md#managing-users-from-turboreld)). A
holder of REPLICATION_ADMIN sees REPLICAS as the owner does, ADDRESS
too, as it names the members' addresses, OWNER_RECOVERY, and the
cluster's views with their addresses
([Users](05-users.md#managing-replication-without-the-owner)).

SETTINGS shows every user every setting, but of one that names an
address, a path or a target its SETTING_VALUE, DEFAULT_VALUE and
STARTED_VALUE are NULL to all but the owner and the role that acts on
what it names. A holder of REPLICATION_ADMIN sees those of the group's
members and a cluster's nodes, REPLICATION.MEMBERS, REPLICATION.LISTEN,
REPLICATION.CA and the members' certificate files, the seeding targets
and the addresses and store of CLUSTER. A holder of OPERATOR sees
SERVER.TLS_CERTIFICATE, SERVER.TLS_KEY and SERVER.TLS_CLIENT_CA, which it
sets. A holder of BACKUP sees BACKUP.TARGETS, ARCHIVE.TARGET and the
seed of a cluster's range, CLUSTER.SEED_BACKUP, CLUSTER.SEED_ARCHIVE,
CLUSTER.SEED_UNTIL_TIME and CLUSTER.SEED_UNTIL_POINT. The
owner alone sees SERVER.HOST, SERVER.PORT, SERVER.SOCKET,
SERVER.DATABASES, STORAGE.STORE, PLUGINS.DIRECTORIES,
PLUGINS.TRUSTED_KEYS, PLUGINS.HOST and a plug-in's settings of the node.
A monitor is no exception. Every user reads the rest, USERS.PINNED,
DATABASE.READ_ONLY, DATABASE.HOLD, DATABASE.HOLD_MESSAGE,
STORAGE.MAX_BYTES and CLUSTER.ROLE among them
([Reading settings](04-settings.md#reading-settings)).

A holder of MONITOR may also see the plan of any statement by
[EXPLAIN](../sql/statements/explain.md), on tables it holds no privilege
on. The plan is made as if it held them, and every literal in it is
shown as `?`, the statement's and those of a view's text or a column's
default, so it tells no value the monitor could not read. EXPLAIN
ANALYZE runs its statement, so it needs the privileges as for any user.
A normalized text of STATEMENT_STATISTICS, its literals written `?`, is
explained as it is shown, by any user and by a monitor, each `?` shown
in the plan as a value not known.

## What each session does

CONNECTIONS has, beside a connection's user, address and state, what its
session is doing.

| Column | |
|---|---|
| STATEMENT_TEXT | the statement it runs, as its client sent it, while its STATE is RUNNING, or else NULL |
| STATEMENT_BEGAN | when that statement began |
| TRANSACTION_BEGAN | when its open transaction began, the start of the statement that began it, or NULL with none open |
| WAITING_ON | LOCK while it waits for a table's lock or a row another transaction changed, IO while it waits for the log's sync of a commit, WORKER for a request waiting for one of SERVER.WORKERS, or else NULL |
| LOCK_NAME | the table or row waited for |
| LOCK_HOLDER | the ID of the connection whose transaction holds it, or NULL if no connection's does |
| CONNECTION_LIMIT, STATEMENT_LIMIT, WORKER_LIMIT | its user's limits, each NULL if it has none or before the connection's login ([Limits of a user](05-users.md#limits-of-a-user)) |

```sql
SELECT ID, STATE, STATEMENT_TEXT FROM INFORMATION_SCHEMA.CONNECTIONS;
```

```
                   ID | STATE   | STATEMENT_TEXT
----------------------+---------+--------------------------------------------------------------
                    1 | RUNNING | SELECT ID, STATE, STATEMENT_TEXT FROM INFORMATION_SCHEMA.CONNECTIONS
(1 row)
```

A session waiting on a lock names the connection holding it, which
[CANCEL CONNECTION](../sql/statements/cancel-connection.md) or
[END CONNECTION](../sql/statements/end-connection.md) can stop.

## How far a statement has gone

STATEMENT_PROGRESS has a row for each step of each running statement
that counts the rows it does. A step is a table's scan, an index's
scan, an index join or a sort. An index being built and a load, an
INSERT of 2,048 rows or more, are each a step alone. Who sees which rows
is as in CONNECTIONS, so a user sees the rows of its own connections and
a holder of MONITOR sees every connection's.

| Column | |
|---|---|
| CONNECTION_ID | the connection running the statement, its ID in CONNECTIONS |
| PLAN_ID | the plan's identifier, as STATEMENT_STATISTICS shows it, or NULL for an index's build or a load |
| STATEMENT_BEGAN | when the statement began |
| NODE_ID | the step's number in the plan, its place with the plan's operators taken in the order EXPLAIN shows them, from 0 |
| NODE_KIND | SeqScan, IndexScan, IndexOnlyScan, IndexJoin or Sort, or CREATE INDEX or LOAD |
| MEMBER_ID | the member of the replica group whose part did these rows, or NULL for the node's own |
| ROWS_DONE | the rows the step has done so far, or NULL for a member whose build tells no count |
| ROWS_ESTIMATED | the rows the planner expects it to do, or NULL where it made no estimate |
| ELAPSED_MICROS | of a member's row, the microseconds from the start of the node's feed of it to the last message the member sent, or NULL for the node's own |
| BYTES_MOVED | of a member's row, the bytes of the messages the member sent so far, or NULL for the node's own |

A sort counts the rows it takes in, and its estimate is its input's. An
index's build counts the rows it reads across all its threads, and its
estimate is the rows of its table. A load counts the rows it writes
against those it holds. A part of a query spread over the members of a
replica group ([Spreading Queries](13-spreading.md)) has a row for each
member that read some of it, beside the node's own. A member's
ELAPSED_MICROS and BYTES_MOVED stop at its last message, so once its
share is done its row still tells how long it took and what it sent,
while the node reads on. Each count is told
once a batch of rows, so ROWS_DONE moves in steps of about 2,048 rows.
Reading the view takes no lock a statement takes, and never slows one.
A statement that has ended shows no row. Read on its own, as here, the
view shows only steps other sessions run.

```sql
SELECT NODE_ID, NODE_KIND, ROWS_DONE FROM INFORMATION_SCHEMA.STATEMENT_PROGRESS;
```

```
              NODE_ID | NODE_KIND                        |            ROWS_DONE
----------------------+----------------------------------+----------------------
(0 rows)
```

Two reads of the same step a little apart tell how fast it goes, and
ROWS_DONE against ROWS_ESTIMATED tells about how much is left. An
estimate can be wrong, so ROWS_DONE may pass it.

## Statement statistics

STATEMENT_STATISTICS has a row for each statement run since the database
was opened, by its normalized text and its user. A normalized text is the
statement's words one space apart, each literal written `?`, so runs that
differ in their literals alone are one statement, with a prepared
statement's runs of the same text. Its comments are dropped, as the
lexer reads a comment as a space, so runs that differ in their comments
alone are one statement too.

| Column | |
|---|---|
| USER_NAME | the user who ran it |
| STATEMENT_ID | the normalized text's key, 16 hexadecimal digits, the same for every user |
| STATEMENT_TEXT | the normalized text, or NULL if another user's and not shown |
| CALLS | its runs |
| TOTAL_MICROS, MEAN_MICROS, MAX_MICROS | the microseconds of their work, all of them, on average, and the most one took |
| ROW_COUNT | the rows they changed, or a query's fetched |
| ROWS_READ | the rows their scans read from tables and indexes |
| BYTES_SPILLED | the bytes their sorts, groupings and joins spilled past MEMORY.WORK_BYTES |
| LAST_RUN | when the last began |
| CPU_MICROS | an estimate of the CPU time of all the calls, the time of those that read the thread's CPU clock times CALLS over CPU_CALLS, or NULL if none did |
| CPU_CALLS | the calls that read it, on Linux alone, about one statement a second of each session, chosen at random |
| BYTES_READ, BYTES_WRITTEN | the bytes their threads read from the database's files and wrote to them, the log's among them |
| POOL_HITS, POOL_MISSES | the pages their reads found in a buffer pool, and those it read in |
| LOCK_WAIT_MICROS | the microseconds they waited for a table's lock or a row another transaction changed |
| IO_WAIT_MICROS | the microseconds they waited for the log's sync of a commit |
| WORKER_WAIT_MICROS | the microseconds a server's request waited for one of SERVER.WORKERS before they ran |
| PLAN_ID | the identifier of the plan the last call that noted one read rows by, 16 hexadecimal digits, the same for the same plan, or NULL if none did; a plan kept is noted by every call, another by a session's first call of it and the calls that read the CPU clock |
| COUNTING_SINCE | when the statistics began, as the database was opened or they were last reset, by the database's clock |

A statement's work is its call. A query's work is its opening and every
fetch, not the time between, which is its client's. Its counts are of
the threads that did its work, its parallel workers' among them, but
for CPU_MICROS, which is of the thread that read its results. Each
read of the CPU clock is a system call, so a session reads it for
about one statement a second, and that statement reads it in the first
three spans of its work alone. The CPU of a query's later fetches is
scaled from theirs by their time, so a query fetched row by row reads
the clock no more often than a query of one row. The statement read is chosen by a random
count of statements, its mean from the session's rate over the last
16 seconds, so every statement is as likely to be read and an idle
spell does not change which. CPU_MICROS scales the time read to every
call. A call read leaves out what its reads of the clock cost, so the
time is that of a call that reads none. It is an estimate, within a
quarter of the CPU run over a mixed workload of 400 calls read or more
once the calls read have run for a thousand of the scheduler's ticks,
and closer as CPU_CALLS grows, since the scheduler counts a call far
shorter than a tick whole or not at all. CPU_MICROS divided by CALLS is
a call's mean. PLAN_ID of a statement whose plan is not kept is that of its
first call in a session or its last call read, and of a prepared
statement that of its plan. A new session begins at the rate the
database's sessions last learnt, so its first statements are read as
seldom as theirs, but each statement's first call in it notes its plan
all the same. A changed PLAN_ID
tells that the planner chose another plan, after new statistics or an
index made. Every user reads these columns of every row, as they read
CALLS.

```sql
CREATE TABLE T (K INTEGER);
INSERT INTO T VALUES (1);
INSERT INTO T VALUES (2);
SELECT K FROM T WHERE K > 1;
SELECT STATEMENT_TEXT, CALLS, ROW_COUNT, ROWS_READ
    FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS
    WHERE STATEMENT_TEXT LIKE '% T %' AND STATEMENT_TEXT NOT LIKE '%STATISTICS%'
    ORDER BY STATEMENT_TEXT;
```

```
OK
OK
OK
            K
--------------
            2
(1 row)
 STATEMENT_TEXT                                               |                CALLS |            ROW_COUNT |            ROWS_READ
--------------------------------------------------------------+----------------------+----------------------+----------------------
 CREATE TABLE T (K INTEGER)                                   |                    1 |                    0 |                    0
 INSERT INTO T VALUES (?)                                     |                    2 |                    2 |                    0
 SELECT K FROM T WHERE K > ?                                  |                    1 |                    1 |                    2
(3 rows)
```

STATEMENT_LATENCY counts each statement's calls by the time each took,
in 27 buckets whose bounds double. A row is a statement's bucket that
has calls. Every user reads it, as they read STATEMENT_STATISTICS.

| Column | |
|---|---|
| USER_NAME, STATEMENT_ID | the statement, as STATEMENT_STATISTICS has it |
| BUCKET | the bucket, 0 to 26 |
| LOWER_MICROS, UPPER_MICROS | its bounds, a call of at least LOWER_MICROS and under UPPER_MICROS microseconds; bucket 0 is from 0 to 1, bucket 26 from 33554432 with UPPER_MICROS NULL |
| CALLS | the calls in it |

The bounds are fixed, so the rows of two reads differ bucket by bucket,
and those of several servers sum by grouping on LOWER_MICROS. A bucket's
CALLS sum to the statement's.

```sql
SELECT S.CALLS,
       (SELECT SUM(L.CALLS) FROM INFORMATION_SCHEMA.STATEMENT_LATENCY L
            WHERE L.STATEMENT_ID = S.STATEMENT_ID AND L.USER_NAME = S.USER_NAME) AS IN_BUCKETS,
       S.COUNTING_SINCE
    FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS S
    WHERE S.STATEMENT_TEXT = 'INSERT INTO T VALUES (?)';
```

```
                CALLS |                               IN_BUCKETS | COUNTING_SINCE
----------------------+------------------------------------------+----------------------------------
                    2 |                                        2 | 2026-11-20 12:00:00.000000+00:00
(1 row)
```

The statistics are kept in memory alone, never in the database's
files. A server started again, or the database opened again after it
was closed, begins them anew, and COUNTING_SINCE is then the time it
opened. Only a member's database opened again in place, as when its
node is deposed as primary, keeps them and when they began.

STATEMENTS.KEPT bounds how many statements are kept, 1000 unless set
otherwise ([Appendix C](../appendix/c-settings.md)). Past it, a new
statement takes the place of the one called least. Setting it to 0 keeps
none and forgets them all, which is how the statistics are reset, and
their COUNTING_SINCE begins again as it is set back. SET DATABASE runs
outside a transaction, so the one open is ended first.

```sql
COMMIT;
SET DATABASE STATEMENTS.KEPT = 0;
SET DATABASE STATEMENTS.KEPT = DEFAULT;
```

```
OK
OK
OK
```

## Plans by their identifier

STATEMENT_PLANS gives the text of each plan a statement noted, by the
PLAN_ID that STATEMENT_STATISTICS and STATEMENT_PROGRESS show. Its text
is the physical plan [EXPLAIN](../sql/statements/explain.md) shows, each
literal written `?`, so it holds no value a statement ran with. The plan
a prepared statement keeps is shown so too, and has the identifier
EXPLAIN gives of its text with literals. EXPLAIN of a query ends with a
line giving that plan's identifier.

| Column | |
|---|---|
| PLAN_ID | the plan's identifier, 16 hexadecimal digits |
| USER_NAME | the user whose statement noted it first |
| PLAN_TEXT | the plan's text, a line for each operator, or NULL if another user's statement noted it first and not shown |
| FIRST_NOTED | when it was noted first, by the database's clock |

A plan is listed as a statement notes it, a plan kept for a prepared
statement at its first run, another by the first call of its statement
in a session or a call that reads the CPU clock. A statement's row in
STATEMENT_STATISTICS takes its plan from a call that listed it, so every
PLAN_ID there has its row here. A plan is planned again to be shown once,
as it is first listed, and no other call plans anything for it.
STATEMENTS.KEPT bounds the plans kept as it bounds the statements. Past
it the plans listed first that no statement's row shows are forgotten,
and setting it to 0 forgets them all. They are kept in memory alone, as the statistics are.
The owner and a holder of MONITOR see every text, and another user the
text of the plans its own statements noted first.

```sql
CREATE SCHEMA PLANNED;
CREATE TABLE PLANNED.P (K INTEGER PRIMARY KEY, V INTEGER);
INSERT INTO PLANNED.P VALUES (1, 3), (2, 4);
COMMIT;
SELECT K FROM PLANNED.P WHERE V = 3;
SELECT P.USER_NAME, P.PLAN_TEXT
    FROM INFORMATION_SCHEMA.STATEMENT_PLANS P, INFORMATION_SCHEMA.STATEMENT_STATISTICS S
    WHERE S.STATEMENT_TEXT LIKE 'SELECT K FROM PLANNED.P%' AND P.PLAN_ID = S.PLAN_ID;
```

```
OK
OK
OK
OK
            K
--------------
            1
(1 row)
 USER_NAME                                                    | PLAN_TEXT
--------------------------------------------------------------+--------------------------------------------------------------
 ANN                                                          | Project P.K
  Filter P.V = ?  (est. rows=1)
    SeqScan PLANNED.P  (rows=2, cost=2.0)
(1 row)
```

## The server's counts

SERVER has one row of the server's counts, which the database's owner
and a holder of MONITOR see ([Who sees what](#who-sees-what)). Beside the workers, the connections and the transactions
ended ([Connections](06-network.md#ending-a-connection)) it counts what
the database and the connections did of their work. Each count is kept
where its work is, by a session, a connection or a file's pool, and
summed as SERVER is read, so no statement waits on another to count.

| Column | |
|---|---|
| ROWS_READ | the rows the sessions' scans read from tables and indexes, as STATEMENT_STATISTICS counts them |
| ROWS_WRITTEN | the rows the sessions' data changes inserted, updated or deleted, as each one's ROW_COUNT says |
| BYTES_RECEIVED, BYTES_SENT | the bytes of the protocol's frames the connections received and sent, those served and those closed, compressed as they crossed, TLS's own left out |
| POOL_HITS, POOL_MISSES | the pages of the data file its buffer pool found held, and those it read in |
| PAGES_READ, PAGES_WRITTEN | the pages of the data file read from disk and written to it |
| LOG_BYTES | the bytes the log appended |
| ARCHIVE_PENDING_BYTES | the bytes of the log's records not yet archived, or NULL while ARCHIVE.MODE is OFF or before the archiver has found how far the archive goes ([Backups](10-backups.md)) |
| BYTES_ON_DISK | the bytes the database's files hold, the count STORAGE.MAX_BYTES admits a change against ([A storage limit](03-databases.md#a-storage-limit)), or NULL of a database kept in memory |
| LAST_STATEMENT_ENDED | when the last call of any session ended, a statement, a fetch or a commit, by the database's clock, or NULL before one |
| COUNTING_SINCE | when the database's counts began, as it was made, by its clock |
| SERVER_COUNTING_SINCE | when the server's own counts began, as it started |
| BACKUP_TARGETS | the node's BACKUP.TARGETS as it holds now, after any SIGHUP, empty if every target is allowed ([Backups](10-backups.md#where-backups-may-go)), or NULL to a reader who neither owns the database nor holds BACKUP |
| MEMORY_LIMIT | the memory limit the database follows, or NULL for none ([Following a memory limit](04-settings.md#following-a-memory-limit)) |
| MEMORY_LIMIT_SOURCE | where the limit is read from, SETTING for MEMORY.LIMIT_BYTES, CONTAINER, MEMORY for the machine's physical memory, PROGRAM, or NONE |
| MEMORY_BUDGET | the budget's bytes now, MEMORY.BUDGET_BYTES held to the limit |
| MEMORY_RESERVED | the bytes reserved of the budget now, as MEMORY_RESERVATIONS lists them |
| POOL_BYTES | the buffer pool's bytes now, STORAGE.POOL_BYTES held to the budget |
| STORE_STATE | of a database kept on STORAGE.STORE, HOLDING while it holds its claim of its directory in the store, or FENCED once it found a newer opener took it; NULL off a store ([Files in a store](12-stores.md#files-in-a-store)) |
| STORE_CACHE_BYTES | the bytes the store's cache holds now, what was read and what was written and not yet synced, at most STORAGE.CACHE_BYTES |
| STORE_CACHE_HITS, STORE_CACHE_MISSES | the chunks and leaves of files the cache found held, and those it read from the store |
| STORE_GETS, STORE_PUTS | the reads of the store's objects, and the objects put whole |
| STORE_BYTES_PUT | the bytes written to the objects put |
| STORE_LISTS, STORE_DELETES | the listings of the store's objects, and the objects removed, by a sweep or a copy dropped |
| CLIENT_CA_DIGEST | the SHA-256 of the file of SERVER.TLS_CLIENT_CA as the server's TLS last took it, in hexadecimal as `sha256sum` prints it, or NULL while no client is asked for a certificate ([TLS](06-network.md#tls)) |
| CLIENT_CA_AUTHORITIES | the authorities that file holds, or NULL |
| CLIENT_CA_TAKEN | when the file was taken, as the server started or on a reload, or NULL |
| CPU_MICROS | the microseconds of CPU the database's own threads spent since it was made, or NULL where the system tells no thread's CPU time |
| MAX_CONNECTIONS | SERVER.MAX_CONNECTIONS |
| CONNECTIONS_CHARGED | the bytes the connections logged in to the database hold of its budget, their floors and their threads' copies of pages ([Connections and memory](04-settings.md#connections-and-memory)) |
| COPIES_PER_THREAD | the copies of pages each connection's thread may keep now, 384 at most, fewer as the connections' memory runs short |
| REFUSED_OVER_MEMORY | the logins refused as the budget could not hold another connection's floor once the copies and the pool gave way, counted in REFUSED too |

The counts of rows, pages, the pool and the log begin at 0 as the
database is made, and count on when it is opened again in place, as
COMMITTED and ROLLED_BACK do, and COUNTING_SINCE with them. The bytes of
the connections, the workers' and the connections' counts begin at 0 as
the server starts, at SERVER_COUNTING_SINCE. A reader who sees a count
lower than before, or one that has not moved, tells a restart from a
quiet spell by these two. They are read by those who read SERVER. None is kept in the database's files, and none is
reset otherwise. A database kept in memory has no data file and no log,
and counts none of their pages and bytes. The statements above inserted
four rows, and the clock stands at noon.

```sql
SELECT ROWS_WRITTEN, LAST_STATEMENT_ENDED,
       CASE WHEN ROWS_READ > 0 AND BYTES_RECEIVED > 0 AND BYTES_SENT > 0 THEN 'YES' ELSE 'NO' END AS COUNTED
    FROM INFORMATION_SCHEMA.SERVER;
COMMIT;
```

```
         ROWS_WRITTEN | LAST_STATEMENT_ENDED             | COUNTED
----------------------+----------------------------------+---------
                    4 | 2026-11-20 12:00:00.000000+00:00 | YES
(1 row)
OK
```

CONNECTIONS shows each connection's own BYTES_RECEIVED and BYTES_SENT,
counted from its first message.

CPU_MICROS is the CPU time of the threads that serve the database
alone, its executor's workers, its background jobs, and each
connection's home, the thread that runs the connection's requests while
it keeps it busy. A request that found no home free and ran on any free
thread of the server is counted as it runs, and so is a login's check.
So a server serving several databases tells which one spends the
processors. Each thread reads its clock as it begins and as it ends,
and a reader of SERVER reads each live one, so a statement run at home
pays nothing for it.

A part of a query spread to other members runs on their threads, which
count it on their own rows. Each member also tells the node that asked
the CPU each morsel took, and that node adds it to its own CPU_MICROS as
it takes the morsel's rows. So the asking node's count holds the whole
of its queries, and the two nodes' counts both hold the spread work. A
morsel the asking node read itself after all, or that a member of an
older release ran, is counted on the member alone. It is told on Linux
alone, and is NULL elsewhere.

## Table and index statistics

TABLE_STATISTICS has a row for each base table, and INDEX_STATISTICS a
row for each index. A partitioned table's row sums its partitions'. A
count past the 18 digits a column of counts holds is NULL, so ROW_COUNT,
SEARCHES and ENTRIES_READ are nullable columns, as the counts of
STATEMENT_STATISTICS are.

| Column | |
|---|---|
| ENGINE_NAME | the table's engine |
| ROW_COUNT | its rows |
| BYTES | the bytes it takes, or NULL if its engine does not know them |
| BYTES_ESTIMATED | YES if some of BYTES is estimated, else NO |
| LAST_CHANGED | when a transaction that wrote it last committed, or NULL if none has since the database was opened |
| LAST_COMPACTED | when its engine's maintenance last did some work on it, or NULL |
| COUNTING_SINCE | when the database's counts began, which LAST_CHANGED and LAST_COMPACTED are kept from |

The built-in engines count the pages a table takes, those of its tree
and of a column store's frozen groups, with no statistics gathered.
Reading TABLE_STATISTICS asks for none.

| Column | |
|---|---|
| METHOD_NAME | the index's method |
| SEARCHES | the searches made of it since the database was opened or it was made, each a scan of it or a probe of an index join |
| ENTRIES_READ | the entries those searches gave |
| ENTRY_COUNT | its entries, or NULL if its method does not know them yet |
| HEIGHT | the levels of its tree, 1 while the root is a leaf, or NULL of a method keeping none |
| BYTES | its bytes, or NULL if its method does not know them |
| DISTINCT_KEYS | the distinct keys it counts, which the planner estimates an equality on all its columns by, or NULL while it has not counted them |
| COUNTING_SINCE | when SEARCHES and ENTRIES_READ began, as the index was made or the database was, by the database's clock |

Each COUNTING_SINCE is read by the users who see its row.

An index whose SEARCHES stays 0 under a workload costs its writes and
helps no read.

```sql
CREATE INDEX T_K ON T (K);
INSERT INTO T SELECT K + 2 FROM T;
INSERT INTO T SELECT K + 4 FROM T;
SELECT K FROM T WHERE K = 3;
COMMIT;
SELECT TABLE_NAME, ENGINE_NAME, ROW_COUNT, LAST_CHANGED
    FROM INFORMATION_SCHEMA.TABLE_STATISTICS WHERE TABLE_SCHEMA = 'ANN';
SELECT INDEX_NAME, METHOD_NAME, SEARCHES, ENTRIES_READ, ENTRY_COUNT, HEIGHT
    FROM INFORMATION_SCHEMA.INDEX_STATISTICS WHERE TABLE_SCHEMA = 'ANN';
```

```
OK
OK
OK
            K
--------------
            3
(1 row)
OK
 TABLE_NAME                                                   | ENGINE_NAME                                                  |            ROW_COUNT | LAST_CHANGED
--------------------------------------------------------------+--------------------------------------------------------------+----------------------+----------------------------------
 T                                                            | rowstore                                                     |                    8 | 2026-11-20 12:00:00.000000+00:00
(1 row)
 INDEX_NAME                                                   | METHOD_NAME                                                  |             SEARCHES |         ENTRIES_READ |          ENTRY_COUNT |               HEIGHT
--------------------------------------------------------------+--------------------------------------------------------------+----------------------+----------------------+----------------------+----------------------
 T_K                                                          | btree                                                        |                    0 |                    0 |                    8 |                    1
(1 row)
```

Eight rows are read faster by a scan than through T_K, so the query did
not search it, and its SEARCHES stays 0.

What the planner's statistics hold of each column is in
COLUMN_STATISTICS
([Column statistics](../sql/07-information-schema.md#column-statistics)).
That is its rows, its share of NULL, its distinct values, its least and
greatest values, its most common values and its histogram.
A user sees there the columns on which they hold a privilege. How the
statistics are gathered is told in
[Background work](03-databases.md#background-work).

## History kept

RETAINED_HISTORY has one row of the bytes the database keeps so a
point-in-time restore or a copy can reach back, by part and in all. The
owner sees it, and so does a user granted MONITOR.

| Column | |
|---|---|
| ARCHIVE_BYTES | the bytes of the archive's segments not removed ([Backups and Recovery](10-backups.md)) |
| BACKUP_BYTES | the bytes the backups completed wrote, a backup counted once it completes, and no longer once a rescan finds it gone |
| CHECKPOINT_BYTES | of a database kept in a store, the bytes of the checkpoints it keeps but the newest, as STORAGE.RETAIN_SECONDS and its copies keep them ([Stores and Copies](12-stores.md)), or NULL of a database in no store |
| PAGE_VERSION_BYTES | of a database kept in a store, the bytes of the page versions only those checkpoints read, or NULL |
| TOTAL_BYTES | the sum of the parts counted |
| COUNTED | YES once every part is counted, NO while a store's are not yet |

Each part is counted as what it counts is added and removed, a backup
or a segment as the backup history records it, and a store's as each
checkpoint is kept. So reading it walks neither the history nor the
store, and it may be read as often as a meter asks. A store's parts are
first counted by the job `turborel-history`, which walks the store once
in the background after the database opens. Until it ends they are
NULL, COUNTED is NO and TOTAL_BYTES sums the archive and the backups
alone. A reader never waits for the walk. The database here is kept in
memory, so it has no history, is in no store, and has nothing left to
count.

```sql
SELECT ARCHIVE_BYTES, BACKUP_BYTES, CHECKPOINT_BYTES, TOTAL_BYTES, COUNTED
    FROM INFORMATION_SCHEMA.RETAINED_HISTORY;
```

```
        ARCHIVE_BYTES |         BACKUP_BYTES |     CHECKPOINT_BYTES |          TOTAL_BYTES | COUNTED
----------------------+----------------------+----------------------+----------------------+---------
                    0 |                    0 |                 NULL |                    0 | YES
(1 row)
```

## Table activity

TABLE_ACTIVITY has a row for each base table, of what is done to it,
where TABLE_STATISTICS has what it holds. Its counts are kept where
the work is, a stripe for each thread, and summed as the view is read.
A scan adds its count once, as it ends, and a statement's writes of a
table add theirs once, as the statement is done with the table, so no
row read or written waits on another to be counted. Reading the view
reads no row of a table and gathers no statistics, so a monitor may
read it as often as it likes. Two reads a second apart give what was
done to each table in that second.

| Column | |
|---|---|
| SCANS | the scans of the table begun, by queries and by the searches of data changes, each scan once however many workers read its parts |
| ROWS_READ | the rows those scans read |
| ROWS_INSERTED, ROWS_UPDATED, ROWS_DELETED | the rows inserted, updated and deleted |
| GROUPS_READ | of a column store, the frozen groups its scans read, else NULL |
| GROUPS_SKIPPED | of a column store, the frozen groups its scans passed over, their summaries matching none of the scan's conditions, else NULL |
| ROWS_FROZEN | of a column store, the rows its maintenance moved from its tree into frozen groups, else NULL |
| HINTS_FOUND | the reads of its rows by an index entry's hint that the leaf the hint names, or one a split moved them right to, answered, else NULL of a table whose storage reads by no hints |
| HINTS_MOVED | of those, the reads that followed a right link from the hinted leaf, else NULL |
| HINTS_MISSED | the reads whose hinted page held no row of the key within four right links, so the read went down the table's tree from its root, else NULL |
| HINTS_ABSENT | the reads whose index entry held no hint, which went down the table's tree, else NULL |
| COUNTING_SINCE | when the counts began, the later of when the database was opened and when the table was made, the earliest of a partitioned table's partitions, and moved by a clock given to the database |

A row found through an index is counted in the index's SEARCHES and
ENTRIES_READ, not here, so a table read only through its indexes shows
no scan. A bare COUNT(*) its storage answers from its counts is a scan
of no row read, as a session's ROWS_READ counts none. The counts are of
work done. Rows a statement wrote and undid as it failed, and rows of a
transaction rolled back, stay counted. Every row written is counted,
those of triggers and referential actions too, unlike ROWS_WRITTEN of
SERVER, which follows each statement's ROW_COUNT. A partitioned
table's row sums its partitions', and each partition has its own row.
A count past the 18 digits a column of counts holds is NULL.

An index entry carries the page of the table leaf its row was in when
the entry was written, and a read through the index tries that leaf
before it goes down the table's tree. A split moves half a leaf's rows
right, and their hints then lead a page short, which the HINTS_ columns
show. Reads mostly counted in HINTS_FOUND, with few moved, are as they
should be. Many in HINTS_MOVED or HINTS_MISSED say splits left hints
stale, as updates that lengthen rows do. A read through an index
mends each stale hint it meets when no writer holds the index leaf, so
they stay many only where rows are read once after their leaves split,
or writes split leaves faster than reads come. Any in HINTS_ABSENT say entries
were written with no hint, and each such read costs a descent of the
table's tree. Like the others, these counts are of the table's storage,
and begin again when ALTER TABLE or TRUNCATE TABLE gives it new storage.

The counts begin at 0 as the database is opened, and as a table is
made, though one of its name was dropped before. They go on through
ALTER TABLE and TRUNCATE TABLE, and a table renamed keeps them. The rows
ALTER TABLE copies into new storage are not counted as inserted. The
counts of a column store's groups are its storage's, and begin again
when ALTER TABLE or TRUNCATE TABLE gives it new storage. None is kept
in the database's files, so the counts begin again when it is opened
again. A replica counts what its own sessions do, not the changes it
replays. The users who see a table's row of TABLE_STATISTICS see its
row here.

After the statements above, an update of the two greatest keys and a
delete of the least, each found by a scan of T's eight rows.

```sql
UPDATE T SET K = K + 10 WHERE K > 6;
DELETE FROM T WHERE K = 1;
COMMIT;
SELECT TABLE_NAME, SCANS, ROWS_READ, ROWS_INSERTED, ROWS_UPDATED, ROWS_DELETED, COUNTING_SINCE
    FROM INFORMATION_SCHEMA.TABLE_ACTIVITY WHERE TABLE_SCHEMA = 'ANN';
```

```
OK
OK
OK
 TABLE_NAME                                                   |                SCANS |            ROWS_READ |        ROWS_INSERTED |         ROWS_UPDATED |         ROWS_DELETED | COUNTING_SINCE
--------------------------------------------------------------+----------------------+----------------------+----------------------+----------------------+----------------------+----------------------------------
 T                                                            |                    6 |                   32 |                    8 |                    2 |                    1 | 2026-11-20 12:00:00.000000+00:00
(1 row)
```

T was scanned six times. The first two scans read its two rows, the
third its four and the last three its eight, 32 rows in all. Of the
eight rows inserted, two were updated and one deleted, all counted
since T was made.

## See also

- [The Information Schema](../sql/07-information-schema.md)
- [Connections](06-network.md)
- [Diagnostics](08-diagnostics.md)
- [CREATE ROLE](../sql/statements/create-role.md)

