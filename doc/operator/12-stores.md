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
once it is durable in the store, and a database whose local disk is lost
whole is opened again on another machine from the store alone, and
recovered as after a crash.

A store tells no opener whether another still runs. The newest opener
of a directory takes it, and an older one is fenced: its next commit is
refused, SQLCODE -915, so it never writes over the newer's.

| Setting | Takes effect | What it says |
|---|---|---|
| STORAGE.STORE | at the next start | the store's location; empty keeps the files in the directory |
| STORAGE.CACHE_BYTES | at once | the bytes of the cache, reserved of MEMORY.BUDGET_BYTES, grown or shrunk while the database runs |
| STORAGE.RETAIN_SECONDS | at once | how long each checkpoint is kept for copies, with the log after it |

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
