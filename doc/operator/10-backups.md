# Backups and Recovery *(extension)*

[Contents](README.md)

## Backups

A backup is a copy of a database kept in a directory, taken while it
serves. Readers and writers go on as it is taken, and checkpoints wait
until it is done. Restored, it holds every transaction committed before
it ended and no other, as the database would after a crash at that
moment. A backup is taken in three ways, all alike.

- By SQL, [BACKUP DATABASE](../sql/statements/backup-database.md), run
  by the database's owner or a user granted the role BACKUP
  ([The role BACKUP](#the-role-backup)).
- By a program that embeds the database, with `Database::backup`
  ([The Embedded Library](../client/06-embedding.md#backups)).
- By a client of the server, which runs the statement.

A backup goes to a target, named by its location. A location of no
scheme, or `dir:PATH`, is a directory, made if it is not there. A
location `memory:NAME` is a store in memory, kept while the database
runs, for programs and tests. Any other scheme is a plug-in's
([Adding a target](#adding-a-target)). One target holds many backups,
each by its id, which begins with the time it was taken.

A full backup copies every file of the database, in chunks of 64 KiB,
with the checkpoint it began from and the log's records written while
it ran. It copies nothing of what is the node's own and not the
database's state. That is the server's certificates and key in `tls/`,
which `turboreld tls init` writes
([TLS](06-network.md#tls)), the configuration file of a database served
beside the default, the file `member` saying what the directory holds,
and the requests an offline command leaves on a member, with their
outcome. INCREMENTAL copies only the chunks that differ from those of the
backup it follows, the newest in the target or the one FROM names. When
it is restored, it takes the other chunks from the backups before it,
back to a full one.

A backup is in its target once its manifest is, and the manifest is
written last. So a backup that fails, is canceled or is cut short by a
crash leaves nothing a restore would take for a backup. What it wrote is
removed as it fails, and after a crash its objects stay until removed by
hand.

Here ANN, the database's owner, takes a backup.

```sql
CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE ORDERS (ID INTEGER PRIMARY KEY, ITEM VARCHAR(20));
INSERT INTO ORDERS VALUES (1, 'lamp'), (2, 'desk');
COMMIT;
BACKUP DATABASE TO 'memory:nightly' LABEL 'monday';
INSERT INTO ORDERS VALUES (3, 'chair');
COMMIT;
BACKUP DATABASE TO 'memory:nightly' INCREMENTAL LABEL 'tuesday';
SELECT KIND, PARENT_ID, STATE, LABEL FROM INFORMATION_SCHEMA.BACKUPS ORDER BY BACKUP_ID;
COMMIT;
```

```
OK
OK
OK
OK
OK
OK
OK
 KIND        | PARENT_ID                                                    | STATE       | LABEL
-------------+--------------------------------------------------------------+-------------+--------------------------------------------------------------
 FULL        | NULL                                                         | COMPLETED   | monday
 INCREMENTAL | B00001795057200000000-000000                                 | COMPLETED   | tuesday
(2 rows)
OK
```

Two backups may run at once, to one target or two. A backup is
canceled as any statement is, by the client or by CANCEL CONNECTION,
and recorded CANCELLED.

A backup of an encrypted database is encrypted as its files are,
through the encodings STORAGE.ENCODINGS names and the same keys, and
checked by the same checksum. So a backup is no easier to read than the
database ([Encryption](07-encryption.md)). With BACKUP.COMPRESSION ON, its
objects are first compressed with LZ4, which the server registers.

## Verifying a backup

`turboreld --verify-backup TARGET` reads a backup and every backup it
follows, the newest or the one `--backup ID` names, and checks each
chunk against its manifest, each block against its checksum, and that
the log's records run unbroken from where it began to where it stops.
It restores nothing. `--keys` gives the keys of an encrypted backup.

```
$ turboreld --keys /etc/turborel/keys --verify-backup /var/backups/main
the backup is sound: 2 backups, 418 chunks, 1093 records checked
```

A backup that fails is reported with SQLSTATE TBB01, naming the object
that failed, and the program exits with a failure.

## Restoring

A backup is restored into a directory not there yet, with no server
running, by `turboreld --dir PATH --restore TARGET`, or by
`Database::restore`
([The Embedded Library](../client/06-embedding.md#backups)). The files are put together in `PATH.restoring`,
the database is recovered there, and the directory is renamed to PATH
once it is whole. So a restore cut short leaves no database at PATH, and
the next restore removes what it left. A restore given STORAGE.STORE
makes the database in that store instead
([Restoring into a store](12-stores.md#restoring-into-a-store)).

```
$ turboreld --dir /var/lib/turborel/main --keys /etc/turborel/keys --restore /var/backups/main
restored B00001795057200000000-000001 (the newest backup) into /var/lib/turborel/main, 0 records replayed through 18734, as timeline 2
```

The line names the backup restored and why it was taken. With no
`--backup`, a restore to the end takes the newest backup, and one to a
point in time the backup that reaches the point (below). The restored
database is then served as any other.

A restore makes none of the node's own files, as no backup holds them,
but `member`, which it writes first, recording a database kept by no
group whatever directory the backup was taken in
([A database's directory](03-databases.md#a-databases-directory)).
The restored database's settings are those of the database backed up,
so with SERVER.TLS on, SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY still
name the files of the node it was backed up on. `turboreld --dir PATH
tls init` on the restored directory makes it certificates of its own and
names them, or the restored node is given its own files by `--set` or
its configuration file as it starts.

A restore begins a database of its own, on a new timeline. A new member
of a replica group is instead seeded from a backup of the group and the
archive as its server first starts, and keeps the group's history
([Seeding a new member](09-replication.md#seeding-a-new-member)).

## The archive of the log

A backup alone restores the database as it was when the backup ended.
With the log archived, a restore goes on past it, to any later moment
the archive holds. These settings govern the archive.

| Setting | Meaning |
|---|---|
| ARCHIVE.MODE | ON archives the log, and OFF does not |
| ARCHIVE.TARGET | the target the log is archived to |
| ARCHIVE.SEGMENT_BYTES | the bytes of records gathered into one segment |
| ARCHIVE.TIMEOUT_MS | how long records wait for a segment to fill before they are archived anyway |
| ARCHIVE.RETENTION_SECONDS | how long a segment is kept, or 0 for ever |
| ARCHIVE.TIMELINE | the timeline archived to, which a restore or a copy sets and SET DATABASE may not |

[Appendix C](../appendix/c-settings.md) gives the default of each, and the
example below shows them.

The job `turborel-archive` archives the records as they are made
durable, a segment an object. While ARCHIVE.MODE is ON, a checkpoint
keeps every record the archive lacks, so a target out of reach holds
the log back rather than losing it. ARCHIVE.MODE OFF lets it go.
A segment older than ARCHIVE.RETENTION_SECONDS is removed once the
newest backup in the archive's target does not need its records.

A clean stop archives every durable record the archive lacks before the
database reports closed, the records short of ARCHIVE.SEGMENT_BYTES as a
segment of their own. That is SIGTERM or Ctrl-C to `turboreld`, the
program's own stop, CLOSE DATABASE, and a replica group's primary as its
node stops. The event log tells `archived_at_stop` with the position of
the last record archived. The segment written when the database runs
again begins past it, so a restore reads each record once and misses
none. A target out of reach is tried again until ARCHIVE.TIMEOUT_MS
passes, and no longer than SERVER.SHUTDOWN_TIMEOUT_MS where a server
sets it. The stop then goes on, and the event log tells
`archive_behind` with the last record archived and why the rest were
not. The log keeps those records, and the archive takes them once the
database runs again.

```sql
SET DATABASE ARCHIVE.TARGET = 'memory:archive';
SET DATABASE ARCHIVE.MODE = 'ON';
SELECT SETTING_NAME, SETTING_VALUE FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME LIKE 'ARCHIVE.%' ORDER BY SETTING_NAME;
COMMIT;
```

```
OK
OK
 SETTING_NAME                                                 | SETTING_VALUE
--------------------------------------------------------------+--------------------------------------------------------------
 ARCHIVE.MODE                                                 | ON
 ARCHIVE.RETENTION_SECONDS                                    | 0
 ARCHIVE.SEGMENT_BYTES                                        | 16777216
 ARCHIVE.TARGET                                               | memory:archive
 ARCHIVE.TIMELINE                                             | 1
 ARCHIVE.TIMEOUT_MS                                           | 60000
(6 rows)
OK
```

## Recovery to a point in time

`--archive TARGET` restores the backup and then recovers it through the
archive's records, to their end, or to the point one of these options
names. A log position, or LSN, is the place of a record in the log, as
the backup history shows the positions where each backup starts and
stops.
A commit's time is never before the one ahead of it. If the
system's clock steps back, a commit is dated a microsecond after the
last. This holds across a restart, a crash and a promotion too.

| Option | Stops |
|---|---|
| `--until-time 'YYYY-MM-DD HH:MM:SS'` | before the first commit after that time, UTC, so the database holds every transaction committed at or before it |
| `--until-lsn N` | after the record at log position N, or the last before it |
| `--until-point NAME` | at the restore point NAME, made by [CREATE RESTORE POINT](../sql/statements/create-restore-point.md) |

With no `--backup`, the restore takes the newest backup that ended
before the point, as the backup history records it. That is the newest
whose stop position is at or before the position, whose end is at or
before the time, or whose stop is at or before the restore point. A
restore point is found in the history the newest backup holds. One it
does not note was made after that backup, so the newest is taken. Only
backups of the timeline recovered along, and of the timelines it
branched from before each branch, are taken. If no backup ended before
the point, the earliest is taken, and the point is reached only if it
lies at or after that backup's end.

A backup holds the database as it was when it ended, so no point
before its end can be recovered from it. With `--backup` naming one, a
point its records pass, a time before it began, or a restore point it
holds before its end is refused. So is a point that no backup and the
archive reach. Each is refused with SQLSTATE TBB02, before anything is
restored, and the program exits with a failure.

```
$ turboreld --dir /var/lib/turborel/before --restore /var/backups/main --archive /var/backups/archive --until-time '2026-12-01 04:13:24'
restored B00001795057100000000-000000 (the newest backup that ended before the target) into /var/lib/turborel/before, 4 records replayed through 20118, as timeline 3
$ turboreld --dir /var/lib/turborel/late --restore /var/backups/main --backup B00001795057200000000-000001 --archive /var/backups/archive --until-time '2026-12-01 04:13:24'
turboreld: cannot restore: SQLCODE -910 (SQLSTATE TBB02): the recovery target Time(1796098404000000) is not among the records the backup and the archive hold, from the backup's end on
```

```sql
CREATE RESTORE POINT BEFORE_CLEANUP;
SELECT POINT_NAME FROM INFORMATION_SCHEMA.RESTORE_POINTS;
```

```
OK
 POINT_NAME
--------------------------------------------------------------
 BEFORE_CLEANUP
(1 row)
```

```
$ turboreld --dir /var/lib/turborel/before --restore /var/backups/main --archive /var/backups/archive --until-point BEFORE_CLEANUP
restored B00001795057200000000-000001 (the newest backup, whose history notes no restore point of the name) into /var/lib/turborel/before, 212 records replayed through 20118, as timeline 2
```

Each restore through the archive begins a new timeline, numbered past
every timeline the archive holds, and writes its history there. The
restored database archives to its timeline and never over the old one,
which the first database, still running, may go on writing. A later
restore follows the newest timeline, or the one `Database::restore`
([The Embedded Library](../client/06-embedding.md#backups)) is
given, through the timelines it branched from.

Several restores may run at once through one archive. Writing a
timeline's history is the claim on its number, so a restore that finds
the number taken by another takes the next one. Each restore claims
its timeline before it puts any file together, once it has read its
records through to the point, so none does its work only to fail. A
restore that fails after its claim leaves that number unused, and no
timeline ever takes it.

A restore with no archive named takes the timeline after the backup's,
and claims it as the restored database first archives. The restored
database keeps the backup's archive settings, so two restores of one
backup may each take timeline 2 and archive into one archive. The first
to archive writes the timeline's history there, naming when its timeline
began. The other finds a history that is not its own and archives
nothing. Each round of its archiving is refused with SQLSTATE TBB03,
whose message names the archive and the timeline, and its log is kept
meanwhile. The server log tells it once, not each round, and
INFORMATION_SCHEMA.ARCHIVE_STATUS shows the state TIMELINE TAKEN and
the timeline until it is archiving again. Restore the backup again with `--archive` naming that
archive, which gives the database a timeline free there, or point the
refused database's ARCHIVE.TARGET at an archive of its own. A copy of a
database on a store claims its timeline the same way when its parent
does not archive.

Only a restore or a copy begins a timeline, as only they record the
lineage the claim is made by. So SET DATABASE refuses ARCHIVE.TIMELINE,
set or reset, and the way to a new timeline is a restore.

A member of a group promoted to serve begins no timeline. Its log goes
on with its group's, and only the member serving archives, and only the
records its group committed. Before it first archives, it lists the
archive again and claims its timeline there, so it goes on from the
last segment another member archived and never writes one over it.

## The backup history

The database keeps the history of its backups, archived segments,
restore points and restores, durably, beside its files. These views of
the Information Schema show it to the database's owner and a holder of
the role BACKUP. Any other user sees no rows.

| View | Rows |
|---|---|
| BACKUPS | each backup, its kind, the backup it follows, its timeline, where it starts and stops in the log, its bytes, state, label and times |
| ARCHIVED_SEGMENTS | each segment archived and not removed, its timeline, first and last positions, bytes and time |
| RESTORE_POINTS | each restore point, its position and time |

A backup's STATE is RUNNING while it is taken, then COMPLETED, FAILED or
CANCELLED. A backup the history shows as running that a crash cut short
is INTERRUPTED. A database restored from a backup has the
history the backup took with it.
[RESCAN BACKUP TARGET](../sql/statements/rescan-backup-target.md) adds
what a target holds that the history lacks, and marks GONE each backup
the history has that the target does not hold.

RETAINED_HISTORY sums from the history the bytes of the segments not
removed and of the backups completed, a backup gone no longer counted.
It shows them to the owner and to a user granted MONITOR, beside what a
store keeps of the database's checkpoints
([History kept](11-monitoring.md#history-kept)).

## The role BACKUP

The owner may let another user take backups without giving it the
database. A user granted the role BACKUP, a role of every database,
runs BACKUP DATABASE, CREATE RESTORE POINT and RESCAN BACKUP
TARGET, and sees the rows of BACKUPS, ARCHIVED_SEGMENTS, RESTORE_POINTS
and ARCHIVE_STATUS. It may do nothing else the owner alone does. It
reads no table it holds no privilege on, makes no copy of the database
and sets no setting. The role is given and taken back by the standard's
own statements, as MONITOR is ([Monitoring](11-monitoring.md#who-sees-what)).
The owner grants it, and so does a holder of USER_ADMIN to the users it
manages ([Monitoring and backup users](05-users.md#monitoring-and-backup-users)).

```sql
GRANT BACKUP TO BOB;
```

```
OK
```

REVOKE BACKUP FROM BOB RESTRICT takes it back. `turboreld user grant NAME
BACKUP` grants it with no session, as the owner ([Users](05-users.md#managing-users-from-turboreld)). A holder of
BACKUP goes on taking backups while the node's operator holds the
database REFUSED ([Databases](03-databases.md#a-hold-on-a-database)).

## Where backups may go

A user who may take backups may otherwise send them to any directory of
the node, made if it is not there, or to any scheme a provider serves.
So a credential meant for scheduled backups could copy the database to a
place the operator never chose, or fill a disk the database needs. The
node's setting BACKUP.TARGETS bounds it. It lists the locations, or
prefixes of locations, that BACKUP DATABASE and RESCAN BACKUP TARGET may
name, separated by `;`. CREATE RESTORE POINT names no target, and goes
on as before.

It is the node's, as the hold is. The operator gives it by `--set` or the
configuration file, and SIGHUP takes it again from the file, a line taken
out allowing every target again
([Running the Server](02-turboreld.md#signals)). SQL never sets it, so
the owner cannot widen it, and the owner is held to it as any user is.
Empty, as it is by default, allows every target, as before.

```toml
[BACKUP]
TARGETS = '/srv/backups; dir:/mnt/offsite/turborel; s3:bucket/nightly'
```

A location is compared as its provider opens it.

- A path with no scheme and `dir:PATH` are one directory. Its path is
  made absolute, and the part of it that is there has its links
  followed, as is the listed one. It is allowed at the listed directory
  or below it, a whole name at a time, so `/srv/backups-old` is not
  under `/srv/backups`, and a link inside the listed directory to one
  outside it leads outside and is refused.
- Any other scheme is compared whole, so `s3x:` is not under `s3:`, and
  what follows it at the listed text or below it, a step at a time by
  `/` or `\`.
- A location with a `..` step is refused, wherever it would lead.
- ARCHIVE.TARGET is always allowed, and what is below it, as though
  listed.

Any other target is refused with SQLSTATE 42T02 before the target is
opened, so no directory is made and nothing is written. Here BOB, granted
BACKUP, names a store the list leaves out.

```
turborel: SQLCODE -104 (SQLSTATE 42T02): the backup target memory:elsewhere is under none of the node's BACKUP.TARGETS, nor ARCHIVE.TARGET
```

The owner sets ARCHIVE.TARGET by SQL, so SET DATABASE of an
ARCHIVE.TARGET the list does not hold is refused alike, and the owner
cannot archive, nor then back up, to a place the operator left out. An
ARCHIVE.TARGET given by `--set` or the configuration file is taken as
given. A program that embeds the database and calls `Database::backup`
itself is the host, and is not held. INFORMATION_SCHEMA.SERVER shows the
list the node holds now in its column BACKUP_TARGETS
([Monitoring](11-monitoring.md#the-servers-counts)), and
INFORMATION_SCHEMA.SETTINGS shows it with VALUE_SOURCE NODE once given.
Each shows the list to the owner and a holder of BACKUP alone, and NULL
to every other user, a holder of MONITOR among them, as it names where
backups go. ARCHIVE.TARGET is shown alike.

## Adding a target

A target is a store of named objects, and a target provider opens the
targets of one scheme from their locations. A program that embeds the
database registers a provider with `Database::register_target_provider`
before it takes a backup, and the scheme then names its targets in SQL
and settings alike ([The Embedded Library](../client/06-embedding.md#backups)). A
provider of object storage, a tape library or a remote service is
written in this way. An installed extension whose manifest declares a TARGET serves the
scheme it names the same way, from its own process, when no registered
provider has that scheme ([Plug-ins](../client/07-plugins.md)).

The target's methods are few, each of strings, integers and chunks of
bytes, so a plug-in may serve them from another process. An object is
written by beginning an upload, sending its chunks, and then finishing
the upload, after which the object exists durably, or abandoning it. An object is read by
ranges, listed by prefix, and removed. An object is never replaced. The
backup writes nothing a target must understand, and every object is
checked as it is read back, so a target that loses or damages one is
found out by verifying.

In a target, a backup's objects are under `backups/<id>/`, and the
archive's under `archive/<timeline>/`, each timeline's history beside
them as `archive/<timeline>.history`. A directory target writes each
object as a file of that name, written first under a name of its own
and renamed once synced.

## See also

- [BACKUP DATABASE](../sql/statements/backup-database.md)
- [CREATE RESTORE POINT](../sql/statements/create-restore-point.md)
- [RESCAN BACKUP TARGET](../sql/statements/rescan-backup-target.md)
- [Replication and Archive Plug-ins](../client/13-plugins-replication.md)
