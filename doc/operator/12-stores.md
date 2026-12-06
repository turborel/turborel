# Stores and Copies *(extension)*

[Contents](README.md)

## Files in a store

A database's files may be kept in a store of objects instead of its
directory. STORAGE.STORE names the store, as a backup's target is named
([Backups and Recovery](10-backups.md#backups)). A location of no
scheme, or `dir:PATH`, is a directory, and any other scheme is a
plug-in's target, which may be an object store of any kind. The
database's directory is then a name within the store, and the log, the
catalog, the data file and every other file kept durable are objects
there. Only a cache of what was read is kept in memory, and the files the
database never syncs, its spill files and the log of older row versions,
stay in the directory on the local disk.

The store is never written in place. Each object is put whole and never
replaced, and a file is a tree of chunks of 64 KiB, each an object of
its own. A sync puts the chunks written since, and then the next
manifest of the directory, which names every file as it now stands. The
manifest's put is the commit point. So a commit is acknowledged only
once it is durable in the store, unless a journal acknowledges it
([A journal for commits](#a-journal-for-commits)), and a database whose local disk is lost
whole is opened again on another machine from the store alone, and
recovered as after a crash.

A store tells no opener whether another still runs. The newest opener
of a directory takes it, and an older one is fenced, so it never writes
over the newer's. The older's next commit finds the directory taken and
is answered as a commit in doubt, SQLCODE -922 and SQLSTATE 08007, with
the store's refusal, SQLCODE -915, beneath it. Its client learns the
commit's fate from the newer opener, which never holds it. An older
opener that commits nothing learns it is fenced by looking at the store
each STORAGE.FENCE_CHECK_MS, a second by default, for the newer's claim.
From the moment it learns, by either way, it tells the `fenced` event
once ([Diagnostics](08-diagnostics.md)) and refuses every statement,
reads too, with SQLCODE -917 and SQLSTATE TBS01, as its cache may hold
what the newer opener has changed since. It serves nothing more until
it is stopped. Its SERVER view is refused with the rest, as a removed
member's is. SERVER's STORE_STATE is HOLDING while the database holds
its directory. A fenced database is seen by its `fenced` event and the
server's log, and, when it is served beside a server's default, by the
default's owner in INFORMATION_SCHEMA.DATABASES, whose STORE_STATE reads
FENCED ([Several databases in one server](03-databases.md#several-databases-in-one-server)).

| Setting | Takes effect | What it says |
|---|---|---|
| STORAGE.STORE | at the next start | the store's location; empty keeps the files in the directory |
| STORAGE.CACHE_BYTES | at once | the bytes of the cache, reserved of MEMORY.BUDGET_BYTES, grown or shrunk while the database runs |
| STORAGE.RETAIN_SECONDS | at once | how long each checkpoint is kept for copies, with the log after it |
| STORAGE.FENCE_CHECK_MS | from the next look | how often an opener looks whether a newer one took its directory |

The cache holds what was read and what was written and not yet synced.
Past its bound, unsynced writes are put early and the reads least used
are let go, so a database many times larger than the cache runs in it.

Here the server keeps the database `main` in a directory target on
another disk, with a cache of 256 MiB.

```
$ turboreld --dir /srv/main --set STORAGE.STORE=dir:/mnt/store --set STORAGE.CACHE_BYTES=268435456 ANN serve
```

The same settings in a configuration file are these.

```toml
[STORAGE]
STORE = "dir:/mnt/store"
CACHE_BYTES = 268_435_456
RETAIN_SECONDS = 86_400    # keep a day of checkpoints for copies
```

## A journal for commits

A commit on a store waits for the store's puts, which take far longer
than a sync of a local disk. STORAGE.JOURNAL names a local directory,
best a durable volume of its own, where the database keeps a journal
that acknowledges its commits instead. A sync appends what was written
since to the journal, syncs it and returns. The job `turborel-journal`
brings the store up to the journal each STORAGE.JOURNAL_FLUSH_MS, a
second by default, and at once when the journal holds
STORAGE.JOURNAL_BYTES, 64 MiB by default, past what the store holds.
Each flush puts the chunks written since and one manifest, and the
journal lets go of what that manifest covers. A close puts the rest and
removes the journal, so the store alone then holds the database.

| Setting | Takes effect | What it says |
|---|---|---|
| STORAGE.JOURNAL | at the next start | the journal's directory; empty acknowledges a commit once the store holds it |
| STORAGE.JOURNAL_FLUSH_MS | from the next flush | the milliseconds between two flushes |
| STORAGE.JOURNAL_BYTES | from the next flush | the bytes the journal holds past the store before a flush is asked for |

So the store lags the commits acknowledged by up to a flush. Each
manifest put while the journal runs names the journal, by an id given as
it is made, and the point of it the manifest covers. A crash loses
nothing acknowledged, as the next opening with the same STORAGE.JOURNAL
replays the journal from that point. An opener without the journal, its
STORAGE.JOURNAL empty or another machine's, is refused with SQLCODE
-915 and SQLSTATE TBS02, which names the journal, and changes nothing,
rather than open the database without the commits the journal holds.
The journal's directory is locked, so a second server with the same one
is refused as well, and a server with another is refused for want of
the journal. Neither takes the directory, so neither fences the first.
A release that does not know the journal refuses the store as written
by a newer release.

A journal lost with its disk is given up by its id, which the refusal
names, and nothing else gives it up.

```
$ turboreld --dir /srv/main --set STORAGE.STORE=dir:/mnt/store --discard-journal 5f0c9e3a1b7d4e2f8a6c0b1d3e5f7a9c
the journal 5f0c9e3a1b7d4e2f8a6c0b1d3e5f7a9c is given up: the database opened as its newest manifest holds it
```

The database opens as the newest manifest holds it, without the
commits the journal acknowledged since that manifest, logs the event
`journal_discarded` with the id ([Diagnostics](08-diagnostics.md)), and
is closed. Give up only a journal whose server is gone. One still
running is fenced at its next flush or look at the store, and what it
acknowledged meanwhile is lost with the journal.

```toml
[STORAGE]
STORE = "dir:/mnt/store"
JOURNAL = "/mnt/journal"
```

## Restoring into a store

A backup is restored into a store by a restore given STORAGE.STORE,
`turboreld --restore` with it set by `--set` or in its `--config` file,
or `Database::restore` on a database it is set on. The database is made
in the space of PATH in the store, since a store renames nothing, and
the server then opens it from there with the same STORAGE.STORE. Here
the backup of `main` is restored into the store of the example above.

```
$ turboreld --dir /srv/main --set STORAGE.STORE=dir:/mnt/store --restore /var/backups/main
```

The space is marked before the first file is put and the mark is taken
away once the database is recovered and closed. A server is refused a
space so marked, SQLCODE -915, so a restore cut short leaves no
database any server opens, and the next restore into PATH removes what
it left and begins anew. A restore that fails removes what it made. A
restore into a space that holds a database is refused, SQLCODE -910,
and the database is kept. STORAGE.CACHE_BYTES given beside
STORAGE.STORE bounds the restore's cache.

## Copies

A copy of a database kept in a store is a database of its own, made in
the same store as of a point of the original's log, its parent.
[CREATE DATABASE COPY](../sql/statements/create-database-copy.md) makes
one, run by the database's owner. The copy holds every transaction
committed by the point and none after.

A copy's files are those of a checkpoint the store keeps, shared with
the parent, and the log's records from it to the point. No file is
copied, so a copy of a large database is made and opened in about the
time of a small one's. Each change of the copy writes pages of its own,
the parent's later changes do not show through, and the copy never
writes a file of its parent's. A copy may itself be copied.

A copy is opened as any database is, by `turboreld --dir` with the
copy's directory and the same STORAGE.STORE. Its first opening recovers
it to the point and begins its own timeline, numbered past the parent's
and every one the archive holds, and a copy cut short as it was made or
first opened is made or opened again whole.

The point is the log's end by default. AS OF POSITION, AS OF TIMESTAMP
and AS OF RESTORE POINT name an earlier one. A point before the newest
checkpoint needs an older checkpoint kept, and STORAGE.RETAIN_SECONDS
keeps each one that long, with the log after it.

A copy of a range of a cluster is a range of its own, made by the page
node keeping the range, which keeps each range's checkpoints for
CLUSTER.KEEP_SECONDS or CLUSTER.RANGE_KEEP_SECONDS
([The Cluster](14-cluster.md#copies-of-a-range)).

Here ANN keeps a day of checkpoints and makes a copy as of a restore
point, before a change she may want to look back at. A relative
directory is beside the database's.

```sql
SET DATABASE STORAGE.RETAIN_SECONDS = 86400;
CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE ORDERS (ID INTEGER PRIMARY KEY, ITEM VARCHAR(20));
INSERT INTO ORDERS VALUES (1, 'lamp'), (2, 'desk');
COMMIT;
CREATE RESTORE POINT BEFORE_SALE;
INSERT INTO ORDERS VALUES (3, 'chair');
COMMIT;
CREATE DATABASE COPY 'copies/before_sale' AS OF RESTORE POINT BEFORE_SALE;
SELECT TIMELINE, SETTLED FROM INFORMATION_SCHEMA.DATABASE_COPIES;
```

```
OK
OK
OK
OK
OK
OK
OK
OK
             TIMELINE | SETTLED
----------------------+---------
                    2 | NO
(1 row)
```

## Dropping copies and sweeping

[DROP DATABASE COPY](../sql/statements/drop-database-copy.md) drops a
copy and every object of its own. A copy that has copies is dropped
after them. The parent keeps the checkpoint a copy was made of while the
copy is there, and after each checkpoint sweeps the objects no kept
checkpoint, copy or file reads any more. So the store holds the
database's files, the checkpoints kept, and each copy's own pages.

```sql
COMMIT;
DROP DATABASE COPY 'copies/before_sale';
SELECT COUNT(*) AS COPIES FROM INFORMATION_SCHEMA.DATABASE_COPIES;
```

```
OK
OK
               COPIES
----------------------
                    0
(1 row)
```

## Monitoring

INFORMATION_SCHEMA.DATABASE_COPIES shows the database's owner each copy
of the database, and the database it is a copy of if it is one, with the
checkpoint and branch point of the log, the copy's timeline, when it was
made, and whether it was opened yet
([The Information Schema](../sql/07-information-schema.md)).

INFORMATION_SCHEMA.SERVER shows, of a database kept in a store, whether
it holds its directory, the bytes its cache holds with its hits and
misses, and the objects it read, put, listed and removed with the bytes
put ([The server's counts](11-monitoring.md#the-servers-counts)).
INFORMATION_SCHEMA.DATABASES on a server's default shows the same claim
of each database served beside it, HOLDING or FENCED, so a database
fenced, which reads nothing of its own, is seen from the default.

INFORMATION_SCHEMA.RETAINED_HISTORY shows the bytes the store keeps of
the database's history, the checkpoints kept but the newest in
CHECKPOINT_BYTES and the page versions only they read in
PAGE_VERSION_BYTES, beside the archive's and the backups' bytes
([History kept](11-monitoring.md#history-kept)). A checkpoint past
STORAGE.RETAIN_SECONDS and no copy's lets its bytes go at the next
checkpoint. The count is made by each checkpoint's sweep as it walks
the store, so reading it walks nothing of the store and a checkpoint
walks it no more than its sweep did. After the database opens, the job
`turborel-history` walks the store once in the background to make the
first count. Until it ends, or a checkpoint counts first, the two
columns are NULL and COUNTED is NO, and a reader never waits for it.
