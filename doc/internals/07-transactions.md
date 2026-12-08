# 7. Transactions and Versions

A Turborel transaction may write tables of several engines and commits
once for all of them. This chapter says who keeps what, how logical time
orders commits, when a commit is seen, how row and column tables keep
versions, what the isolation levels allow, and when old versions go.

## 7.1 Who owns what

Only an engine knows its rows and their layout, so only the engine
keeps their versions. The rest of a transaction belongs to the
coordinator in `src/txn` (D29). It gives out ids and timestamps, keeps
the tables a transaction has joined and its savepoints, takes table
locks, queues writers waiting for a row, holds the escrow of increments
and runs the commit.

Each engine declares what it does on three axes.

```text
undo          the coordinator's log of inverse changes, the engine's own,
              or none
concurrency   the coordinator's table locks, or the engine's own isolation,
              declared serializable or not
persistence   logged, forced, external or none (8.1)
```

Every transaction method of `TableStorage` has a default, correct for an
engine that declares nothing. Such an engine is locked a writer at a
time, undone by the coordinator and recovered from the log, so a plug-in
engine is serializable and recoverable with no transaction code. The
price is that its writers take its table in turn.

The row store and the column store are one code base, and both undo
their own changes, isolate their own transactions serializably and are
logged (D31, 6.5). Temporary tables use the same engine over pages of
their own and are never recovered (D49). An extension's engine over the
plug-in bridge undoes its own changes but leaves isolation to the
coordinator, so the program behind it never sees two transactions at
once (D224, 13.4). Under TRANSACTION.STRICT an engine that is not
serializable is refused, and so is a write to one that cannot undo.

Indexes stay outside the versions. Every index change goes through the
coordinator's undo log whatever the engine, and an index keeps an entry
for each run of a row's versions under one key (D443). It knows nothing
of snapshots, since a reader judges the row version its snapshot sees
(6.9, 6.10).

The split rules out a version store or lock manager every engine must
use. Isolation across engines is then only as strong as the weakest one
joined, which the strict policy guards.

## 7.2 Logical time

Time is two counters, never the wall clock (D29). Ids come from one,
each later than the last and given on its thread's stripe, and they
order nothing against timestamps (D844).
Commit timestamps come from the other, one after another with no gaps.
A commit's timestamp is the number every engine is told, so every
engine orders commits alike.

```text
taken     1 2 3 4 5 6 7 8 9
ended     1 2 3 4 5 6 . 8        stable    = 6
synced    1 2 3 4 . . . 8        durable   = 4
open snapshots   3, 4            horizon   = 3
```

Below the stable timestamp every commit has ended, and below the
durable timestamp every commit has its record synced or needed none. The
horizon is the oldest open snapshot, or the durable timestamp if none is
older. Whichever commit ends moves the watermarks past the ended run,
with no lock every transaction shares (D29, D441).

A snapshot is one read of the durable timestamp. A transaction sees what
committed at or before it, and its own changes. The watermark passes a
commit only once every earlier one has ended, so no snapshot holds part
of a commit, and none holds a commit a crash could lose. Visibility by
wall time is ruled out, so a change of the system clock changes nothing
and a replica orders commits as its primary did.

## 7.3 The commit

A transaction that wrote nothing commits at its snapshot, with no
timestamp, no check and no collection. It read one committed state, so
it is serializable there (D29, D453). One that wrote runs this sequence.

```text
apply reserved increments, check deferred constraints   (7.10)
enter the checkpoint gate
take a commit timestamp, every engine validates at it  phase 1
write the commit record with the records held           (D470)
every engine makes the changes committed               phase 2
publish staged definitions, release the timestamp
release the locks, every engine stamps its versions     (D440)
leave the gate, sync, wait for the durable timestamp
```

Both phases run in memory. A refusal in the first rolls everything
back, and a conflict is told as a serialization failure so the program
knows to run again. The second cannot fail. The decision is the commit
record and nothing else (D25). Validation refuses a conflict, and only
an engine keeping its own durability may refuse for another reason, as
it promises there that its commit will succeed. Inside the gate a checkpoint sees all of a commit or
none of it. A definition made outside a transaction appends its record
inside the gate too, and is noted in flight until its change is
published. A checkpoint waits for it, so no image passes a record its
catalog lacks (D4147). A commit whose sync fails is in doubt, never durable and
counted by no snapshot, until reopening decides it from the log (D25,
D441, 8.7). So is one whose commit record the log answers in doubt,
whose changes are undone in memory while the log decides it (D3401). A transaction dropped with no end is rolled back by the drop
(D1259).

## 7.4 The durable timestamp

A commit releases its locks before its record is synced (D441), so the
next writer of a hot row goes on at once and a row takes many commits
for each sync.

Readers and writers meet the commit at different moments. A reader's
snapshot is the durable timestamp, so it sees nothing until the commit
is durable. A writer reads the newest version and may build on a commit
not yet durable. That happens in a few places only, a READ COMMITTED
write over a newer committed version, a uniqueness or referential check
of the newest state, and a refusal a newer commit caused. Each marks the
commit it met, and no result, cursor or commit outcome goes to the
session until the durable timestamp covers the mark.

The dependent's commit record follows the one it rests on, so a crash
that loses one loses both before its client hears anything. A failed
sync halts the durable timestamp, and every waiter is told its outcome
is in doubt. A commit with LOG.COMMIT_SYNC OFF counts as durable as it
ends, as do a commit that logged nothing and a refused one (D441, 8.6). No reader or client relies on
what a crash could undo, at the cost that one failed sync dooms the
commits built on the one it lost.

## 7.5 Versions in a row table

The newest version of a row is its entry in the table's tree, keyed by
the row's stable id (D31). Older committed versions are in the undo
store, each naming the one before. A reader goes back from the newest
until it meets the version its snapshot sees.

```text
tree   row 42   made by txn 91, open            -> undo 7710
undo   7710     committed at 18                 -> undo 6032
undo   6032     committed at 9
snapshot 20 reads 18, snapshot 12 reads 9, txn 91 reads its own
```

A transaction's first change to a row appends the committed version to
the undo store and puts its own in the tree with one compare and set, so
of two writers one succeeds. The engine never waits. It refuses, and
waiting is the coordinator's (7.9).

A version names its maker by transaction id until it is stamped with its
commit timestamp. Each store keeps a status table of its writing
transactions, read with no lock (D440). A transaction claims its slot
before its first version is written, and the one store of its timestamp
there makes every version it wrote committed at once, however many rows.
Stamps are written in place after the locks go,
and until then a reader asks the status table. A writer replacing an
unstamped version stamps the copy it moves to the undo store, so only a
newest version is ever unstamped. A rollback forgets its slot and puts
back what it replaced, and what it appended stays until every
transaction then open in the table has ended, since one may have read it.

The undo store is itself a `Log` (D31). In a database kept in a
directory it is segment files never synced, in a database kept in
memory it is memory, and
for a temporary table it is that table's pages. A version's place is
pinned while a reader may need it, and the log is cut before the oldest
pin, so whole segments go. Batches written stay in memory within a share
of the budget (D746). A crash loses the store and nothing with it, since
no snapshot outlives a crash and recovery undoes from the main log.
Each opening begins a new life of the store, whose positions start over,
so a version the files kept names a place of a store that is gone. The
life begins past the highest commit timestamp a version in the files may
carry, which each image names, and a walk back ends at a version stamped
before it (D1546, D1607). A following database's readers take ids of its
own, so the life is set by timestamps and never by its ids.
Large objects are not versioned. Each is immutable, belongs to the
version naming it, and goes when that version is collected (D79).

Keeping the newest version in place serves the common case. A current
read reads one entry, and indexes point by a row id that never changes,
so a new version touches an index only when a key changes (D443). An
append-only heap, whose every version needs index entries of its own, is
ruled out. A reader of an old snapshot pays, walking the undo store.

## 7.6 Versions in a column table

A column table is a row table whose committed rows are frozen into
immutable groups of compressed columns, its tree serving as the delta
(D31, 6.5). Every write goes to the tree and makes versions as in a row
table, through the same code for validation, collection and levels.

A group holds no version of any row. The maintenance thread freezes a
row only once its newest version is stamped committed at or before the
horizon, so every snapshot sees it, and a group is then one version all
readers share, read with no check per row. Tree entries of frozen rows
are taken out only once no reader holds a directory from before the
group, and only if each is still the version frozen.

A change to a frozen row moves the frozen value to the undo store
as a committed version and puts the new one in the tree. A deletion
stays in the tree until a rewrite folds in the entries every snapshot
sees and drops the rows deleted.

```text
group 3   rows 4096..8191, seen by every snapshot
tree      row 4100  updated by txn 97, open -> undo (4100 as frozen)
          row 4200  deleted, committed at 31
snapshot 30 sees both as frozen, snapshot 32 sees 4200 gone
```

A load straight into groups is the case where a group is not yet seen by
all (D533). Its group carries one stamp for all its rows, its
transaction while open, then its commit timestamp, then none once every
snapshot sees it, resolved through the same status table as a tree
version. A rollback takes the group out of the directory, and a key in a
load still open is pending to others' uniqueness checks (D1236).

Versioned column chunks and delete vectors per snapshot are ruled out.
A scan reads groups as plain columns with the tree merged in front. The
cost is that a change to a frozen row copies its value into the undo
store, and deletions wait in the tree for a rewrite.

## 7.7 Isolation levels

A transaction reads in one of three ways (D29).

```text
SERIALIZABLE       one snapshot, every read checked at commit
REPEATABLE READ    one snapshot, reads not checked
READ COMMITTED     a snapshot as each statement begins, reads not checked
READ UNCOMMITTED   read as READ COMMITTED
```

A statement takes a new snapshot only while its session has no cursor
open, and keeps the one it has while that is still the durable
timestamp, which a new one would be (D3711). Engines are told how a
transaction reads, and one that ignores it reads as SERIALIZABLE, as a
table under the coordinator's locks does, those being held to the end.
Constraint checks and referential actions are serializable at every
level. TRANSACTION.ISOLATION gives the level of a transaction that names
none, and set to SERIALIZABLE it gives what the standard asks for.

No level reads anything uncommitted, and at none does one statement
lose an update. With one snapshot a write over a row committed after it
is refused, and the first writer wins. At READ COMMITTED, with
LOCKS.WAIT ON, a searched UPDATE, DELETE or MERGE meeting a row changed
by a transaction it cannot see waits for that transaction, then reads the committed version, checks
its condition of it, and writes it or leaves the row (D29, D454). A
positioned write or a referential action is refused instead. READ
COMMITTED does allow a value read by one statement and written by a
later one to overwrite a commit between them, and the levels below
SERIALIZABLE allow write skew. The full matrix is a test,
`test/integration/isolation_anomalies.rs`, over a log whose slow syncs keep commits from being
durable long after their locks go. Histories of many sessions at each
level are checked too, for every phenomenon the level excludes (D1886,
D1889). Every worker of a parallel plan reads the statement's snapshot
(D296).

## 7.8 Serializable by certification

Readers take no locks at any level. SERIALIZABLE is kept by a check at
commit in each table (D29). A transaction committing at timestamp c is
refused if it read what a transaction validated between its snapshot and
c wrote, or wrote what a transaction validated after c read from a
snapshot before c. Either way one missed the other.

Reads by id match by id. A read by condition, through a filtered scan or
an index, is matched against the images of each row the other changed,
before and after, so a row that would have entered its result is caught,
and phantoms are refused. A scan with no condition reads the whole
table. A read carries the columns it consumed, and a write conflicts only
if the columns it changed meet them (D448), following Atul Adya, "Weak
Consistency, A Generalized Theory and Optimistic Implementations for
Distributed Transactions" (PhD thesis, MIT, 1999). A row the reader wrote
itself is no read of another's change, since it held that row from its
write to its commit (D455). Past a bound a transaction's reads count as
the whole table (D38).

Since a dependency between two concurrent SERIALIZABLE transactions
refuses one of them, those that commit are serializable in timestamp
order. One that only reads sees a prefix of that order, so it needs no
check and keeps no record of its reads. The check walks only commits
after the validator's snapshot, so a long reader holding the horizon
back does not slow it (D448). Read, range and predicate locks are ruled
out, and readers never block writers. The cost is refusal at commit
rather than a wait, including some schedules a finer check would let
through.

## 7.9 Locks and waits

The coordinator's table locks are held to the end (D28). On a table
under the coordinator a reader takes one shared and a writer exclusive,
strict two-phase locking. On a table whose engine isolates itself a
reader takes none and a writer takes one shared, only to keep a change
of definition out, in stripes so writers of a hot table never meet on
one list (D442).

There is no lock table for rows. A writer the engine refused learns who
wrote the row without reading an older version (D747), takes a ticket on
that transaction's own end and sleeps. When the writer ends its waiters
go one at a time in ticket order, and one whose write succeeds takes the
line behind it to its own end unwoken (D442, D743). A row waited for is
claimed for the first waiter, so a newcomer slips ahead of the line at
most once (D456, D851). If the writer rolled back the waiter goes on. If
it committed, a transaction of one snapshot is refused and one at READ
COMMITTED writes the committed version. Latches inside an engine's tree
are never held across a transaction (9.7).

Every wait, for a table, a row or an escrowed row, is an edge in one
graph of who waits for whom. A wait that would close a cycle is refused
at once and only the statement is undone (D28), and so is a wait for a
holder running a call on the same thread, as a plug-in calling back.
LOCKS.TIMEOUT_MS bounds a wait, a cancel ends it (D44), and LOCKS.WAIT
says whether a statement waits at all. Waiting in the
coordinator keeps engines free of waits and lets one graph see every
wait. A lock manager inside an engine, whose waits the graph cannot see,
is ruled out.

## 7.10 Escrow

A searched UPDATE that adds to a counter would hold its row to the end
of its transaction, and every other transaction adding to it would wait.
Under escrow it holds nothing (D452). Each increment is reserved and
applied as the transaction commits. The method is Patrick O'Neil's,
"The Escrow Transactional Method" (ACM Transactions on Database Systems,
1986).

It applies only where no one could see a sum before it is applied, so
D452 lists its conditions, under TRANSACTION.ESCROW. The transaction is
at READ COMMITTED and waits for locks. Every SET item adds to or
subtracts from an exact numeric column, which the condition does not
read, a value that reads no row or table. The table's engine controls
its own concurrency, not the coordinator's locks, and no trigger, constraint, index, key or other dependent of the table
or column could observe the sum early.

Reservations are kept on the coordinator's object for the table, not in
the engine. One is taken only while the value plus every positive
reservation, and plus every negative one, stays within the type, so the
commit's sum cannot overflow, and an increment that might is written as
an ordinary update and raises at its own statement. A reservation guards
its column and those its condition read, and a write changing them or
deleting the row waits for the reserver through the same row waits and
graph. A transaction reads its own sums, applied before it reads them.

At commit, before the timestamp and the deferred constraints, each row's
reservations are applied as one ordinary write over its newest version.
The log holds an ordinary update and recovery replays it as one. Escrow
needs no record kind and no engine support, and no reader sees an
unapplied sum. The narrow conditions are the price.

## 7.11 Savepoints and failed statements

A failed statement is undone and the transaction goes on, and a
statement within a routine's body, a triggered action or an atomic
compound statement can be undone alone. A savepoint is the same mark
held across statements (D88). A mark notes where the undo entries after
it begin, takes a savepoint of each engine that undoes its own changes,
and notes the log place of its first change. Going back applies the
entries, returns each engine to its savepoint and logs the changes since
as undone, with the record a failed statement writes. So a savepoint has
no record or undo entry of its own, and recovery and replicas skip what
it canceled. A transaction with branches on other ranges tells each
branch its savepoints before it next sends the branch work, and going
back undoes on each branch what it did since (D3775, 14.14). Staged definitions are canceled too (D33, D88).

An undo that fails damages its table rather than leave a state no
transaction made (D19). The table refuses statements, and no checkpoint
runs, until it is repaired or recovered from the log. The memory budget
never refuses an undo (D38).

A database held by its replica, or one that stopped taking changes,
refuses a change as its statement begins, before any lock is taken or
row written. So nothing is undone, and no replay meets a version of a
transaction that cannot commit (D2940).

## 7.12 Old versions and the horizon

What a commit supersedes is filed as garbage as it commits. Once the
commit is at or before the horizon no snapshot can read those versions,
and collection frees their large values, gives their rows back so index
entries go, and releases their places in the undo store. That is the
one rule, and no version a snapshot could read is removed (D29).

When collection runs is tuned apart from it. A table is collected a
batch of commits at a time, mostly by the maintenance job, by a commit
only when a batch is long overdue, by a served session after its reply,
and wholly by a checkpoint or a close (D445, D450, D451, D920, D925). A
transaction that wrote nothing collects nothing (D453), and one
collection of a table runs at a time. Each of these moves when, never
what. Pruning versions as writers pass them is ruled out, as it would
put that work on a writer's path before its reply (D450).

A long reader holds the horizon back, and the undo store grows behind
it, on disk in a database kept in a directory (D31). A locator keeps
its snapshot until its transaction ends (D79), and an index build holds
its table's collection back.

A transaction may also begin at a snapshot another member gave, to read
a part of that member's query (D1505). It counts its snapshot open, then
begins only if no horizon the clock has given is past it, since a
collection using such a horizon may have freed what it would read. The clock notes
each horizon it gives, so the check takes no lock a writer waits on.

## 7.13 Branches prepared

A transaction over the ranges of a spanning database has a branch on
each range it touches, and each branch is a transaction of that range's
database (D3776). A branch prepares before its transaction is decided.
Every engine it joined validates it as one committing after every other,
since its own commit timestamp is not known yet, and its records and a
prepare record are synced. Its session gives it up, and the database
keeps it by its name with its locks and versions. Until it ends, each
validation that read what it writes or wrote what it read is refused,
either way, so nothing it depends on can change before its decision, and
its validation at its commit timestamp only moves it to its place. A
branch that gave up its reads at prepare could meet a branch on another
range that wrote them, a write skew no serial order gives. A branch that
changed definitions keeps them staged while it waits and publishes them
with its commit (D3780), and changes no rows, as one kept again after a
crash would make its rows before its definitions are published.

A branch told to commit takes its commit timestamp then, as any commit
does, and its commit record names its transaction's global timestamp
(D3777). It first waits for each branch beside it prepared at a hybrid
time below that timestamp that is undecided, or decided earlier in the
global order and not yet committed. A branch preparing later reads a
time past every global timestamp committed on its range. So a snapshot
sees the transactions over ranges committed on a range as a run of their
global order, never one without another before it. The wait is for
decisions and for commits ahead in that order, which wait for no lock.
The anchor's branch, whose commit is the decision, waits for an
undecided branch only if its own transaction is the older, and for none
under NOWAIT, and else its transaction rolls back
(`txn/branches/ahead.rs`, D4297). So no two decisions wait for each
other.

The branch on the transaction's anchor range is the coordinator's own.
It prepares last, naming the other ranges, and commits first, and its
commit record is the decision (D3777). The database keeps the decision
until every other branch is known to have learned it
(`txn/branches/decided.rs`). A branch whose link is lost after it
prepared asks the anchor, which answers from the decision kept, not yet
decided while the transaction is committing there, and else rolled
back, as it commits nothing it keeps no record of. A branch kept
prepared whose link is lost before its PREPARED reaches the coordinator,
or before a failed decision is told back, asks the anchor too
(`db/rollback/branch/served.rs`, D4298). The anchor in turn asks
LEARNED? of each range a kept decision still awaits, round after round,
so a DONE lost as it is sent does not keep the decision for good
(`db/rollback/branch/outcome.rs`, D4299). A range answers of its
branches and decisions only while it stands open, as one opened again
has yet to keep them again, and else says not yet decided (D4300). A
branch its log read left open counts as prepared from then until it is
held again, so no answer reads it as ended while it is kept again
(D4301). The job waits for no branch before the one it commits, as it
may be what would end that one. It asks the earliest prepared first and
commits those it is told committed in the global order (D4303). A branch
prepared lets its locks go only once its end is durable, its abort
record synced as its commit record is, and stays prepared with them if
its end cannot be written. An anchor whose commit is refused holds its
branch so too, and opened again with no commit record in its log it
answers rolled back, asking no range. Asked PREPARED? by a fellow, an
anchor's branch still held answers not yet decided. A standby being
promoted serves no statement until its branches hold their locks again,
and ends an anchor's prepare it replayed with no end (D4304). A branch
none of whose records was ever appended has nothing of it in the log,
so its rollback ends it at once with no abort record, even on a
database that takes no change.

A prepare whose record's sync failed keeps its branch all the same, as
the record may stand in the log (D4232). A branch kept so waits for its
decision as any prepared one does, and the coordinator, told it failed,
decides a rollback. A coordinator whose own prepare failed so tells the
others to roll back, since no commit record follows. The failed range
takes no more changes, so its branch, whose abort record cannot be made
durable, stays held in doubt until the range is opened again. There a
participant's branch asks its anchor and rolls back, and an anchor's
prepare record with no commit record keeps no branch and answers rolled
back. No branch is then left holding its locks with no one to decide
it. An anchor whose commit record cannot be written rolls back and
keeps no decision, and its coordinator tells each branch to roll back
(D4235). The commit says whether the log took its record. One the log
took but whose sync failed may stand or not, so the anchor answers
undecided until its database is opened again and recovery reads the
log. A prepared branch whose own commit record the log refuses
never rolls back alone. It keeps its changes and locks, its database takes no
change until it is opened again, and recovery keeps the branch to ask
the anchor (D4236). It stays held in doubt meanwhile, shown committing,
never rolled back (D4310). A branch that asks its anchor learns the decision only once it
says it committed, so one whose commit fails asks again and is answered
as before (D4237). An anchor's branch that wrote no row of its own range still
commits with a commit record, as it logs its prepare record, so its
decision outlasts a crash (D4238). Any other branch that logged its
prepare record does the same though it only read, so a range promoted
from its log finds its end there (D4302).

A branch kept again after a crash or a promotion is a new transaction
standing for the old (D3776). It holds again the tables and views the
branch's definitions make, alter or drop, so no other transaction
changes them while it waits (D4233). The old transaction ends only once
the new one's prepare record is written and synced, so a failure leaves
the branch prepared in the log, and a branch prepared twice so is kept
once, from its later prepare record (D4239).

Every other branch is told its fellow ranges as it prepares, and its
prepare record names them (D4250). While the anchor cannot be reached it
asks them instead (`txn/branches/fellows.rs`, D4251). A fellow prepared
answers with its prepare time, one that learned the decision tells it,
and one served and not yet preparing is marked refused, so its own
prepare fails and the anchor never commits. A range remembers the last
transactions whose part on it ended, in memory alone, to answer so and
to show them (`txn/branches/shown.rs`, D4252).

## See also

- Decisions D19, D25, D28, D29, D31, D33, D38, D44, D49, D79, D88,
  D224, D296, D440, D441, D442, D443, D445, D448, D450, D451,
  D452, D453, D454, D455, D456, D470, D533, D743, D746, D747, D844,
  D851, D920, D925, D1236, D1259, D1886, D1889, D3775, D3776, D3777,
  D3780, D4147, D4232, D4233, D4235, D4236, D4237, D4238, D4239, D4250, D4251,
  D4252, D4297, D4298, D4299, D4300, D4301, D4302, D4303, D4304 and D4310 in RULES.md.
- The contracts `TableStorage`, `StorageEngine`, `Index` and `Log`.
- The modules `src/txn`, `src/storage`, `src/engine/rows`,
  `src/engine/columns`, `src/db` and `test/integration`.
- Transactions in the User's Guide for the statements and levels as
  users write them, and Settings in the Operator's Guide for the
  settings named here.
- Chapter 2 for the rules of one commit point and logical time, 6.9 to
  6.12 for indexes and index-only reads, 8.4 to 8.9 for the commit
  record and recovery, 9.7 for latches and the buffer pool.

Previous, [Tables and Indexes](06-tables.md). Next, [The Log and Recovery](08-log.md).
