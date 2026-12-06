# Databases

[Contents](README.md)

This chapter covers what a database keeps on disk, how it opens,
recovers and checkpoints, the files it holds open, the work it does in
the background, the limit of its bytes on disk, and how it is made read
only.

## A database's directory

A database kept in a directory holds these files there.

| File | What it holds |
|---|---|
| `catalog.0`, `catalog.1` | the catalog, which holds the definitions, settings and users |
| `data` | the tables and indexes, in pages |
| `data.shadow0`, `data.shadow1` | what was written to `data` since the last checkpoint |
| `log/` | the log, in segments |
| `undo/` | older versions of rows, for readers of earlier snapshots |
| `tmp/` | the spill files of large sorts, joins and groupings |
| `transfer/` | on a replica, the files of a state transfer it is fetching, until it installs them |
| `plugins/` | the files of plug-in engines and index methods, each in a directory of its name, made as one first keeps a file. A plug-in that declares its directory shadowed has its writes reach it at checkpoints, through side files `NAME.shadow0` and `NAME.shadow1`, so a crash leaves it as the last checkpoint did |
| `lock` | held while a server, or a program, has the database open |
| `member` | what the directory holds, `standalone` for a database kept by no group, `member` for a member of a replica group, or the member a database made a group in place took, as `number=host:port` ([Replication](09-replication.md#a-replica-group)) |

`member` is written before any other file as the directory is made, by
writing `member.staged`, syncing it and renaming it over `member`, so a
crash leaves the record whole or none, and a staged file a crash left is
removed as the database next opens. A database is opened alone only
from a directory recording `standalone`, and as a member only from one
recording a member. Either other opening is refused, SQLCODE -910,
before anything there is read. A directory holding a database but no
`member` was made before the file was kept, and records what it is
opened as once it has opened. No backup holds `member`, so a restore
writes `standalone` and a member installing the primary's database keeps
its own.

`undo/` and `tmp/` are made anew each time the database opens, and
`transfer/` is emptied as it first opens, so no file a process killed
left there takes room. The
files are opened only by a release that knows their format versions
([Appendix F: Versions](../appendix/f-versions.md)).

On Unix, the directories and files a database makes belong to the user
who runs it alone. Directories are made 0700 and files 0600, less what
the umask takes away. A directory that already exists keeps its mode. On Windows they
take the permissions of the directory they are made in.

The log begins a new segment as the current one reaches
LOG.SEGMENT_BYTES. If one cannot be begun, as when the disk is full, the
current segment grows past that size, and commits go on, until one can
be. The failure is told once as a `failed` event
([Diagnostics](08-diagnostics.md)). The current segment's file runs up
to a megabyte past its records, written with zeros, so a commit's sync
does not grow the file. A segment is cut back to its records when the
next one begins.

A segment grows past its size by at most as much again, as LOG.SEGMENT_BYTES
is at most 2 GiB and a segment holds 4 GiB, and a commit past that fails
with SQLCODE -915 until a segment can be begun. A database's log has
4,294,967,296 segments over its life, 256 PiB at the default size. Once
its last is full every change fails with SQLCODE -915, and the database
is made again from its SQL ([Limits](../appendix/d-limits.md)).

A database made with `--memory` has no directory, and it is gone when
the server stops. Its pages, its temporary tables' rows and what its
queries spill are all kept in memory, of its MEMORY.BUDGET_BYTES, and
never in the system's temporary directory. A statement that needs a page
past the budget is refused with SQLCODE -918, and what was written
before it stays. Undoing is never refused. The refused statement, or a
ROLLBACK, takes what it needs to undo, even past the budget, until it
gives back what the undone changes held.

The data file's pages are read through a buffer pool of
STORAGE.POOL_BYTES. A change of it grows or shrinks the pool at once. A
growth the budget cannot hold is refused with SQLCODE -918 and leaves
the setting as it was. A shrink lets each page go once nothing holds
it, writing back those changed first, so no statement running loses a
page or is refused one. What a query spills is read through a pool of its
own, taken from its grant of MEMORY.WORK_BYTES
([Parallel queries](04-settings.md#parallel-queries)) and at most 4 MiB, over a
spill file of its own. So is a session's instance of a temporary table
([Temporary Tables](../user/09-temporary-tables.md)). A page wanted while
every page of its pool is held at once, as by a pool set too small for
the work, is refused with SQLCODE -918 too. It is refused at once and
never waited for, except by an undo, which waits for a page to be let
go.

A scan reads ahead. The pages it will read next are brought into the
pool while it reads those before.

- A scan of a table of the built-in row store, or of a B-tree index,
  reads ahead the pages after the one it reads, as rows inserted in key
  order lay them.
- A scan of a column store table's frozen groups reads ahead the pages
  of the chunks it will read of the columns it decodes at once. A column
  decoded later, of the rows a filter or a join kept, is read as it is
  decoded.

The pages not in the pool are read by the database's job
`turborel-read-ahead` ([Background work](#background-work)), each run of
them in one read of the file. STORAGE.READ_AHEAD_PAGES of them are read
at once, 32 by default or 0 for none, and at most an eighth of the
pool's pages. Pages a scan ends before they are read are never read. A
change of the setting holds at once, for a scan under way too.

The planner prices a row fetched through an index, and an index's probe,
by where their pages are found. They may be in the buffer pool, as the
table's and the index's own lookups have found their pages there. Else
they are in the operating system's cache, or on the disk. A scan of a
table the pool holds little of is priced as read from that cache.

STORAGE.SYSTEM_CACHE_BYTES, 4 GiB by default, says how much of the data
file past the pool that cache holds. It is meant to be the memory the
machine leaves its cache. At 0 every page the pool misses is priced as
read from the disk, so that a scan is chosen over an index sooner. It changes
no result, only plans, from the next statement planned. A database kept
in memory ignores it.

## Opening and closing

As it opens, a database is created if its directory holds no catalog,
reopened if it was closed cleanly, or recovered if it stopped without
closing. The event log tells which.

```
{"time":"2026-10-28T19:41:24.918Z","level":"info","event":"opened","how":"reopened"}
```

Closing, as the server stops, takes a checkpoint and marks the catalog
closed cleanly. Then, before it lets go of `lock`, it removes the spill
files left in `tmp/` and closes every file of the database. A spill file
it cannot remove, or a file still in use, is told as a `failed` event.
A database whose log failed closes with no checkpoint, as a crash
leaves it ([Opened again after a full
disk](#opened-again-after-a-full-disk)).

## How long a start takes

A database closed cleanly opens in about the same time however much it
holds. It reads its catalog, the end of its log, and the first pages of
each table and index, and leaves the rest for the statements that need
it. A vector index is read as a query or a write first uses it, or by
the database's maintenance soon after it opens, whichever comes first.
A query that comes while the maintenance reads it waits for that read.
So the first query of a large vector index after a start may take
longer than the next, and gives the same rows. A table's zone maps are
read a part at a time, as a statement first asks for them, and so is a
hash index's map of its buckets. A table of
the column store reads the summaries of its groups as a statement
first needs them, or by the database's maintenance soon after it opens,
so its first scan after a start may take a little longer than the next.

A database that stopped without closing takes longer, as recovery reads
its log from the last checkpoint ([Recovery after a
crash](#recovery-after-a-crash)). The time from the start of `turboreld`
to the `opened` event is the database's, and the `listening` event
follows it.

## Recovery after a crash

A database that stopped without closing is recovered as it opens. The
log is read from the last checkpoint. The changes of committed
transactions are redone, those of transactions never committed are
undone, and the indexes are mended. No committed transaction is lost,
and none not committed survives.

An index made since the last checkpoint, or one whose files the crash
left unfinished, is built again from its table's rows. It is built on
the database's workers as CREATE INDEX builds one, each taking parts of
about EXECUTOR.MORSEL_ROWS rows, up to the database's EXECUTOR.DEGREE
threads, and holds the entries one thread's build holds, an HNSW
graph's links perhaps otherwise made. Each such build is told as
an `index_built` event, with its threads, its parts and its entries
([The event log](08-diagnostics.md#the-event-log)).

```
{"time":"2026-10-28T19:41:11.802Z","level":"warning","event":"opened","how":"recovered","records":6,"definitions":3,"committed":1,"not_committed":0,"redone":2,"undone":0,"cut":0,"catalog_micros":412,"replay_micros":2210,"decode_micros":140,"take_back_micros":35,"mend_micros":96,"reads_micros":22,"rebuild_micros":0,"image_micros":318}
```

The fields ending in `_micros` tell how long each phase of the open
took. They are reading the catalog and opening the log, replaying the
log, mending the indexes where recovery touched rows, building anew an
index that could not be reopened, and recording the database's image
again. Of the replay, `decode_micros` went to decoding the changes it
read back and `take_back_micros` to taking back their old index
entries, and of the mending, `reads_micros` went to reading each row's
version now. Mending looks up each entry of a row recovery touched, so
it takes as long as the log holds changes, however many rows the
database holds or share a key. It makes the entries on up to
EXECUTOR.WORKERS threads, each index on a worker of its own and a vector
or full-text index's entries on all of them. An open that takes long
names the phase that did.

A record the crash interrupted, written in part at the end of the log,
was never synced, so no transaction it belonged to committed. It is cut
off as the database opens, and `cut` tells how many bytes were.

Valid records after invalid ones are another matter. The log is then
damaged, as by a failing disk, and cutting it there would lose committed
transactions. The database is not opened, and nothing of its log is
cut. Opening fails with SQLCODE -916, naming the log's file and the
offset of the damage, and the database is to be restored from a copy of
its directory or from a backup. Each database is given an id as it is
made, which its log's segments name. A segment of another database's
log, copied into `log/`, is refused the same way, with SQLCODE -916
naming the segment and both databases, and its records are never
replayed. A copy of a whole directory, or a restore, keeps the id of the
database it was taken from. Invalid bytes that show a write the crash interrupted, part
of them never written, are cut with what follows them, as the system
may write a file's last pages in any order before the database syncs
it.

The catalog is kept in `catalog.0` or `catalog.1`. Once the one in use
holds CATALOG.COMPACT_AFTER_IMAGES images, the next goes alone to the
other, made anew, and the first is removed once the new one is synced.
A crash during that switch may leave the new file empty, or shorter
than a block file's header. Such a file holds nothing yet, and the
other still holds the whole catalog, so opening removes it and goes on.
A catalog file found alone that is too short to be a block file, or a
catalog file longer than that which is not one, is damage, not a switch
cut short. Opening then fails with SQLCODE -916 naming the file, and
nothing is removed.

If a sync of the log fails as the database runs, the system may have
lost what the log held, and a sync tried again may succeed without it.
So the log syncs nothing more, and the database takes no change until it
is opened again, which recovers it from what its log holds. A write of
the log that fails stops it the same way. Meanwhile a change is refused
with SQLCODE -915 and queries go on. The commit whose sync failed is in
doubt. Its session is told SQLCODE -922 (SQLSTATE 08007), and no session
sees its changes. Opened again, the database commits it if its commit record
reached the disk, and rolls it back if not. The failure is told as a
`failed` event.

LOG.DURABILITY says how durable a sync of the log makes what it holds.

- DATA, the default, puts the log's data on the device with what reading
  it back needs.
- FULL puts all of its files' metadata there too.
- NONE never syncs. A failure of the system, not of the database alone,
  may then lose any commit, and a table whose engine needs a durable log
  is refused under TRANSACTION.STRICT ON.

A change holds at once, from the log's next sync, and each segment of the
log begun after is made as it says. The first sync after NONE makes every
record before it durable too, the change of the setting made under NONE
among them.

```sql
SET DATABASE LOG.DURABILITY = 'FULL';
```

```
OK
```

A replicated database's log is its node's, synced before the node
acknowledges a record to the group, whatever LOG.DURABILITY says
([Replication](09-replication.md)).

## Opened again after a full disk

The server opens such a database again itself, in place, its default
and each database SERVER.DATABASES lists alike, with no restart. Its
job `turborel-reopen` looks each second whether the database's changes
stopped. It first makes sure the directory has room for the megabyte
the log writes ahead of its records, by writing and syncing a file
there, and while the disk is full the database goes on serving queries
and refusing changes. Once there is room the database ends its service,
gives its files up and opens them again, recovered from its log as
after a crash, and takes changes again. The first try comes as soon as
the job sees the changes stopped. A try that fails is told as a
`failed` event and tried again after a wait drawn at random below a
ceiling that doubles with each failed try in a row, capped exponential
back-off with full jitter. The ceiling is a second after the first
failed try, then 2, 4, 8, 16 and 32 seconds, and 64 seconds from the
seventh on. Each wait is drawn evenly from a tenth of a second to its
ceiling, so no wait is shorter than 0.1 s nor longer than 64 s, and a
wait is about half its ceiling on average. Drawn so, the databases one
full disk stopped together try again apart rather than all at once. The
ceiling begins again from a second once the database has run 64 seconds
with no failure.

| Failed tries in a row | 1 | 2 | 3 | 4 | 5 | 6 | 7 and more |
|---|---|---|---|---|---|---|---|
| Wait drawn from, seconds | 0.1 to 1 | 0.1 to 2 | 0.1 to 4 | 0.1 to 8 | 0.1 to 16 | 0.1 to 32 | 0.1 to 64 |

```
{"time":"2026-12-05T10:02:41.507Z","level":"error","event":"failed","sqlcode":-915,"sqlstate":"TB915","message":"[DESIGN] RULES.md D3820: the database could not be opened again yet, and is tried again: ..."}
{"time":"2026-12-05T10:02:44.512Z","level":"warning","event":"opened","how":"recovered","records":3,"definitions":0,"committed":0,"not_committed":1,"redone":0,"undone":1,"cut":0,"catalog_micros":380,"replay_micros":95,"decode_micros":12,"take_back_micros":4,"mend_micros":31,"reads_micros":6,"rebuild_micros":0,"image_micros":290}
```

The database stays OPEN in INFORMATION_SCHEMA.DATABASES throughout. A
session begun before it was opened again is refused from then on with
SQLSTATE 08006, as its connection lost, and a login while it opens
meets SQLSTATE 08T02, which a client tries again. A database whose
STORAGE.MAX_BYTES refused the try meets SQLSTATE 53100 instead
([A storage limit](#a-storage-limit)). A database kept by a group of
replicas is opened again by its replica the same way
([Replication](09-replication.md)).

A database whose log failed closes with no checkpoint, as a crash
leaves it, and tells no `closed` event. It gives its directory's lock up
all the same, and opening it again recovers it. A database listed in
SERVER.DATABASES gives its lock up whenever it is closed or fails,
whatever its close did, so the lock is free the moment CLOSE DATABASE
returns, and the moment an OPEN DATABASE that failed returns. A database
whose close failed for another reason is closed the same way, as a crash
leaves it, and shown FAILED with why. OPEN DATABASE then opens it at
once, and CLOSE DATABASE of a database shown FAILED succeeds at once.

## Checkpoints

A checkpoint writes the changes since the last to the data file, so a
recovery reads the log only from there. One is due once
CHECKPOINT.AFTER_CHANGES row changes have been logged, 4,000,000 by
default, or once the data file's side file holds CHECKPOINT.AFTER_BYTES
bytes, 1 GiB by default. One is also due once CHECKPOINT.AFTER_MS
milliseconds have passed since the last ended, two minutes by default,
if anything was logged since. So a database that writes slowly, or a
load with the other two raised, still lets its log go at least that
often, and a recovery replays at most about that much of it. A database
that logs nothing takes none by time, and zero takes none by time at
all. The database's checkpoint thread takes it, so no transaction waits
for it. Each is told in the event log,
`checkpoint_taken`, with how long it took, how long writers waited for
it, and the pages it wrote. One
that fails leaves the changes since the last counted, so the next is due
as soon as a transaction ends.

A transaction holds its log records in memory until it commits, then
writes them with its commit record in one write. One that rolls back
before any was written writes nothing. A checkpoint first writes the
records every open transaction holds, and a transaction holding more
than 1 MiB writes them as it goes.

Writers wait for a checkpoint only while it notes which pages changed
since the last, and it copies and writes none of them then. Once writers go
on, it writes each page as it was when they waited, and a writer about to
change such a page first copies it, so a checkpoint is never a pause of
the length of its writes. If a page cannot be written so, the
checkpoint fails, and none is taken until the database is opened again,
recovered from the last one and its log.

The log is kept from the last checkpoint, or from the first change of
the oldest transaction still open, whichever is earlier. While
checkpoints are refused (a table damaged, a failed sync of the log),
not taken, or taken while one transaction stays open, the log only
grows. Once it keeps CHECKPOINT.OVERDUE_FACTOR (four) times
CHECKPOINT.AFTER_CHANGES, or the side file as many times
CHECKPOINT.AFTER_BYTES, a `checkpoint_overdue` warning says so and why,
at most once a minute ([Diagnostics](08-diagnostics.md)). This one is of
a database whose CHECKPOINT.AFTER_CHANGES is 100,000.

```
{"time":"2026-10-30T09:12:44.310Z","level":"warning","event":"checkpoint_overdue","changes":400000,"cause":"transaction","seconds":5412}
```

## Open files

A database holds at most FILES.MAX_OPEN of its files open at once, or
any number for 0, so a server stays within what the system allows a
process, with room for its connections. A program that embeds Turborel
has 512 by default.

A server first takes the limit of open files SERVER.OPEN_FILES_LIMIT
asks, as it starts. A process inherits a soft limit, the descriptors it
may hold, commonly 1024 from a shell, and a hard limit it may raise the
soft one to, commonly far more. The server never waits on files by
`select`, which is what a soft limit of 1024 is kept for, so by default,
HARD, it raises its soft limit to the hard one, and on macOS to no more
than `kern.maxfilesperproc`, as that system refuses more. UNLIMITED asks
for no limit, which only a privileged process may have where the system
allows it at all. A number sets the soft limit to it, raising the hard
limit too if it is past it, which also takes privilege, or lowering the
soft one. KEEP leaves the limit as the process got it, as from `ulimit
-n` or a unit's `LimitNOFILE=`. The least number is 82, room for the
server's own descriptors, a database's least files and one connection.

What the system refuses never stops the server. It takes the nearest it
may, the hard limit, and tells why as a warning. What it took is told as
information ([Diagnostics](08-diagnostics.md)).

```
{"time":"2026-12-06T09:12:44.310Z","level":"info","event":"open_files","asked":"HARD","soft":1048576,"hard":1048576}
{"time":"2026-12-06T09:14:02.118Z","level":"warning","event":"open_files","asked":"UNLIMITED","soft":1048576,"hard":1048576,"message":"the system refused UNLIMITED: Operation not permitted (os error 1)"}
```

INFORMATION_SCHEMA.SERVER shows its owner the soft limit the process
holds as OPEN_FILES_LIMIT, null for none
([Monitoring](11-monitoring.md#the-servers-counts)). A change of the
setting waits for the next start.

```sql
COMMIT;
SET DATABASE SERVER.OPEN_FILES_LIMIT = 65536;
SELECT SETTING_NAME, SETTING_VALUE, STARTED_VALUE, IS_PENDING FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME = 'SERVER.OPEN_FILES_LIMIT';
COMMIT;
SET DATABASE SERVER.OPEN_FILES_LIMIT = 'keep';
SELECT SETTING_VALUE FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'SERVER.OPEN_FILES_LIMIT';
COMMIT;
SET DATABASE SERVER.OPEN_FILES_LIMIT = DEFAULT;
```

```
OK
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | STARTED_VALUE                                                | IS_PENDING
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+------------
 SERVER.OPEN_FILES_LIMIT                                      | 65536                                                        | HARD                                                         | YES
(1 row)
OK
OK
 SETTING_VALUE
--------------------------------------------------------------
 KEEP
(1 row)
OK
OK
```

A number below the least, or a word it does not list, is refused, and
the setting keeps its value.

```
turborel: SQLCODE -301 (SQLSTATE 22000): SERVER.OPEN_FILES_LIMIT takes ONE OF HARD, UNLIMITED, KEEP, OR AN INTEGER FROM 82 TO 4294967295, not 10
```

Windows has no such limit to raise. Its C runtime's limit of streams
bounds the C library's files alone, which the server does not open, and
its files and sockets are the system's handles, bounded by a table of
about sixteen million a process. There the setting changes nothing, a
number or UNLIMITED is told as a warning, OPEN_FILES_LIMIT is null, and
nothing is sized of a limit.

The server then sizes the default of FILES.MAX_OPEN of the soft limit it
holds. Each connection holds two descriptors, its socket and a copy of
it that is watched for its client gone. The CPU time of its thread is
read of the system's clock of the thread, which holds no file, but on
the few Linux systems the server reads no such clock on, where a third
is the thread's file of scheduling counts, as each worker's and login's
is.
The server keeps 64 for its own. What is left is shared equally by the
databases served, at least 16 each. With the common soft limit of 1024
kept and the defaults on one processor, 100 connections, a database
holds at most 760 files open.

| Soft limit | Connections | FILES.MAX_OPEN | Connections it leaves room for |
|---|---|---|---|
| 1024 | 100 | 760 | 100 |
| 65536 | 100 | 65272 | 100 |
| 1024 | 480 | 16 | 472 |

A connection past what the descriptors leave room for beside the files
and threads is refused at once (SQLSTATE 08004), with a message that
names the limit of open files, as one past SERVER.MAX_CONNECTIONS is.
So a server whose operator raises SERVER.MAX_CONNECTIONS past what its
soft limit holds refuses the connections it cannot hold, and never runs
out of descriptors as one arrives.

A checkpoint, and the flush as a database closes, write each file's
pages together, so each file they write is opened once whatever the
bound. Past FILES.MAX_OPEN, the file used
least recently is closed, and opened again as it is next used. While
every open file is being read or written, the next waits for one. A file
the system will not open because the process has no descriptor left is
opened the same way, after one of the database's files gives its
descriptor up. So a system limit lower than FILES.MAX_OPEN slows the
work but does not fail it.

A file with writes not yet on disk is closed only after those without,
and its writes are synced first. If that sync fails, the file is kept
open, the failure is told as a `failed` event, and the file's next sync
fails with it. So the statement, commit or checkpoint that needs the
file on disk fails rather than succeed over writes lost. If more files
are opened again in a minute than the limit, the limit is too low for
the work, and a `files_reopened` warning says so, at most once a minute
([Diagnostics](08-diagnostics.md)).

The database's owner sees each file in INFORMATION_SCHEMA.FILES, with its
kind, its class of durability, whether it is open, and its reads, writes
and syncs. The class says what a crash leaves of the file.

| Class | Files | What a crash leaves |
|---|---|---|
| DURABLE | the data file, the catalog, the log and a plug-in's own files | the file, kept |
| DURABLE AT COMMIT | the side files of the data file and of a plug-in's shadowed directory | the file, whose writes reach their files at a checkpoint |
| UNSYNCED | the log of older row versions | nothing, as it is begun anew when the database opens |
| SCRATCH | spill files, a session's temporary tables' among them, and a state transfer a replica is fetching ([Replication](09-replication.md)) | nothing, as they are removed |

The server's own files are there too, of KIND SERVER and no class, though
not under the limit. They are the `--log` file and the socket while they
are open, the TLS certificate chain and key, read as the server starts,
and the `--keys` directory, with a read for each key taken from it. A
query counts the files of each kind and class as
`SELECT KIND, CLASS, COUNT(*) FROM INFORMATION_SCHEMA.FILES GROUP BY KIND, CLASS`.

```
 KIND    | CLASS             |
---------+-------------------+----------------------
 CATALOG | DURABLE           |                    1
 DATA    | DURABLE           |                    1
 LOG     | DURABLE           |                    1
 UNDO    | UNSYNCED          |                    1
(4 rows)
```

## Background work

The database does some of its work in the background.

- It takes its checkpoints.
- Its maintenance gathers tables' statistics. A table's are gathered,
  after the database opens, once a query first plans with it, which
  plans without them meanwhile.
- Its maintenance counts the distinct keys of an index that has not kept
  them, the same way, once a query first plans with it.
- Its maintenance sums up tables' zone maps, the least and greatest
  value of each column in each block of a row store table's rows. A
  table's are summed, after
  the database opens, once a statement first asks for them by a scan
  with a condition, a count of its rows or a read of an index alone. So
  a start does no such work for a table nothing reads.
- Its maintenance reads each vector index after the database opens, if
  no query or write has read it first
  ([How long a start takes](#how-long-a-start-takes)).
- Its maintenance freezes the rows of the column store into groups
  ([The column store](../appendix/g-table-options.md#the-column-store)).
- It runs the syncs of its log that commits of LOG.COMMIT_SYNC OFF leave
  for LOG.SYNC_AFTER_MS ([Settings](04-settings.md#a-sessions-own)).
- It reads the pages its scans read ahead
  ([A database's directory](#a-databases-directory)), which a scan reads
  itself if they are not read in time.

JOBS.POLICY says how this work is done.

- AUTOMATIC, the default, does it on threads of the database's own as
  the work comes due.
- PAUSED does none of it until the setting changes, and keeps the work
  due.
- MANUAL does it only when the program embedding the database asks
  ([The Embedded Library](../client/06-embedding.md)).

A change takes effect at once. SET DATABASE runs outside a transaction,
so COMMIT first ends the one the query of FILES began.

```sql
COMMIT;
SET DATABASE JOBS.POLICY = 'PAUSED';
```

```
OK
OK
```

A table's statistics are gathered from every row of a table of up to
60,000 rows. A larger table is sampled, with about 30,000 of its rows
read, so a pass costs the same however large the table grows. Its
distinct values are estimated from the sample, a value's repeats in
neighboring rows counted once. Each column keeps its most common values with the
share of rows each holds, and a histogram of the others, so a value held
by many rows is not estimated as rare as the rest. The table keeps a
sample of up to 1,024 of its rows, on which the planner evaluates a
condition whose parts go together, such as a city and its country, or
that no column's statistics answer, such as a column compared with
another or a pattern beginning with `%`. It evaluates there too an
expression a query groups by, such as the year of a date or the first
characters of a string, and counts the groups by the values the sample
shows. An index's count of its distinct keys gives the distinct
combinations of its columns.

Between passes, the planner reads the statistics with the rows written since, so
a value past the greatest the pass saw, as a key that grows with each
insert is, is not estimated to match no row. A range past it of an
index whose first columns are held equal, such as an account's newest
entries, is estimated at no more rows than the index estimates the range
to hold. So the estimate does not grow with every row written until the
next pass. A range between a parameter less a number and the parameter,
as `K >= ? - 20 AND K < ?`, is estimated at no more than that many
values' rows, before any value is given.

Of a geometry column, the pass also keeps a grid of its envelopes, the coordinates a value holds on
average, and how closely rows near in the table lie near in space, which
price a search of an `rtree` index against a scan
([Spatial Data](../sql/10-spatial.md#the-rtree-index-method)).

A table's statistics are saved with its pages at each checkpoint, and a
close takes one, so a database opened again plans by the statistics it
was closed with and reads no sample first. They hold a sample of the
table's rows, so they are sealed as the table's rows are
([Encryption](07-encryption.md)), and go with the table when it is dropped or
truncated. A table with none saved, such as one no plan had read yet,
gathers its first as the first plan that reads it asks. What the
statistics hold of each table and index is shown as
[Table and index statistics](11-monitoring.md#table-and-index-statistics)
tells.

Each thread started or stopped is told in the event log, `thread`, as
is each failure of its work. The threads are named for their work.

| Thread | Work |
|---|---|
| `turborel-checkpoint` | checkpoints |
| `turborel-maintenance` | statistics, zone maps and freezing |
| `turborel-log-sync` | the log's deferred syncs |
| `turborel-memory` | the memory limit the budgets follow, read again each second while one is followed ([Settings](04-settings.md#following-a-memory-limit)) |
| `turborel-read-ahead` | pages read ahead |
| `turborel-assertion-totals` | folding the totals assertions keep |
| `turborel-rekey` | writing the files again in the formats their settings name ([The files' formats](07-encryption.md#the-files-formats)) |
| `turborel-replica`, `turborel-replica-apply`, `turborel-replica-sync` | the database's replica ([Replication](09-replication.md)) |
| `turborel-archive` | archiving the log ([Backups and Recovery](10-backups.md)) |
| `turborel-history` | counting the bytes of history a store keeps, once after the database opens ([History kept](11-monitoring.md#history-kept)) |
| `turborel-fence` | looking whether a newer opener claimed the database's directory in its store, each STORAGE.FENCE_CHECK_MS ([Files in a store](12-stores.md#files-in-a-store)) |
| `turborel-journal` | bringing the store up to the journal that acknowledges the database's commits, each STORAGE.JOURNAL_FLUSH_MS and once the journal holds STORAGE.JOURNAL_BYTES past it ([A journal for commits](12-stores.md#a-journal-for-commits)) |
| `turborel-<kind>` | the work a plug-in adds (`Database::add_job`, [The Embedded Library](../client/06-embedding.md)) |

The server's own threads, which serve connections, are told in
[Running the Server](02-turboreld.md#signals).

## A storage limit

STORAGE.MAX_BYTES caps the bytes a database's files hold on its node's
disk, 0 by default for no limit. Every file in the database's directory
counts. That is the data file and its side files, the catalog, the log,
the log of older row versions, the column store's groups, spill files, a
state transfer a replica is fetching, the plug-ins' files and the lock.
A backup's target and the archive of the log lie elsewhere and do not.
The count is kept as the files are written, cut and removed, and found
again by one walk of the directory as the database opens, so it is right
after a crash too, and no statement walks the directory. SERVER shows
the count as BYTES_ON_DISK ([Monitoring](11-monitoring.md#the-servers-counts)).

A change that would leave the files past the limit is refused with
SQLSTATE 53100, before the disk fills. An INSERT, an UPDATE, a MERGE, a
definition, each record of a long transaction as it is held and each
chunk of a large object are refused so, and so is a commit whose records
would pass it. Queries go on. A DELETE, TRUNCATE TABLE and a DROP are taken, and the room they free
comes back once a checkpoint has taken them, as the data file's free
pages are filled before it grows and the log behind the checkpoint is
removed. The database's own statements are taken too, SET DATABASE,
ALTER DATABASE, BACKUP DATABASE, CREATE RESTORE POINT and RESCAN BACKUP
TARGET.

Within the limit the database keeps room for its checkpoints, its
collection of old row versions and the truncation of its log, so they
run as the files near it. A checkpoint may copy every page of the buffer
pool into a side file and then into the data file before the side files
go, rewrite the catalog, and begin a segment of the log. So the room
kept is twice the side files and STORAGE.POOL_BYTES, and the catalog's
files and LOG.SEGMENT_BYTES. A limit below what the files hold with that
room refuses every change that adds.

That room also bounds how far one statement can write past the limit
between two of its checks, as its records, its batches of rows and its
large objects are checked before they are written and only pages
written back from the buffer pool are not. Those are at most the pool
and the pages of one row, so while the pool holds a row's pages, as a
pool of any use does, no statement takes the files past the limit.

The files the database grows on its own stay within the limit too.

- A checkpoint comes due once the log since the last and the side
  files, counted three times as the room above counts them, are as much
  as the room the limit still leaves free, however far
  CHECKPOINT.AFTER_BYTES and CHECKPOINT.AFTER_CHANGES are. So a
  checkpoint begins while the writes that go on as it runs have as much
  room again as those that made it due, and the log a recovery reads
  after a crash is bounded by the limit, not by those settings. A
  database whose data nearly fills the limit checkpoints as often as it
  gives anything back, as only a checkpoint makes room.
- A write that grows a spill file, of a query or of a recovery reading
  the log, is admitted as a change is. One that would pass the limit is
  refused with SQLSTATE 53100. The statement fails, and an opening fails
  until the limit is raised or the files freed. A `storage_refused` event
  names the file ([Diagnostics](08-diagnostics.md)). A replica refused so
  as it applies or is opened again tries again, and at once as the limit
  is raised ([Replication](09-replication.md)).
- A state transfer's staged files count as they are written, with room
  for the install's copy of every byte staged, a plug-in's transfer as
  much as a built-in one. A fetch refused room lets what it staged go,
  waits, and begins again, at once as the limit is raised, so a member
  waits for room rather than stopping. A `transfer_refused` event gives
  the limit that would admit it ([Replication](09-replication.md)).
- On a cluster's log node, each range's journal and staging in
  `cluster/` count as written, and an append the limit leaves no room
  for is refused with SQLSTATE 53100, none of it taken
  ([The cluster](14-cluster.md)).
- On a replica, REPLICATION.RETAIN_BYTES is held to the room the limit
  leaves free as the checkpoint ends, so the log kept for members behind
  never takes more than it leaves for new data, and gives way first as
  the data grows. A `storage_retained` event says so as it begins to
  hold.

One file lies outside this, bounded by a setting of its own. The log's
current segment may grow past LOG.SEGMENT_BYTES while a new one cannot
be begun, by at most as much again, as above.

In a group of replicas each member tells the others the room its own
limit leaves, and the primary refuses with the same SQLSTATE 53100 a
change any member has no room for
([Replication](09-replication.md)).

The limit is the node's, and takes effect at once. Here it is set so low
that the INSERT is refused, then lifted.

```sql
CREATE TABLE NOTES (K INTEGER);
COMMIT;
SET DATABASE STORAGE.MAX_BYTES = 1;
INSERT INTO NOTES VALUES (1);
SELECT COUNT(*) FROM NOTES;
ROLLBACK;
SET DATABASE STORAGE.MAX_BYTES = 0;
INSERT INTO NOTES VALUES (1);
COMMIT;
```

```
OK
OK
OK
turborel: SQLCODE -918 (SQLSTATE 53100): the change would leave the database's files past STORAGE.MAX_BYTES, with the room its checkpoints keep

----------------------
                    0
(1 row)
OK
OK
OK
OK
```

Each member of a group of replicas has its own limit, as each has its
own disk. A backup applies every change its group commits, whatever its
own limit, as the members must hold the same rows, so it is the primary
that refuses a change a member has no room for, as above. A backup
promoted also refuses changes past its own
([Replication](09-replication.md)).

The owner sets the limit by SET DATABASE, and so does a user granted the
role OPERATOR, with no password of the owner's
([Running the database without the owner](05-users.md#running-the-database-without-the-owner)).
The node's operator sets it with no session at all, in the configuration
file, which SIGHUP reads again, as it reads the hold. A file that names
STORAGE.MAX_BYTES sets it, and one that no longer names it puts it back
to 0, as a restart would. A value `--set` gave stays. SERVER.TLS_CLIENT_CA
is taken again on SIGHUP too, if the file names it. It is the
database's, logged and kept, so a file that does not name it leaves it
as SQL set it, and on a group it is set on the primary and reaches every
member.

```toml
[STORAGE]
MAX_BYTES = 10737418240

[SERVER]
TLS_CLIENT_CA = '/etc/turborel/clients.pem'
```

## A read-only database

DATABASE.READ_ONLY ON makes the database refuse every change its
sessions ask for, with SQLSTATE 25006, until it is turned OFF. Its owner
turns it on and off with SET DATABASE as the database runs, and so does
a user granted OPERATOR, with no session of the owner's
([Running the database without the owner](05-users.md#running-the-database-without-the-owner)).
SET DATABASE runs while the switch is ON, so whoever turned it on turns
it off again. It is the database's setting, so it is logged and kept,
and each change of it is told in the event log as `setting_changed`. It
holds across a restart, and on every member of a group of replicas, a
backup promoted among them, as each follows it through the log. Each
session is told SERVER_READ_ONLY YES while it is ON
([The Protocol](../client/05-protocol.md)).

A grant and a revocation are changes too, so grant OPERATOR while the
database takes changes. While it is read only, the owner can neither
grant the role nor revoke it.

A change is a row of a persistent table inserted, updated, merged,
deleted or truncated, any definition, a grant and a revocation among
them, a statement of an index or of a user, and a value drawn from a
sequence generator. The commit of a transaction that wrote a change
before the switch was turned on is refused too, and the transaction is
rolled back. Queries run, and so do a session's own settings, the rows
of its temporary tables and the database's own statements. The database
still takes its checkpoints, collects old row versions, gathers
statistics, freezes groups, syncs and archives its log and removes the
log behind a checkpoint, as none of that changes what it holds.

```sql
SET DATABASE DATABASE.READ_ONLY = 'ON';
INSERT INTO NOTES VALUES (2);
SELECT COUNT(*) FROM NOTES;
ROLLBACK;
SET DATABASE DATABASE.READ_ONLY = 'OFF';
```

```
OK
turborel: SQLCODE -917 (SQLSTATE 25006): the database is read only, as DATABASE.READ_ONLY is ON, so it takes no change

----------------------
                    1
(1 row)
OK
OK
```

## A hold on a database

DATABASE.HOLD is the node operator's hold on the database, OFF, READ_ONLY
or REFUSED. Where DATABASE.READ_ONLY is the database's, set by the owner
or a holder of OPERATOR, the hold is the node's, given by `--set` or the
configuration file, never logged or kept, and never set by SQL, so the
owner it holds cannot lift it. It is the node's own stop switch, set
from the host, and SQL sets it for no one. A holder of OPERATOR is
refused it as the owner is, SQLSTATE 42000, told where it is set, since
the owner grants that role to whom it chooses and a hold a holder could
lift would be one the owner could lift through it. A change takes effect at once. SIGHUP reads the configuration file
again and takes the hold and its message from it, for the default and
for each database served beside it, so a hold is put on and lifted with
no restart ([turboreld](02-turboreld.md)). It holds across a restart as
the file gives it again. The message is set before the hold, as the
program starts and on SIGHUP, and the hold is lifted before the message
is put back, so no client is refused without the message.

```toml
[DATABASE]
HOLD = 'REFUSED'
HOLD_MESSAGE = 'The account is suspended. Call support to restore it.'
```

READ_ONLY refuses every change as DATABASE.READ_ONLY ON does, with
SQLSTATE 25006, and the database runs its queries and its maintenance.
The two combine as either. A change is refused while one of them holds,
and the hold is named first. Its message names DATABASE.HOLD and says
the change is refused whatever DATABASE.READ_ONLY says, so the owner
and a holder of OPERATOR know the switch will not lift it. Once the hold
is OFF, the switch alone decides.

REFUSED holds the database read only too, and turns its clients away. A
login is refused once its credentials are proved, with SQLSTATE 08T01,
SQLCODE -919, and the message DATABASE.HOLD_MESSAGE gives, as the
operator wrote it, or that the database is held if it is empty. A
session already open is refused so at its next request and ended, its
transaction rolled back. A client gives 08T01 as it is told and never
tries it again, nor the next of several hosts
([Connecting](../client/04-library-connections.md#several-servers)).
The owner is refused too. A user granted the role BACKUP is not, so
backups go on under the hold
([Backups and Recovery](10-backups.md)). A replica's links to the other
members are not logins, so the group goes on.

Each member of a group of replicas has its own hold, as each has its own
operator, and a member's hold holds its own clients alone. A backup
promoted to primary is held as its own node's setting says, not as the
old primary's was. To hold a whole group, its operator holds each
member, or, signed in as a holder of OPERATOR, turns DATABASE.READ_ONLY
ON once for every member.

## Several databases in one server *(extension)*

One server may serve several databases, so many small ones share one
process and one port, and each is opened and closed without stopping the
rest. The database `--dir` or `--memory` names is the server's default.
The others are listed in the default's setting SERVER.DATABASES, each by
its name and the directory it is kept in, as `NAME=DIRECTORY` by commas.

```toml
[SERVER]
DATABASES = "SALES=/var/lib/turborel/sales,HR=/var/lib/turborel/hr"
```

A name is an `<identifier>`, a regular one folded to upper case, so
`sales` is SALES and `"Hr"` is Hr. A directory holds no comma. Each
database is made first as any is, with its owner, by `turboreld --dir
DIRECTORY user add NAME --owner` ([Users](05-users.md)), and its settings
are kept with it. The server opens each listed directory before it takes
connections. A change of SERVER.DATABASES, by SET DATABASE or a
configuration file, opens a database it adds and closes one it takes
out. One whose directory changes is closed and opened again.

SERVER.DATABASES is a setting of the default database, logged as its
other settings are, so on a member of a replica group it is the group's
setting, the same at every member. A backup replica does not set the
value its own `--set` or configuration file gives, and holds the one the group
committed, until it serves as primary and logs its own
([Replication](09-replication.md#a-replica-group)).

Each database is a database of its own, sharing nothing with another.
Its users, owner and passwords are its own, so a user of one is no user
of another. Its settings are its own, as its MEMORY.BUDGET_BYTES and its
SERVER.WORKERS, so a statement that exhausts one database's budget, or
holds every worker it has, holds up no other. Its plug-ins, its keys,
its host plug-ins and its replica are its own, and so are its backups,
which its owner takes over a connection to it
([BACKUP DATABASE](../sql/statements/backup-database.md)). Its events go
to the `--log` the default's go to, each line naming it in the field
`database` ([Diagnostics](08-diagnostics.md)), and SIGHUP opens that file
again for each.

A database served beside the default takes the settings kept with it,
and those of the configuration file `turboreld.toml` in its directory if
there is one, read as `--config` is read for the default
([Settings](04-settings.md)). A replica's settings, which are kept
nowhere, are given there, so a database of the server may be a member of
a replica group of its own while the default and the others are not
([Replication](09-replication.md)). Its group is new if the server was
started with `--owner` and the directory holds no database yet, and that
owner is made once it serves. The server takes connections before the
group's other members run, and the owner and the database's settings of
the file are committed once one of them joins. The node's own settings
of the file, STORAGE.MAX_BYTES among them, are set as it opens, whether
it is the group's primary or a backup.

```toml
[REPLICATION]
REPLICA = 2
MEMBERS = '1=db1.example.com:7423,2=db2.example.com:7423,3=db3.example.com:7423'
CA = '/etc/turborel/ca.pem'
TLS_CERTIFICATE = '/etc/turborel/node2.pem'
TLS_KEY = '/etc/turborel/node2.key'
```

What a connection meets before it names its database is the server's,
and so set on the default. That is where it listens, its TLS, how many
connections it takes, and how long a login may take
([Connections](06-network.md)). A database served beside the default has
no SERVER.DATABASES of its own.

A client names the database as it connects, by `--database` of
[the turborel command](../client/01-turborel.md), or the path of a
connection URI, `turborel://ann@db.example.com/sales`
([Connecting](../client/04-library-connections.md)). A client that names
none is of the default. A name the server does not serve now is refused
with SQLSTATE 08004.

The default's owner opens and closes one by
[OPEN DATABASE](../sql/statements/open-database.md) and
[CLOSE DATABASE](../sql/statements/close-database.md), and sees each in
INFORMATION_SCHEMA.DATABASES, its state OPEN, CLOSED, FAILED, OPENING
or CLOSING, its connections, and why it failed. Of one kept in a store
its STORE_STATE is HOLDING while it holds its claim and FENCED once a
newer opener took it, after which the database refuses every statement
of its own ([Stores](12-stores.md#files-in-a-store)). Closing one ends each of
its connections first, as END CONNECTION does. A database whose recovery
fails, as the server starts or as it is opened again, is FAILED, its
failure told as the `database_failed` event and shown, and the server
serves the others. It is served again once it is repaired, from a backup
if need be ([Backups and Recovery](10-backups.md)), and opened again.
One whose log failed, as on a full disk, is opened again in place by
itself, and stays OPEN ([Opened again after a full
disk](#opened-again-after-a-full-disk)).

A host plug-in's failure that stops one database's node fails that
database alone. Its connections are ended, it is closed and shown
FAILED with why, and `database_failed` is told, while the server and
the other databases go on. Such a failure of the default's node stops
the server, as it does when the server serves one database
([Plug-ins](../client/07-plugins.md)). OPEN DATABASE opens it again
once its plug-in is mended.

A Hello naming a database the server does not serve now is told to the
default's sink as `login_failed`, its message naming the database. It
is not slowed or counted against the client's address, as nothing was
tried.

## See also

- [Settings](04-settings.md)
- [Encryption](07-encryption.md)
- [Diagnostics](08-diagnostics.md)
- [Backups and Recovery](10-backups.md)
- [Appendix C: Settings](../appendix/c-settings.md)
