# 2. What the Design Keeps

Some rules belong to no one module. Every part of Turborel keeps them,
and a change that breaks one breaks the design, whatever it saves. This
chapter states each rule, gives its reason, and names the chapters and
decisions that keep it. These are the rules a reviewer checks first.

## 2.1 One commit point

A transaction commits when its commit record is durable in the one log,
and nothing else decides it (D25). Engines validate and then apply their
changes, but the decision is that record. The order of commit records is
the order of commits.

The reason is atomicity across engines. A transaction may write a row
table, a column table and a plug-in's table, and one record ends all of
it, with no protocol between engines to agree on. A second commit point,
a log of the column store's own or an engine that commits by itself,
would need such a protocol. So under the strict policy a transaction
that writes a table of an engine whose durability is its own, outside
the log, writes no other table. It is kept by 7.3, 8.1, 8.5 and 13.4, and by D470.

## 2.2 No plan changes the rows, nor the errors of the rows given

A conjunct of WHERE, HAVING or ON that can raise an error is evaluated
on every row or group the statement returns or changes, whatever the
access path, the rewrite or the number of threads (D15). On a row an
index, a pruned partition or a skipped block never reads, or that
another conjunct is false of, it is inessential, and ISO/IEC 9075:1992
§3.3.4.4 leaves it implementation-dependent whether its error is raised.
So a statement none of whose rows raise gives the same rows under every
plan, and only whether an error of a row left out is raised depends on
the plan. Where several rows would raise, any one may come first.

The standard defines results, not plans, so any plan with the same rows
is the optimizer's to choose. The rule is kept by the rewrite rules
(3.4), the batch path's fall back to rows (4.2), morsels that report the
first error in row order (D296, 4.5), filters that still judge every row
a scan or an index gives (6.7, 6.10), and the optimizer rules of plug-ins
(13.5).

## 2.3 Every index answer is rechecked

Every row an index gives is fetched as the reader's transaction sees it
and judged by the whole condition again, and only TRUE keeps it (D34).
An approximate index may miss rows, never return a wrong one (D94). A
plug-in's index is a list of candidates, never the truth (D226).

This is what lets an index keep no versions, hold stale entries and come
from another party. A method can make a query slower, or, if approximate
and asked to be, return fewer rows. It cannot make a query return a row
its condition rejects. It is kept by 6.9, 6.10, 6.11 and 13.4.

## 2.4 No call inside a comparison, a page read or a commit

A call to a plug-in in another process crosses a pipe. The database asks
such a plug-in a batch at a time, and never inside a comparison, a page
read or a commit's critical section (D220). What must be answered there
the database answers itself, from what an earlier call gave it.

A comparison made by a round trip would cost a sort a call per pair, and
a commit that waited on a process would stall every commit behind it. So
a collation answers sort keys, a type answers byte forms, a host clock's
time is pushed into a value commits read, and a host eviction policy
programs the pool's own evictor (D229, D283). It is kept by 13.2, 13.5,
9.7 and 10.5.

## 2.5 No lock is held across a call into a plug-in

No lock guard or borrow is held across a call into a plug-in, or into
anything that may take it again (R-ERR-4). A lock poisoned by a panic is
an SQL error, never unwrapped. Two exceptions are named there. The
replication driver calls a replication or archive host plug-in under
its core lock, as it calls its built-in parts, since the call makes no
SQL and its timeout bounds the hold (D270). A built-in lock no plug-in
code runs under uses its data even if poisoned, for the methods that
cannot report an error.

A plug-in may call back into the database, and a lock its own thread
holds would hang it. So work that must not run twice takes a turn that
refuses its own thread, a sink is called with no lock held, and the
buffer pool calls its eviction policy unlocked. It is kept by 5.3, 10.1,
10.6, 10.8 and 12.2.

## 2.6 The data file changes only at a checkpoint

The data file is shadowed. Every write to it goes to a side file, and
the data file takes a batch of writes only when a checkpoint commits it
(D30). After a crash it is exactly as the last checkpoint left it.

That is how the log reaches the disk before the data it explains with no
log position on any page. The checkpoint syncs its record before it
commits its batch, and an evicted page reaches only a side file. Files
are never mapped into memory, because the operating system would then
choose when pages are written (D30). Recovery never repairs a torn page,
because the data file never holds one. It is kept by 8.8, 9.2 and 9.5,
and by D590.

## 2.7 One replay

Only one piece of code applies log records (D57). Crash recovery runs it,
a replica runs it as records arrive, and a restore runs it over a log
seeded from a backup and the archive. It matches on the record's kind
with no catch-all arm, so a new kind does not compile until replay
handles it.

A second path that applied records would drift from the first, and a
replica would then hold something recovery would not. With one replay, a
kind of record recovery handles needs nothing more anywhere else, and
replication never decodes a record. It is kept by 8.9, 8.11, 12.1 and
12.4.

## 2.8 Time is logical

Transaction ids and commit timestamps come from counters, never the wall
clock (D29). The wall clock comes from the `Clock` contract and gives
datetimes and a commit's wall time only (D54). Timeouts use the process's
steady clock.

A clock can be set back, and an order of commits must never follow it.
With logical time a change of the system clock changes nothing, and a
replica orders commits as its primary did. It is kept by 7.2, 10.5 and
12.6.

## 2.9 Definitions are immutable snapshots

A statement reads the definitions from a snapshot it takes as it begins,
and a snapshot is never changed once published (D27). A schema change
copies the current snapshot, edits the copy and publishes it.

So binding and planning hold no lock on the catalog, schema changes and
queries never wait for each other, and nothing a statement reads changes
under it. A schema change still joins its transaction, staged until
commit (D33). It is kept by 3.1, 5.2, 5.3 and 5.4.

## 2.10 Memory is bounded

Each database has one memory budget, and a reservation past it is
refused (D38). Caches, operators, spill areas and plug-ins' caches all
reserve of it. A server bounds each connection's memory whatever its
client sends (D233).

A server must not grow without limit, and one budget bounds it without
tying every cache to one page cache. An operator past its grant spills,
and a grant changes speed, never results. The one exception is undo. The
budget never refuses an undo, because a refused undo would leave a table
half undone. A buffer pool whose every frame is held lets an undo wait a
bounded while before it refuses it, and a failed undo damages its table
rather than leave a state no transaction made (D19). It is kept by 4.6, 7.11, 10.3 and 11.5.

## 2.11 Threads start through the thread manager

Every thread of the database starts through its thread manager, named,
and shown to operators (D55, R-SAFE-5). Background work is a job the
manager runs, never a thread started ad hoc.

Threads started ad hoc outlive their purpose, swallow errors and make
tests depend on timing. Under a manual job policy a test runs every due
job itself, and closing a database joins its jobs' threads before its
files and lock are released. It is kept by 4.5, 10.1 and 10.2.

## 2.12 Nothing panics

Production code does not panic (R-ERR-1). Every failure is an SQL error
with a SQLCODE and a plain message, which names the rule it breaks where
a standard governs (R-ERR-2).

A database serves many sessions in one process, and a panic in one would
end them all. A failure that is an error can be undone, reported and
looked up. Recursion is bounded by named depths for the same reason
(R-CF-6). It is kept by 4.1, 9.2 and 10.8.

## 2.13 Formats and protocols stay at version 1

Every file format, the native protocol and the plug-in protocol are
version 1 from Turborel 0.1.0 (D30, D45, D185, D220, D3400). A format's
version is its own, not the release's, and stays 1 for as long as no
change needs another. A format grows within it only in ways an older
reader is safe with, by feature sets (D1640), image sections an older
image ends before and flag bits an older record leaves clear. A protocol
grows by capabilities a peer asks for and new kinds a program that
serves none never receives. Every format is the same on every platform
(D30).

So a database made by one release opens with every later one, and a
client and a server of any two releases work together, with no
migration. A second version would be a path every later release keeps,
so one is raised only when a reader of the version before cannot read a
change, and only in a major release. Capabilities keep old and new peers
agreeing on what both know. It is kept by 9.8, 11.7 and 13.3.

## 2.14 A core of the standard library alone

The core depends on nothing beyond the standard library (D3), holds no
unsafe code (R-SAFE-1) and makes no cryptography of its own (D26).

Every line the core runs can be reviewed, and no supply chain needs
qualifying. Encodings, cryptography, vector instructions and the
allocator come from crates outside the core, through its contracts. It
is kept by 1.1, 4.4, 9.6 and 10.4.

## See also

- Decisions D3, D15, D19, D25, D26, D27, D29, D30, D33, D34, D38, D45,
  D54, D55, D57, D94, D185, D220, D226, D229, D233, D283, D296, D470 and
  D590, and rules R-CF-6, R-ERR-1, R-ERR-2, R-ERR-4, R-SAFE-1 and
  R-SAFE-5, in RULES.md.
- The contracts `Log`, `Index`, `IndexMethod` and `Clock`.
- Chapter 1 for where each part sits, and the chapters each section
  names for how it keeps the rule.

Previous, [The System as a Whole](01-system.md). Next, [From Text to Plan](03-statements.md).
