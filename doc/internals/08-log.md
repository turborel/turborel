# 8. The Log and Recovery

A Turborel database keeps one log. Every change that must survive a
crash is written there, and every transaction commits there. This
chapter says what the log holds, how row and column storage share it,
when a commit is safe, how checkpoints let the log be cut back, and how
one replay serves recovery, restores and replicas alike.

## 8.1 One log, one commit point

The log belongs to the database, not to any engine. The database decides
what a record says and how it is encoded. Where the records go is a
contract, `Log`, and a database kept in a directory makes or opens its
log through a second one, `LogStorage` (D25). To a log a record is only
bytes. It appends them, gives each a log position, makes them durable when
asked, and hands them back in order.

A transaction commits when its commit record is durable. Nothing else
decides it. Positions only increase in the order records are appended,
so the order of commit records is the order of commits (D25).

A position of the file log is a segment's number above the record's
block id in it, the two of one width (D1628). A segment is at most half
of what a block id numbers, LOG.SEGMENT_BYTES at its most, and grows
past its size by at most as much again, which a block file's limit
enforces, so a block id never loses a bit. A log has 2^32 segments over
its life. Once the last is full it refuses every record, rather than
give a position that does not rise, and a directory holding a segment
past it is damage. The undo store's log has the same split and refuses a
batch past its last.

This one rule makes a transaction atomic across engines with no commit
protocol of their own to agree on. The engines are asked to validate and
then to commit, but the decision is one record in one log. A transaction
may change a row table, a column table and a plug-in engine's table, and
one commit record ends all of it. Each engine declares how its data
persists (D25).

- A logged engine is recovered by the database, which replays the log
  from the position the engine is durable through. Both built-in engines
  are of this kind.
- A forced engine makes its own writes durable as each transaction ends.
  Recovery undoes what a crash interrupted and redoes what a commit in
  doubt may never have told it.
- An external engine keeps its own durability, and its changes are not
  logged.
- An engine of no persistence holds scratch data, never recovered.

The choice rules some things out. An external engine decides its own
commits, so under the strict policy a transaction may not write its
table and any other. One commit point cannot cover an engine that commits
by itself.

## 8.2 What a record says

Every record names its kind and its transaction. The kinds fall into a
few families.

```text
row changes       insert, update, delete, rows inserted together,
                  a load's group (GROUP_LOADED)
large objects     a chunk or directory of an object, objects gone stale
definitions       a schema, a statement that defined or dropped,
                  an altered table, an index made, altered or dropped,
                  a spatial reference system or geometry column
outside any txn   a setting, a user, an owner, a user's leave to create
                  roles, a user's limits, how a user signs in,
                  a user's default role, whether the owner protects
                  a user, a user's log of statements turned on or
                  off, a statement that log keeps, a sequence's
                  resume point, what an index trained
ends and marks    commit, abort, a statement undone, a branch
                  over ranges prepared, a decision over ranges
                  let go
checkpoints       a checkpoint, an index entry gone stale
targets, groups   a restore point, a replica group's new members, a
                  cluster's range restored in place, a range's
                  bounds, a catalog a range took
```

A row change names its table, the generation of the table's storage and
the row's id, with the images redo and undo need (D25). An update keeps
the row after whole and of the row before only the columns it changed
(D475). Rows a statement inserts together are one record (D530).
The first user's record makes it the owner too, so no log a crash or a
view change cuts holds users and no owner (D2791). A user created takes
its limits, way of signing in and default role in that record as well,
and a new verifier the way given with it, as its flags say (D2793 to
D2795). The limits and default role one ALTER USER changes are one
record of the user with its verifier as it is, a flag of which takes
the role away, and the record that drops a user takes away its leave to
create roles (D2796 to D2798).

A definition is logged as its statement's text, with what the text alone
would not tell a replay. That is the engine a table went to, its
storage's generation, the statement's current timestamp and the epochs
of any sequence counters it made (D25, D62), among them the orders of
creation that end its routines' generated specific names. A byte of
flags follows, bit 0 of XQuery typed statically and bit 1 of epochs
that number its routines. An older record leaves bit 1 clear, and a
replay numbers its routines after the catalog it meets (D3410, D3412).
The records of a schema, a schema statement and an ALTER TABLE end in
the span tag of each spanning table they made, which a replay gives the
database before it makes them, so each takes the tag it had (D4234). A user's certificate
cutoff is logged in the user's own record, its verifier unchanged, so a
replica and a replay alter the user as the primary did (D3022). That
record's byte of flags has bit 0 of a verifier kept, bit 1 of a user
that owns the database (D2791), bits 2 to 4 of its limits, way and
default role after the verifier (D2795), bit 5 of a default role taken
away (D2797), bit 6 of a cutoff set, which follows all of them, and
bit 7 of a cutoff taken away. One record may own and set a cutoff both,
and replay restores all of it through `Users::replay_created`.

The records are logical. They speak of tables, generations and row ids,
and none names a page of the data file. An engine may lay out its pages
as it likes and change that layout, and the log does not notice.

The log holds no index entries. Its index records are definitions only,
and after a crash the indexes are mended or rebuilt from the rows (8.9).
The exceptions are a checkpoint's list of stale entries (8.8), what an
index trains, and a graph's links, below.

What an index trains is logged too, as an IVF index's centroids, its
quantizer's codec and the probes it measured to meet each target
accuracy (D1580). Training samples the entries in the order
they reached the index, so the copies of one index on the members of a
replica group would train apart. The primary logs what its copy trained,
outside any transaction, under the gate maintenance holds, and after the
index's own record when a build trains it. A build beside writers trains
as its fill ends, before that record (D1565), so a copy takes the
trained state before any write reaches it. A database following the log
trains nothing of its own. Its copy takes each such record in log
order and writes its lists anew of its live entries, each in the list
of the nearest logged centroid, which is the list an insert chooses. So
every copy holds the same rows in each list, and recovery replays the
record alike. An index recovery rebuilds of its rows takes the state the
log held of the one it replaces. The state is the index method's, opaque to the log.

The links of an HNSW or DiskANN graph are logged as well (D1584). A
node's links follow the nodes there as it is inserted, and writers
insert beside one another, so a copy inserting apart would link apart.
Each change the primary's copy makes of its graph is pushed as a delta
onto the index's queue, under the lock of what it changed, and the
queue is drained into a LINKED record outside any transaction as the
change ends. The record is appended unsynced, and the commit after it
syncs it. A run of the whole graph and what maintenance changes of it
have no commit after them, so they are synced as they are logged.
Each delta states what its part of the graph holds after it, so a
delta applied twice, or over pages written while it is made, leaves
what it would once. A list a back edge pruned in its order is logged
as the ids it kept and those it took in, with checks of the list before
and after. A copy holding the list after passes over it, and one
holding neither has lost the stream. That copy warns, builds the index
again of its rows, and waits for a run of the whole graph, which a
follower's node asks the primary for. The deltas are numbered, the
index's pages keep the number of the last, and a copy passes over
those it holds and refuses a gap. So recovery takes back the stale
entries such an index's checkpoint logged only once it has replayed
every record, as a change made before would take the numbers of the
changes after. A row rolled back is taken out of the index, and that is logged
too. A built index is logged whole after its definition, as a run that
empties a copy first and carries the codebook its build trained, and so is each index of a database recovered,
since recovery mended it before its log is set. The run ends with a
delta of its own, so recovery tells a run a crash cut from one applied
whole. A database that will serve, recovered or promoted, keeps an
index whose run a crash or a view change cut begun and serves at once,
and its index rebuild job builds the index again of its rows beside the
writers and logs it whole (D4288). A checkpoint leaves such an index
out, so an open from it finds the index unbuilt. A follower keeps a cut
run, as its stream brings the rest, but builds the index of its rows
when the log it follows goes on past a gap after the run, and then
waits for a run of the whole. A
copy replaying the index's definition builds no graph of its rows, as
the run after it empties the copy first. It holds a run begun until
that run ends, and meanwhile every approximate search of the index
declines and a follower takes no checkpoint. A follower, recovery and
a restore apply the records in log order, and a follower mends no such
index from its rows. Recovery does, once every record is replayed, as
the log holds no change undone only by recovery nor a collection the
crash lost. A hybrid index's vector part is logged so, and
its text part, which the log does not hold, is mended from the rows
replayed, or filled from them if a replayed definition made it.

A record of a table with encodings, compression or encryption, is
sealed whole through them, as the table's pages are (D48). Replay
matches on the kind with no catch-all arm, so a new kind does not
compile until replay handles it (D57).

## 8.3 Row and column tables in one log

The two built-in engines are one code base over one data file (D31). A
column table is a row table whose committed rows are frozen into groups
of compressed columns, its tree serving as the delta (6.5). A row
written to a column table goes into the tree and is logged as a row
change, exactly as in a row table.

Freezing writes nothing to the log. The maintenance thread moves rows
that every snapshot already sees from the tree into a group (D31). That
changes where the rows are kept, not what they are. The groups reach the
disk with the rest of the data file at the next checkpoint. If the
machine stops first, the table reopens as the checkpoint left it, its
rows still in the tree, and the row changes in the log are enough.

A load is different. A load into a column table that allows it writes
each batch straight as a group (D533, D1147). Where the table qualifies,
the group goes to a segment file of its own, not through the buffer
pool, and is logged as one GROUP_LOADED record (D1146). The record's last field is the group's
extent, the very bytes its segment holds, and the rows are in no other
record. So a load costs the log one record per group, not one per row.

Those bytes are written twice, to the segment and to the log, from one
buffer. The log must carry them, because a replica and a recovery to a
point in time have only the log to make the group from (D1146). The
extent numbers its pages within itself, so redo can append it to any
segment of its table. A group too large for one block of the log goes to
pages and is logged as rows.

```text
txn 7  GROUP_LOADED  facts   rows first..last  extent        written at once
txn 7  UPDATE        items   row 41            before, after held
txn 7  INSERT        events  row 900           after         held
txn 7  COMMIT        timestamp, wall time,     written with the held two
                     floor, global
```

Here `items` is a row table, and `events` and `facts` are column
tables. The global timestamp is 0, as the transaction runs on one range
(8.9). A group's record is the one row record not held to its commit
(8.4). It is written as soon as its group is, after whatever the
transaction holds, so order is kept. Until its transaction commits, the
group is stamped with it, and no other transaction sees it (D533). After
a crash the table holds apart each group its stored directory still
marks with a transaction. Recovery keeps those whose transaction
committed before the position the table is durable through, and drops
the rest. Redo then
appends again, from the log, each group whose transaction committed
later (D533, D1146). A group of a transaction that did not commit is
simply absent, so a group is never undone.

So row tables, column trees and loaded groups meet at one commit record.
Other designs are possible, and each gives up something this one keeps.
A log of its own for the column store would need a commit protocol
between two logs, and a replica would follow two streams. Logging a
group as the data file's pages it lands on would tie the log to one
file's layout, so a replica or a restore could not place it elsewhere.
Logging a load row by row would cost a record per row, and redo would
have to freeze the rows again. The price of this design is a log that
grows by the full size of every load.

## 8.4 Records held until commit

A transaction does not append its records one by one. It encodes each
row change as it makes it and keeps it in a buffer of its own. At commit
the held records and the commit record go to the log in one write (D470).
A transaction that rolls back with all its records still held writes
nothing.

Three cases write early. A transaction holding more than a bound writes
a run of its own and goes on holding. A definition a transaction logs
apart from its rows writes the rows first. A checkpoint, before it takes
the log's end, writes what every open transaction holds, so the image
never holds a change whose record comes after it (D470).

A record reaches the log only while its transaction may still commit, or
with its abort record after it (D1250). Recovery cannot tell a rollback
from a crash, so the rule is kept where records are written.

## 8.5 Commit and group commit

A commit runs in the order 7.3 gives. The log's part of it is two
steps. The commit record is written with the records held (8.4), and
later synced, and the transaction commits at that sync. Locks are
released before it, so the next writer of a hot row does not wait for
the disk, and snapshots are taken at the durable timestamp, so no
snapshot sees a commit a crash could lose (D441, 7.4). A crash loses
only a suffix of the log, so what any snapshot held is a prefix recovery
keeps.

Commits that wait for a sync form a group in the transaction layer
(D740). The first to come while no sync runs leads. It syncs once
through the last record queued, marks every commit that sync covered
durable in one pass, and wakes each alone. Those that came during the
sync form the next group. No lock is held during the sync, so appends
and commits go on meanwhile. The leader wakes the next group's leader
before its own group, so the next sync begins while that group is woken
(D3831). A commit tells its thread's host as its wait for the sync
begins and ends, and the server gives the commit's worker up meanwhile,
so the commits one sync takes grow with the clients that commit, not
with the workers (D3830).

## 8.6 What a crash may lose

Three settings choose what a crash may cost, each trading commits a
crash may lose against the cost of a sync.

LOG.COMMIT_SYNC is a session's choice. When it is OFF a commit returns
once its record is in the log's buffer, and other sessions see it at
once (D441). A crash before the next sync loses that commit and every
commit after it, so recovery still finds a prefix of the commits (D25).
LOG.SYNC_AFTER_MS bounds how long such a commit waits for a sync. Because
the file log buffers its records in memory, a failure of the process
alone may lose such a commit too (D921).

LOG.DURABILITY is the database's choice of what a sync does, from
nothing to the data and all its metadata (D25). Only a sync that
reaches the disk claims records durable. The strict policy takes a log
that syncs nothing as not durable. A replicated database's journal
ignores the setting, because the consensus needs a record durable before
it is acknowledged (D57).

## 8.7 When a sync fails

A failed sync stops the database taking changes (D25). What it should
have made durable may be lost, and some systems forget a failed write once
they report it, so a second sync could succeed without it. The file log
therefore fails every later sync too.

The database then refuses row changes, commits that wrote, definitions
and checkpoints. Reads, rollbacks and commits that wrote nothing go on.
An abort record that cannot be appended after its transaction's records
stops the database the same way, or recovery could put rows back over
later commits (D1258). Each change after is refused as an I/O error,
or as a connection lost if the log refused the record as one, as a
group's log does while its replica takes no record (D1618).

The transaction whose sync failed is in doubt. Its session is told that
whether it committed is not known, it never becomes durable, and no
snapshot counts it (D25, D441). Recovery decides when the database is
opened again. The transaction commits if its record is read back and is
undone if not. A record whose sync failed may still be read, from the
system's cache, though no later sync would write it, since some systems
mark such pages clean. So an opening writes again and syncs each record
past where its image says the log is durable before it appends, and the
catalog writes again its last record, so what recovery reads is durable
(D4320).

A database a group keeps is opened again in place by its replica's
driver (D1429). One kept by no group is opened again by the same code,
with the options it first opened with, once its directory has room for what the
log writes ahead, which a file written and synced there shows (D3820).
A job of its own looks each second, if the program asked for it, as the
server does. After a failed try it waits a time drawn evenly below a
ceiling that doubles with each failed try in a row up to a cap (D3825),
so databases one disk stopped together try apart. The handles of its old
service are fenced by kind as the service ends, so a segment of the old
log written as it is dropped cannot write over the new log at the same
offsets (D3821). For the same reason a transaction rolled back once the
changes stopped appends no abort record, which recovery would not need
(D3822). Each service makes the database's own files through a view of
its own, which makes none once the service has ended or its changes
stopped, so no append that checked before the stop begins a segment after
it (D3824). A group's journal is kept beneath those views, through the
database's file manager, as it outlasts every service and its driver
alone writes it, so its log goes on beginning segments after the service
that opened it ends (D4313). Closing such a database takes no checkpoint, as none can claim
what the log may have lost. It is closed as a crash leaves it and gives
its directory's lock up, and recovers as it opens (D3823). The server
gives up the lock of a database it opened whenever it closes it or the
database fails, whatever the program's close did (D3826). While it is
opened again its state holds no log until the log is opened into it, so
a statement of any session but the opening's own is refused, and one
that asked its service before the new service began asks again once it
has taken its state. No commit is then told done that no log keeps
(D3827).

A log may answer an append in doubt, the record perhaps stored though
the append failed, as a replica's log does when its journal write fails
part way. The database takes that answer for a transaction's records or
a definition as it takes a failed sync, and the commit it touched is in
doubt the same way, with no abort record after it (D3401).

## 8.8 Checkpoints

The data file is shadowed (D30). Every write to it, an evicted page
included, goes to a side file, and a batch of those writes reaches the
data file only when a checkpoint commits it (9.5). After a crash the
data file is exactly as the last checkpoint left it.

This is how the log reaches the disk before the data it explains. No
page is compared with the log as it is evicted. A checkpoint syncs its
record, and every record before it, before it commits its batch. The
order of the steps keeps the rule. So the storage layer never maps a
file into memory, where the system would choose that order (D30, 9.2).

```text
fold        each index method writes anew what its open
            would otherwise rebuild                      writers go on
gate shut   write held records, take the log's end L,
            each engine notes what it holds through L    writers wait
gate open   log stale index entries and large objects
            log and sync the checkpoint record
            each engine writes its pages as they stood at L, commits
            record the image in the catalog file
            truncate the log behind the image's start
```

A writer that appended its commit record before the checkpoint record
may sync it only after the truncation removed its segment. The
checkpoint's sync made that record durable already, so the file log
counts the segments its truncation removed and syncs a position in one
as durable at once (D3470). The commit is not put in doubt.

Writers wait only while the pages changed since the last checkpoint are
marked owed to this one. The pages are then captured copy on write as
writers go on (D590). Whoever reaches an owed page first takes it as it
stood at L. A writer copies it before changing it, an eviction captures
it, and the checkpoint's walk takes the rest. This is the two-version
scheme of Ren, Diamond, Abadi and Narasayya, "Low-Overhead Asynchronous
Checkpointing in Main-Memory Database Systems" (SIGMOD 2016), applied
page by page. Readers do not
take the gate at all.

The image may hold changes of transactions still open at L. Older row
versions live in an undo store that does not outlive the process, so
the log's before-images are what recovery undoes those changes with.
The engines prepare their capture before the image is recorded and
commit it after, so a crash between leaves the files as the image the
database opens by left them, and never past it (D4040). A checkpoint
that fails after its seal and before its image is recorded leaves its
batch waiting, and none is taken until the database is opened again
and recovered from its log. The image may also hold index entries of versions waiting to be collected. A
crash loses the collection, so the checkpoint logs each such entry after
L, and recovery from that checkpoint takes it back.

Before the gate shuts, each index method folds what its open would
otherwise rebuild (D2753). An HNSW index keeps its graph as an image
and a log of the changes since, and an open applies that log, a run of
deltas a record (D1584). Its fold logs the deltas queued, marks where
the log ends and reads the last delta's sequence and each node's count
with appends held, then writes a new image of the nodes counted while
writers append to the old log, and then names the image and a new log of
the records appended meanwhile. It folds only a log whose replay would
cost more than the image, as measured. The capture then holds the new
image, so an open after a crash replays only the deltas the fold left.

The image records the definitions, where each table and index is, L,
the first record of the oldest transaction open at L, the covered
timestamp with the abort records' timestamps past it (D1503), and the
highest commit timestamp a version it holds may carry (D1607). It names
the database's id (D1641), and the positions of each log stream, the
database's own first (D1643). It names the highest transaction id and
the highest commit timestamp apart, and a database opened again moves
each counter past its own, so the timestamps stay dense whatever ids
it gave (D1644). The log is cut back no further than that oldest
transaction's first record, than any table still needs, or than the
archive has copied (D163). A checkpoint falls due after enough row
changes or bytes written (D25, D1137), and runs as a job no transaction
waits for. A log that holds its records in memory, as a replica's does,
also asks one once the records since the last take a sixteenth of the
memory budget, so the memory it holds is let go (D3306). A following
database counts them to the last record it replayed, as its checkpoint
holds no more. The one that holds a range's records as it is restored
in place lets none go, so they all reach the range's log (D3752).

## 8.9 Recovery, the one replay

Recovery reopens the tables and indexes as the last image left them,
then reads the log from the image's start, or earlier if a table needs
it.

```text
analysis   which transactions committed or rolled back, which
           statements are undone; definitions replayed in order
settle     each load's groups kept or dropped
undo       newest first, each change that does not stand
redo       oldest first, each change that stands and the table lacks
indexes    mended where rows are touched, or rebuilt
```

Undo runs before redo. That is right because a row has one writer at a
time until that writer ends, so undoing backwards and then redoing
forwards leaves each row as the last change that stands left it. An
engine applies a change by making the row hold a value outright,
whatever it held, so applying a change twice is applying it once (D25).
A crash during recovery is recovered the same way.

A change is passed over if its table is gone or its storage has a newer
generation. A change whose commit came after the table's durable
position is redone even if its pages hold it, so that its version is
stamped committed. The changes read spill past MEMORY.WORK_BYTES, so
recovery's memory does not grow with the log (D38).

Indexes come last. An index reopened as the checkpoint left it is mended
for each row recovery touched. Its entries under the keys of that row's
images are gathered as the change is redone and taken back in batches,
spread over the workers by row. Each entry is looked up before it is
removed, as most are not there and a removal's write latch has its page
written back even when nothing in it changes. Each look up finds the one
entry, however many rows share its key, or reads a key's rows once for
the batch where the method cannot find one entry (D2750). A B-tree or
hash index holds back the change of shape its removals would make while
a batch is taken back, so they change only entries. A tree notes each
leaf left empty or sparse and takes none out, and a hash table merges no
buckets. After the batch, the workers take out the leaves noted, each
parent's in page order on one worker, as no two parents' leaves share a
page. The pages are then freed in number order and the buckets merged
back. Any other index has its entries looked up on the workers and those
still there taken back after, in order, each index's by one worker. So
the pages a removal frees are freed as one thread frees them, whatever
order the workers ran in (D1497). The image after of a change logged past
the capture is left out, as the checkpoint captured nothing after its
position (D590), so an insert after it takes back nothing. The rows each
change touched are kept in a list of
their own, which spills like the changes, so the changes are decoded no
more. Once the replay ends, one entry
under each row's present key is made, a load's group at a time (D1235).
The list is read a segment at a time, its rows sorted and each read once
in row order, after the store of older versions has begun its life
(D1546, D1607). Every version read is committed by then, so no read
walks to an older one. Each entry is asked of the index by whether the row has it
under the key, which a method that keeps its entries by key and row id
answers by one look up, so mending costs as many look ups as recovery
touched rows, however many rows share a key (D1497).

Nearly every entry made is one the index never had, of a row written
after the checkpoint, so the adds run on up to EXECUTOR.WORKERS threads,
in batches of MEMORY.WORK_BYTES (`db/recovery/mend.rs`). Each index has a
worker of its own, adding in the order one thread would. An HNSW or
DiskANN index's entries are spread over every worker by row and added
through its concurrent load, and a full-text or JSON index's adds are
prepared on the workers and made after in order. No two workers add one
entry, so the indexes hold what a mending on one thread leaves (D1529).

An index its method cannot reopen, or one defined since the image, is
built again from its table. The open reports how long its catalog,
replay, mending, building and image took, of the replay its decoding and
taking back, of the mending its reads, and the entries each index method
is given with its workers' time, so a slow open names its phase.

A database closed cleanly has nothing to replay (D1164). Its open reads
the catalog, the log from its last known end (D1143), each pager's header
and free list, and each table's and index's meta page. What a statement
needs past that, a vector index's structure and a table's zones, is read
on first use or by the maintenance job, so such an open reads as much
however much the database holds (D1497).

This replay is the only code that applies records. A replica runs it as
records arrive, and a restore runs it over a log seeded from a backup
and the archive (D57). A kind of record recovery handles needs nothing
more anywhere else.

A branch over ranges prepared is a transaction left open with a prepare
record and no end (D3776). Recovery undoes it as it undoes every such
transaction, and notes it with the changes it made that stand. Once the
database serves, before any session runs, an abort record ends the old
transaction, and a transaction of its own makes the changes again and
prepares under the branch's name and hybrid time. Its reads are not
logged, so it counts as having read the whole of each table the branch
joined, which refuses more than it must and never less. No branch kept
again refuses another kept again, as their first prepares ordered them
against each other, and an opening that finds one refused says its log
is broken rather than guess either's outcome (D4304). Commit records
name the global timestamps of the branches that committed, and a
checkpoint's image carries the greatest of them, so a range's clock
reads past them however far back its log is cut (D3777).

The branch on a transaction's anchor range is the coordinator's own,
and its prepare record names the transaction's other ranges. Another
branch's prepare record names its fellows, the transaction's ranges but
the anchor, so a branch kept again can ask them while its anchor cannot
be reached (D4250). Its commit
record is the transaction's decision, made durable before any other
branch is told, and the anchor keeps the decision for the branches that
have not learned it. Replay keeps it again from the two records, and a
checkpoint's image carries those kept. Once every branch has learned it,
an end record lets it go, and is not synced, since one lost leaves the
decision kept and a branch asking again is answered as before. An
anchor's branch the log leaves prepared and undecided is not kept
again, as its coordinator is gone, and a branch asking of it is told it
rolled back. The anchor commits nothing it keeps no record of, which is
the presumed abort of two-phase commit (D3777).

## 8.10 Torn tails and damage

A crash may cut the last write to the log short, which loses nothing
committed. Damage is different. It is bytes once whole that have
changed, and cutting past it would lose commits.

The file log tells the two apart as it opens, by the rule every block
file keeps (D25, 9.4). The first block that is incomplete or fails its
checksum ends the valid part. If no valid block follows, the rest is a
torn tail, cut off, and any later segment is removed, since a sync seals
earlier segments first. If a valid block does follow, the bad bytes must
show an interrupted write, which is a sector of zeros, a zero length or
a block running past the file's end. Otherwise the log is damaged and
refused, and nothing is cut. A segment missing between two others is
refused too, and so is a segment naming another stream or another
database, whose records are not this log's to replay (D1641).

## 8.11 Backups and the archive

A backup reuses a checkpoint and the log (D160). It takes a checkpoint
and copies its image, whose writing claims the backup's id, so two
backups never share one (D1594). It copies the files while readers and
writers go on, no later checkpoint freeing what it copies, and then the
log's records from the image's start to the log's end, synced first.
Restoring a backup is recovery after a crash at the moment the copy
ended. So a target is met only once every record the backup holds is
replayed, and none before that moment is recovered from it (D1591). A
restore with no backup named takes the newest that ended before its
target, by the positions and times the backups and their history
record (D1590). A backup's manifest is a stream of blocks in its
object, a head, then each file's block and the runs of its chunks, so
its length and counts are bounded by no block (D1629). A restore
stages the database beside its directory and renames it once whole,
but one into a store, which renames nothing, makes it in place in the
directory's space, marked until it is whole (9.9, D3591).

The archive is the log's durable records, read through the `Log`
contract and written out in segments (D163). A recovery to a point in
time is crash recovery over a seeded log, which serves the backup's
records and then the archive's up to the target (D164). Recovery cannot
tell it from any other log. A restore begins a timeline of its own, so
it never writes over the archive it came from (D165). It reads its
records through once before any work, so it knows whether its target
is met and where its timeline branches (D1593). Then it claims the
timeline by writing the timeline's history, which no other restore can
write again, so restores at once each begin their own (D1592). The
history names the timeline's lineage, its ancestry and when it began,
and the database that begins a timeline records that lineage in its own
backup history (D1598). A database restored with no archive named, or a
copy made while its parent did not archive, claims its timeline so as it
first archives, and archives nothing under another database's history
of it (D1597). Only a restore or a copy begins a timeline, so SET
DATABASE refuses ARCHIVE.TIMELINE. A refusal is kept up a round each,
told once as an event, and shown in ARCHIVE_STATUS (D1615).

A clean stop archives every durable record the archive lacks before the
database reports closed, by the forced round `archive_now` takes, after
the closing checkpoint, so the records short of a segment go as one of
their own (D4150). The next round, as the database runs again, lists
the archive and begins past that segment's last record, so a restore
reads each record once. A target out of reach is tried again for no
longer than ARCHIVE.TIMEOUT_MS, and SERVER.SHUTDOWN_TIMEOUT_MS where a
server sets it, and the stop then tells the archive behind at its last
record (D4151). A replica group's primary archives so as its node
stops, before it is deposed, as a deposed database archives nothing
(D4152).

## 8.12 Replicas

Replication moves the log, the catalog and the durable files as bytes
it never decodes (D57). A replicated log is another `Log`, whose sync
returns once the group has committed the record, so the commit point
stays the core's. A following database applies records by the same
replay, and when promoted it aborts every transaction its log left open
(D57), but for a branch over ranges prepared, which it keeps again as
recovery does (8.9). An anchor's branch is not kept again, so it is
aborted with the rest, and the promoted database serves no statement
until the branches it keeps hold their locks again (D4304). A commit record carries the floor its reader on a replica moves
its covered timestamp by, and an abort record the timestamp its
transaction took, so every timestamp is named by a record (D1500,
D1501). A member promoted begins no timeline, as its log goes on with
its group's, and lists the archive again before it archives, so it goes
on after the last segment any member archived (D1599). Chapter 12 covers
the rest.

## 8.13 Copies as of a point

On a store (9.9) each checkpoint is kept as an immutable object naming
the files as it left them (D1537), and STORAGE.RETAIN_SECONDS keeps the
log after the oldest one kept (D1542). A read as of a log position is
then a kept checkpoint and the log after it, the recovery a crash there
would run (D1538). A copy is made so (D1539). It takes the newest kept
checkpoint at or before the point, writes the parent's records from that
checkpoint's start to the point as one object, pins the checkpoint, and
puts its descriptor and then its first manifest, which names the
parent's objects without copying them. Its first opening recovers it
through a seeded log of those records, as a restore does (8.11), begins
a timeline past the parent's (D165), checkpoints and marks itself
settled. A copy then writes objects of its own space alone, so it never
changes its parent and the parent's later changes never show through
(D1540). The point is a log position, which a distributed read names
too (D1545).

A cluster's range is restored in place from a kept checkpoint and its
records the same way, but its log is its group's and only grows. So the
restore appends a mark naming the point, and the records after the
point up to the mark are undone. A read of records for a copy or a
restore that crosses a mark, and a point the mark undid, are refused
(D3751, 14.12).

A range's bounds are records too. Each change a hand-off makes to them
is logged, and a range made new logs the catalog it takes from the range
handing it keys as one record, so a crash or a standby promoted finds
both again by replay (D3791, D4190, 14.6).

## See also

- Decisions D25, D30, D31, D38, D48, D57, D62, D160, D163, D164, D165,
  D441, D470, D475, D530, D533, D590, D740, D921, D1137, D1146,
  D1147, D1235, D1250, D1258, D1537 to D1545, D1590 to D1594, D1597
  to D1599, D1615, D1618, D1628, D1629, D1641, D1643, D1644, D2791,
  D2793 to D2798, D3022, D3410, D3412, D3591, D3776, D3777, D3791, D3830,
  D3831, D4190 and D4234 in RULES.md.
- The contracts `Log`, `LogStorage`, `TableStorage` and `Standby`.
- The modules `src/log`, `src/txn`, `src/db/checkpoint`,
  `src/db/recovery`, `src/db/standby`, `src/db/backup`, `src/backup`,
  `src/disk`, `src/engine/rows` and `replication/`.
- Databases, Replication, Backups and Recovery, and Stores and Copies
  in the Operator's Guide, for recovery, checkpoints, replicas and backups as an operator
  sees them.
- Chapter 2 for the rules of one commit point and one replay, 7.2 to 7.4
  for versions and the durable timestamp, 9.2 and 9.5 for the shadowed
  data file, chapter 12 for replication.

Previous, [Transactions and Versions](07-transactions.md). Next, [The Storage Foundation](09-storage.md).
