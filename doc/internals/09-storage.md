# 9. The Storage Foundation

Below every engine, index and log of Turborel sits a small set of
components that keep bytes in files. This chapter names them from the
bottom up and says what each promises the one above it. It explains why
every built-in table and index shares one file, how that file changes
only at a checkpoint, and how pages and blocks check themselves as they
are read.

## 9.1 The layers

Each component knows nothing of the components built on it (D30). A
file system knows nothing of pages, a pager nothing of rows, a buffer
pool nothing of transactions. Each can then be tested alone, broken on
purpose by a test's file system, and replaced, and no engine reaches
past its layer to the disk.

```text
engines and index methods   row and column store, B-link, hash, vectors ...
buffer pool                 frames, latches, pins, Eviction
pager                       fixed pages, updated in place
shadowed files              the data file, shadowed plug-in directories
encodings, checksums        Encoding and HashFunction, under both file forms
file manager                every file of a database, bounded and fenced
file system                 FileSystem, the system's, memory or a host plug-in's
```

The log, the catalog, the undo store of older row versions and the
segments that loads write sit on the file manager directly, as block
files. Only the data file and the shadowed directories of plug-ins go
through the shadowed layer. A database kept in a directory therefore
holds few kinds of file.

| File | Form | Class |
|---|---|---|
| the catalog | block file, appended and synced | durable |
| the data file | pager file, shadowed | durable |
| its side files | block files | durable at commit |
| the log | block files in segments | durable |
| the undo store | block files, never synced | unsynced |
| loads' groups | block files in segments | durable |
| spill areas | pager files | scratch |
| plug-ins' directories | as each declares | as each declares |

A database kept in memory runs the same stack on a file system in memory
whose files are reserved of its memory budget (D56). Nothing above the
file system can tell the difference.

## 9.2 The file system

The file system is a contract, `FileSystem`, with `DiskFile` for an open
file (D30). A file made or removed survives a crash only once its
directory is synced. A lock on a file is exclusive across processes
until it is dropped. Every failure is an SQL error, never a panic, and
any method may be called from several threads at once. The contract
also renames and removes whole trees, as a restore moves what it staged
into place. By default that is the operating system's own, and a host
plug-in's file system does it itself (D162, D251).

Every read and write names its offset in the file. Threads then share a
file with no cursor between them, and reads and writes of ranges that do
not overlap never affect each other. The built-in file system runs on
each platform whose standard library offers positional I/O.

How durable a write must be is chosen by the caller at each sync, from
nothing to the data and all its metadata (D30). Only the layer above
knows what must reach the disk and when. The log syncs a commit, the
shadowed layer syncs a checkpoint, and a spill area never syncs.

Files are never mapped into memory (D30). A mapped file is written back
when the operating system chooses, and Turborel must choose. A
checkpoint must sync its log record before any page of its batch reaches
the data file (8.8), and the data file must change only when a
checkpoint commits (9.5). A mapping would break both promises, and it
would put the page cache outside the memory budget. The price is a cache
of the database's own, the buffer pool, and read-ahead of its own.

A database may be given another file system. A program may keep its
files in memory, and a host plug-in may keep them wherever it likes
(D251). A host plug-in's write or sync that fails stops the node, since
the database cannot then say what is durable. The tests use file
systems that fail, tear or slow writes on cue, and one that loses what
is not synced when it crashes.

## 9.3 The file manager

Every file a database opens, makes, removes or locks goes through one
file manager, which wraps the file system the database is given (D56).
It gives each file a kind, an owner and a class of durability, shown in
INFORMATION_SCHEMA.FILES. A durable file is synced as its owner says. A
file durable at commit holds a batch a crash throws away unless it
committed. An unsynced file is begun anew at each open, and a scratch
file is cleared at each open.

The manager bounds the descriptors a database holds open, by
FILES.MAX_OPEN. Past the bound, the idle file whose last use is the
oldest is closed and opened again on its next use. If the system itself runs out of
descriptors, the manager answers the same way, closing one of its own and
trying again (D1136). Work may slow, but no statement fails for it.

A file closed with writes not yet synced could lose an error, since a
system may report a failed write in the background only through the
descriptor that made it. So such a file is closed after the clean ones,
and synced first. If that sync fails, the failure is kept for the file's
next sync, so no later sync can stand for writes that are lost.

The manager also fences the database (D56). A file system may give the
directory's lock to a second opener while the first still runs, as when
it believes the holder crashed. Before each write, change of size, sync,
creation or removal, the manager asks whether the lock is still held.
From the first time it is not, every such call is refused, and the old
database's sessions roll back in memory only. Without the fence a stale
session could write its commit at the old end of a log the new owner had
written past.

Plug-in engines and index methods keep files in a directory each, given
to them through the database (D56). Each declares its directory kept as
written, the plug-in syncing what it must, or shadowed like the data
file, so it reaches the disk at the database's checkpoints.

The manager also counts the bytes the database's files hold (D1480). As
the database opens, with its directory's lock held, one walk of the file
system finds every file under the directory and its length, so the
count is right after a crash. From then on each file it opens shares a
cell with the count, and a write past the end, a change of size, a
removal or a rename moves the count by what moved. No statement walks
the directory, and `Database::bytes_on_disk` reads the count in one
load, as the server's table of counts does (D1487). STORAGE.MAX_BYTES is judged against it (D1482). A change is
admitted while the count, what the change writes and a reserve stay
within the limit. The reserve is what a checkpoint may write before it
frees anything, twice the side files and the buffer pool, as its capture
and its copy into the data file both hold them, and the catalog and a
segment of the log. So the work that frees room still runs as the files
near the limit. A transaction that may add is admitted again at each
record it holds, and a large object's chunk or a batch of rows before
it is written, so
only the pages written back between two of those checks go unchecked.
They are at most the pool and one row's pages, which the reserve's
second count of the pool covers. A member of a group also fits what the
others told of their room (D1483).

What the database grows on its own is held within the limit by the same
count. A checkpoint is owed once the log since the last and the side
files, as the reserve counts them, are as much as the room the limit
still leaves free, since a checkpoint alone gives that room back and the
settings that time it may lie past the limit (D3420, D3926). So a
checkpoint begins while the writes that go on as it runs have as much
room again as those that made it due, and one whose data nearly fills
the limit checkpoints as soon as it gives anything back. A write growing a scratch file past what the
count holds is admitted against the database's own limit with the
reserve, as a change is, so a recovery spilling a long log stops at the
limit rather than past it (D3422). Its refusal is the condition a change
past the limit gives, and an event tells it at most once a minute. A
replica's staging is counted and admitted the same way through a file
system the manager's count follows (D3423), a plug-in's transfer copying
its export out through it as its fetch is done, so a refusal leaves the
fetch to wait (D3426). A cluster log node's groups keep their files
through the same file system made only to count, and the node admits a
client's append before its group takes it, since a member must hold
what its group commits (D3425). Scratch files of every name,
and the staging, are cleared as the database first opens, so nothing a
killed process left is counted (D3424).

## 9.4 Two forms of file

Turborel writes files in two forms only. What is appended and read in
order is a block file. What changes in place is a pager file.

A block file is a header and a run of blocks, each appended after the
last and addressed by its offset (D30). A block carries its length, a
digest of its length and payload, the payload, and its length again, so
a reader can walk either way. Offsets grow in the order blocks are
appended, so they can serve as positions in a log. Appends from many
threads write at once, each into a range of its own, and a block is
readable only once every block before it is written, so a reader never
meets a gap. A write that fails leaves a gap no reader can cross, and the
file takes no more appends until it is reopened.

Opening a block file tells a torn tail from damage, by the rule 8.10
gives for the log (D25, D30). A tail a crash cut short is cut off, and
bad bytes with a valid block after them refuse the file unchanged unless
they show an interrupted write. The log, the catalog, the side files,
the loads' segments and a backup's objects all follow this one framing
and this one rule (D161).

A block file's header names whose log it is, a log stream and the id
of the database that keeps it (D1641). A database's log makes and opens
its segments for its own stream and id, and refuses a segment naming
another, as one copied in from another database would. A block file of
no log names no owner and is not checked.

A pager file is a header and pages of one size, read and written in
place by number (D30). Above the pager a page's content may be of any
length, and what does not fit goes to overflow pages, listed as runs of
consecutive pages so they are read in few reads. The pager allocates and
frees pages, reuses free ones before it grows the file, and shrinks it
when its last pages are free (D1122). The free list on disk is the one
of the last sync, which two meta slots in the header record in turn,
each checked by a digest of its own, so a sync torn in one leaves the
other to read.

Every page ends with its version, its own number and a digest of its
body, version and number. A torn or corrupted page fails the digest, and
a page written in the wrong place names the wrong number. The version is
the database's latest commit timestamp as the page is written back, so
a page is never older than a commit whose change it holds (D1642). A
read that knows the last version written gives it as a floor, and a
page below the floor is refused as stale, as a lost write or a page put
back from an older copy leaves it. A plain read gives no floor. One
module writes, reads and checks the version, and every part that needs
it calls that module. The pager knows nothing of what pages
hold, of caching or of logging. Two writers of one page are kept apart
above it, and so are torn writes, by shadowing. The page size and the
checksum function are fixed when a database is made (D30, D48).

## 9.5 Shadowed files

The data file is shadowed (D25, D30). Its writes never reach it between
checkpoints. They go to one of two side files beside it, block files of
their own, and a read finds the newest. Nothing in a side file needs
syncing as it is written, because a crash throws away what has not
committed. So the buffer pool may evict a dirty page at any moment.

```text
writes    into side file A                   reads find the newest
seal      A becomes the batch, writes go into B
capture   owed pages, as they stood, put into A
prepare   A synced, then a block naming the checkpoint synced
image     the catalog records the checkpoint's image, A's commit
copy      A's granules copied into the data file, synced, A forgotten
```

A checkpoint seals the side file being written, which writes nothing,
and new writes go to the other. The pages it owes are captured into the
sealed batch as writers go on (D590, D1139). Then it prepares the batch,
records its image, and only then commits the batch (D4040). The image
is the commit point of every file the checkpoint wrote, since each file
commits on its own. A crash before the image is recorded leaves each
file as the last checkpoint left it, as a batch prepared for a later
checkpoint than the image names is thrown away when the file is opened.
A crash after it finds the prepared block or the commit block, and the
copy is made again. So the tables are never ahead of the image they are
opened by, whatever definitions, loads or index builds came between. At
most one side file can hold either block, because a batch commits before
the next is sealed. A batch sealed for a checkpoint that fails before
its image is recorded is never committed nor sealed over, so no
checkpoint is taken until the database is opened again. The row store
therefore captures after every other engine and after the plug-ins'
directories are sealed, so a capture refused before it leaves nothing of
its sealed.

The copy reads its runs from the side file together, up to the bound
D3911 sets, before it writes them into the data file together. Past FILES.MAX_OPEN
a file is closed to open another, so a copy that went from one file to
the other at each run would open and sync each at every run.

Each granule has one block of its own in a side file. Its first write
appends the block, and every later write goes over it in place, whatever
else that write covers, a cut between too, and so does a capture. So a
side file holds a page once however often and by whatever writes it is
written back, and is never larger than its file with each granule
framed (D3490). The blocks of granules written together lie end to end,
so a page written back again is one write. Blocks are checked when a side file is
opened after a crash. While the database runs they are read back with no
second check, since the page they hold checks itself where it is read.
A read looks each granule up once, and reads the blocks of a page's
granules lying end to end with one read, so a page missed while its
granules wait in a side file costs one system call (D3842).

So the log reaches the disk before the data it explains with no log
position on any page. Eviction writes only to a side file, and 8.8 gives
the order of a checkpoint's steps that keeps the rule.

A shadowed file commits alone, never together with another. That is why
the built-in engines and index methods share one data file. The row
store's and column store's tables, the B-link and hash indexes, and the
spatial, text, document, graph and vector indexes are all its pages,
read through one buffer pool (D31). One commit then holds every table and
index as they stood at one log position, and recovery starts from a
state where they agree. The column store's frozen groups are pages of
the same file. A group a load writes straight to disk goes instead to a
segment of its own outside the shadowed file, and the data file's pool
reads it from there (D1146).

The design rules several things out. The log carries no page images and
stays logical. Recovery never repairs a torn page, because the data file
never holds one. There is no file per table, so a dropped table's pages
go back to the free list. The cost is that each page changed since the
last checkpoint is written twice, to its side file and into the data
file.

## 9.6 Encodings and checksums

Data may pass through encodings on its way to a file, compression and
encryption among them, each an `Encoding` (D30, D48). A pipeline applies
them in order as data is written and in reverse as it is read. The block
manager encodes each block's payload and the pager each page's content.
Decoding gives back exactly what encoding takes in. An authenticated
encryption refuses bytes it did not make, and in a pager file a page
made for another page number. An encoding may lengthen what it encodes,
so the pager keeps room in every page for the most it may add.

The core holds no encoding. Compression and encryption come as plug-ins
on vetted crates, because the core has no dependencies and cryptography
written here would be unreviewed (D3, D26, D48). Keys come from a keyring
the node gives the plug-in, never from the database's files, or
encrypting would hide nothing.

A file's header names the encodings that wrote it, by ids never changed
or reused, and each data page names its own. A change of
STORAGE.ENCODINGS therefore applies at once to new writes, and pages
written before are read through the encodings they name. A background
job writes old pages again in the new form (D48). Once every page is in
it the header says so, and the sweep resumes after a crash with nothing
else recorded.

A table's ENCODINGS option seals its rows. That is the engine's work,
not the pager's, because tables share one data file whose pages keep
their slots whatever their encoded length (D48). Sealed data names its
encodings, so the option changes in place.

Every block and page is checked by a `HashFunction` whose id the
header names (D30, D460). A digest is bytes in a fixed order, never a
native integer, so a file checked on one machine verifies on any other.
Fast checksums are built in, and cryptographic and keyed ones come as
plug-ins (D26). The built-in ones run their loops on the kernels a
database registers, the processor's vector or checksum instructions
where it has them, with every digest unchanged, so a file checked one
way verifies the other (D572, D3840). A keyed function names its key beside each digest, so a
file stays readable while the key changes. A keyed digest shows who
wrote a page, but not that it is the latest one written there (D26).

Checksums are checked where bytes come back from a file, as a page or a
block is read, and not again in memory. Checking in the database rather
than trusting the file system means damage is found on any file system
and device. A host plug-in may serve encodings and checksums from its
own process, one call per page, never inside a critical section (D246).

## 9.7 The buffer pool

The buffer pool keeps a number of frames, each holding a page of a
pager file or a block of a block file (D30). The number follows
STORAGE.POOL_BYTES while the database runs (D2521). A written page is dirty
until the pool writes it back, on a flush, a sync, or when its frame is
wanted. Blocks are cached for reading only, since a block never changes.

A page is used through a guard. Reading takes the frame's latch shared,
writing takes it exclusively, and either keeps the frame from eviction.
A thread must not latch a page it already holds. The latch is the
standard library's. One of the database's own design would need a
reviewed exception to the rule against unsafe code (D30, R-SAFE-1). No
lock is held during I/O, nor during a call into the eviction policy
(R-ERR-4).

Which frame gives up its page is a contract, `Eviction` (D30). The pool
tells the policy which frames are used and asks it for a victim, and
checks each proposal again, since it may be stale. CLOCK, after Corbató
(1968), is built in, and a program may give the data file's pool another
policy before the database opens.

A host plug-in may shape eviction, but is never asked on a miss (D283).
A victim is chosen on every miss, under the frame's latch, and a call to
another process there would cost every read that misses. Instead the
plug-in programs the pool's own evictor. A job sends it a sampled report
from time to time, and the policy it answers goes into a table the
evictor reads with no lock (D284). If the plug-in dies, the node stops,
and until then the pool goes on by the last policy.

A pool reserves its frames' memory of the database's budget as it is
made (D38, D683), and again as it grows or shrinks (D2521). Its frames
are kept in a list that grows in place, a segment for each growth,
doubling, never moved while the pool lives (`disk/buffer/grown.rs`), so
a hit finds its frame by index with no lock as before. A growth reserves
its bytes first, so the budget refuses it before the setting changes,
and its frames are empty for the next pages. A shrink lowers the bound
at once and gives the bytes back. Frames past the bound are let go only
when nothing holds them, dirty ones once written back, by a claim or the
next flush. A claim that finds every frame below the bound held takes
back a frame let go rather than refuse, so a shrink never fails a
running statement. The eviction policies and the hints of where a page
is grow with the frames (`Eviction::resized`). A store's cache moves its
bound with STORAGE.CACHE_BYTES the same way (D1535). A page wanted while every frame is held is refused,
after a bounded wait for frames busy only for a moment. It cannot wait
longer, because the latch it waits for may be its own thread's (D30). An
undo waits longer, but also only for a bounded while (D19). A page is
freed only when nothing holds its frame. A latch or a pin on the frame
may be another thread's for a moment, a read whose hint has gone stale,
an eviction weighing the frame, or a read of a page the frame held
before, so a free waits either out for a bounded while (D2831).

A scan may name the pages it will want next. The read-ahead job reads
them while the scan goes on, at most a share of the frames, so one scan
never takes the pool from everyone else (D30, D55). Read-ahead is only
an optimization and never fails a read. A page it cannot read is left to
the scan.

The pool is also where a checkpoint meets the pages. At its shut each
dirty page is marked owed, and whoever reaches an owed page first hands
it to the shadowed file as it stood then (D590, 8.8). The pool's faster
paths are tuned mechanism, documented in its module.

## 9.8 Formats that last

Every file format is the same on every platform, each field little-endian
at a fixed place (D30). A header names its format's version, its hash
function and its encodings, and its digest covers the header. Every
format's version is 1 from Turborel 0.1.0, and a format grows within it
only in ways an older reader is safe with, so a database made by one
release opens with every later one (2.13). The ids of hash functions and encodings are never
reused, so a file is always checked and decoded as its writer wrote it.

Beside its version, a block file's header, a pager file's header, a
catalog image and a store's object each declare two sets of features,
those a reader must know and those it may pass over (D1640). A reader
refuses a file requiring a feature it does not know, naming the file and
the feature, and passes over an optional one. So a later release adds a
record kind, a field or a file behind a feature, and the version stays.
A file of the layout before the features, the owner and the page
versions fails its digest where this layout keeps it, and holds it where
the earlier layout keeps it, so it is refused as a file of the earlier
formats, not as damaged (D1645).
The byte layouts are in the documentation of the modules that write
them.

## 9.9 Files in a store

A database's files may be kept in a store of objects, by `StoreFileSystem`,
a file system like any other (9.2) whose store is a backup target (D166,
D1530). The layers above it do not know it from local files. A store
puts objects whole and never replaces one, and that is all the file
system rests on (D1531). So nothing is written in place. A file is a
tree of chunks the size of a backup's, each an object of its own version, and a
space's state, one per database directory, is its newest manifest
(D1532). A sync puts the chunks written and then the next manifest, the
one commit point, so a commit is durable in the store before it is
acknowledged and a database whose local disk is lost is recovered from
the store alone (D1533), unless a journal acknowledges it, as below.

A file of more leaves than its manifest holds is named through a root,
and a root names at most 1,024 leaves or nodes, a file of more having
nodes between, as many levels as it needs (D1631). A sync puts again
only the leaves it changed and the node above each, so what it puts is
bounded by the levels, never by the file's size. Each object's version
is its claim's epoch above a count, of the widths D1630 gives, and a
claim past either is refused, never wraps.

A file's lock is never held across a fetch or a put, so a writer that
copies a chunk to change it fetches the chunk with the lock let go. The
copy is held only if the chunk's bytes are still in the place it
fetched them from, as another writer and a put may move them on, and a
write grows the file's size and the count of unsynced bytes under the
same lock as it changes the chunk, so a put sees all of them or none.
A put, a cut and a removal take what they let go off that count under
the lock they let it go in, so the count is the chunks held whatever
fails after.
A writer whose chunk moved tries again holding the file's syncing turn,
which no put can then take, so it never races puts without end (D2720).

A sweep takes what no manifest names and is not held off by readers. So
a read or copy whose fetch fails looks again under the lock, and if the
chunk moved since it took the place, it fetches from the chunk's present place,
which the sweep keeps. A name the sweep took is never put again, as a
version is given once (D1630), so a fetch of it finds nothing, never
other bytes (D2721).

A store tells no opener whether another runs, so the lock of a directory
claims its space, and a claimant that finds its next manifest number
taken is fenced (D1534). A claimant that commits nothing looks at the
newest manifest on a job of its own, and finds a newer epoch there
(D3540). Once fenced either way it serves no statement, not even a read,
as its cache may hold what the newer claimant has changed since (D3541).
A bounded cache of what is read, reserved of the
budget, keeps the hot chunks (D1535), and the files never synced stay on
the local file system (D1536). Because no object is ever changed, a kept
checkpoint's manifest reads every page as that checkpoint wrote it,
which is how a copy is made (8.13) and what the sweep keeps (D1541).
The checkpoints kept but the newest, and the page versions only they
read, are the history the store holds. Which objects those are changes
only as the checkpoints kept change, so the space counts their bytes
as each sweep walks it and keeps the count, and a meter reads it with
no walk of the store (D2532). After an opening, a job walks the space
once in the background to make the first count, and a sweep's count
made meanwhile supersedes it (D2533).

A local journal may acknowledge a space's commits instead, a file log
of the core (8.1) in the directory STORAGE.JOURNAL names, locked by its
opener's process and taken over by a newer claim within it (D3592,
D3595). A sync appends the space's names, when they change, and
the file's chunks written since its last record, under the file's
syncing turn so no put moves them, and syncs the journal. A flush, on a
job of its own each period or once the journal holds a bound past the
store, takes the journal's end, settles each file changed as a sync
does but for the manifest, and puts one manifest that names the journal
and that end, which a reader must know the store's feature
`STORE_JOURNALED` to read. Records after the end are replayed by the
next claim, and those before it hold nothing the settling missed. A
claim without the journal its newest manifest names is refused before
it puts anything, so it fences no one (D3593). Only the operator gives a
journal up, by its id (D3594). A commit to the journal puts nothing, so
a holder learns a claim taken at its next flush or look, and a close
ends the journal with a manifest naming none (D3595). The periods'
defaults are derived (D3596).

A restore stages its files and renames the directory (9.2), but a store
renames nothing, so a restore into one makes the database in its space
in place (D3591). It marks the space first, and a claim of a marked
space is refused but to the file system that marked it, which the
restore works through. The mark goes once the database is recovered and
closed, and the next restore removes a space a crash left marked.

A cluster's range is restored in place in its own space (14.12). The
space keeps two more objects then, the intent `-i`, a descriptor naming
the kept checkpoint, the branch, the timeline and the compute node's
order, and `-j`, the log's records from the checkpoint to the point,
and the checkpoint is pinned at the directory's `-i` (D3752). The intent
is put last and decides the restore. A journal acknowledging the
space's commits is ended before it, as a close ends it, so no crash
leaves a space only that journal opens. Putting the space back is one
more manifest, numbered past the newest, naming the checkpoint's files
and no journal, so it is the one commit point a sync is, a crash leaves
the old manifest or the new one, and no claim replays a journal over the
checkpoint (D3755).

## See also

- Decisions D3, D19, D25, D26, D30, D31, D38, D48, D55, D56, D161, D162,
  D246, D251, D283, D284, D460, D471, D590, D683, D1122, D1136, D1139,
  D1146, D1530 to D1536, D1541, D1628, D1630, D1631, D1640 to D1642,
  D1645, D2532, D2533, D2720, D2721, D3591, D3592 to D3596, D3752,
  D3755 and D3911, and rules R-ERR-4 and R-SAFE-1, in RULES.md.
- The contracts `FileSystem`, `DiskFile`, `Encoding`, `HashFunction` and
  `Eviction`.
- The modules `src/disk`, `src/files`, `src/hash` and `src/db`.
- Databases and Settings in the Operator's Guide, for the storage
  settings and recovery as an operator sees them.
- Chapter 2 for the rules of the data file and of formats, chapter 6 for
  the engines and index methods on these layers, 8.8 and 8.10 for
  checkpoints and torn tails, 8.13 for copies, 10.1 and 10.3 for jobs
  and the memory budget.
- Stores and Copies in the Operator's Guide.

Previous, [The Log and Recovery](08-log.md). Next, [Threads, Memory and Time](10-runtime.md).
