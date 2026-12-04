# 13. Plug-ins

Most parts of Turborel sit behind a contract that another implementation
can fill. This chapter says how those implementations reach the
database, in three tiers, and the one rule that decides which tier a
point belongs to. It says how a plug-in is run as a process, how its
storage engines, indexes and types take part in the row and column
design, what the database trusts and what it checks, and how packages
are installed. Writing a plug-in is the Client Reference's subject. This
chapter is the model behind it.

## 13.1 Three tiers over one set of contracts

The core fixes the contracts between its components, and the
implementations are replaceable (D39). The contracts are listed at the
top of the database's module, and R-SAFE-3 keeps the core's trait
objects to those points and the few others it names. A storage engine is
a `StorageEngine`, an index method an `IndexMethod`, a type an
`SqlType`, a log a `Log`, and so on through the list. The list grows,
and the module is its record.

An implementation reaches those contracts in one of three ways.

```text
                SQL, planner, executor, storage
                          |  the same contracts
       +------------------+------------------+
  in process          extension             host plug-in
  a Rust object       a process, pipes      a process, pipes
  set by the program  CREATE EXTENSION      named by the node
  any contract        the kinds above       the kinds beneath,
                      the storage floor     started before open
```

In process, a program that embeds Turborel hands the database an
object through the setter its contract has. Nothing crosses a process,
and any contract may be filled so.

An extension is a program of another party, run as processes of its own
and spoken to over its pipes (D167). It is made by CREATE EXTENSION, and
it is a database object like a table (D168).

A host plug-in is the same kind of program, but it serves the points
beneath the database, such as the log's storage, the file system, the
clock or the encodings of pages. The node names it in a setting SQL may
not set, and it is started before the database opens (D229). Nothing of
the catalog is needed to load it.

Both kinds of program are bridged onto the contracts the in-process
tier fills. An extension's object implements the trait its kind already
has, and a host plug-in's object is registered as the program would
register its own, through the same setter (D169, D229). So the planner,
the executor and storage never know whether an object is built in, in
process, or in another process. This rules out paths of their own for
plug-ins inside the engine, and it means a new kind of plug-in is a new
bridge, not a change to the parts that use it.

## 13.2 The rule that decides the tier

A call to another process crosses a pipe and costs a round trip. So the
database asks a batch at a time, and it never asks inside a comparison,
a page read or a commit's critical section (D220). What must be answered
there the database answers itself, from what an earlier call gave it.

That rule shapes every kind. A collation is asked for the sort keys of a
batch of strings, and the database compares the keys as bytes, so no
comparison is a call. A quantizer is asked once to train, and answers a
codebook the database encodes and searches with alone. A type is asked
once per value for its byte forms, and nothing after is a call (13.5).

A point whose every use is in such a place, or which the database needs
before any extension can exist, is a host plug-in's kind instead (D229).
Even there the call is kept off the critical path. A host clock's time
is pushed by a job into a value the database reads, so a commit reads
its own copy (D247). A host eviction policy programs the buffer pool's own
evictor through a table the pool reads with no lock, so a miss never
calls a process (D283). A host log takes every record a group of
commits waits on in one call, so the commits that wait together are made
durable together (D248). A host encoding is called for each page, but
only as the pool writes or reads with no lock held (D246). The cost of
crossing a process for such a point is the operator's choice, and no
point is refused for it (D229).

A few points are no kind at all, each for its reason (D255). The catalog
is descriptors in memory, whose keeping is the catalog storage's kind.
Policies and the cost model are values, which settings give. The rest
are internals nothing outside supplies.

## 13.3 A plug-in is a process

A plug-in is never loaded into the database's address space (D167). A
crash, a hang or a fault of memory in it fails its call and nothing
else, and it may be written in any language. The database writes frames
of plug-in protocol 1 to its standard input and reads them from its
standard output. A frame is a length, a type and a body. The messages
greet, call, answer, fail, cancel and shut down, and let a call run SQL,
ask for statistics, and learn the settings it runs with (D167, D279,
D282). Values cross by tags of their own, and a value of a type without
one crosses in its text form.

The protocol stays at version 1, and so does every format of it, for as
long as no change needs another (2.13). A new
kind is a new code with payloads of its own, which a program that serves
none of them never receives (D220). This is the native protocol's rule
of growth applied to plug-ins (11.7).

Each extension has a pool of processes, started as calls need them under
a bound, each greeted before its first call (D170). A process that ends,
breaks the protocol, runs past its time or sends more than its bounds is
stopped, its call fails, and the next call starts a fresh one. The call
that failed is not tried again, as its input may be what failed. A
statement canceled sends a cancel and gives the program a grace before
its process is stopped (D170, D44).

Each frame read is reserved from the memory budget while it is held
(D38). The program is told how much memory it may use, but nothing caps
it, because capping a process needs calls of the operating system the
project does not make (D170). The pipes are read by threads the thread
manager starts, as every thread of the database is (D55).

An extension's objects live in the state of the definitions that holds
the extension. A transaction that creates one and rolls back leaves no
trace, and the last state to drop the extension stops its processes
(D168, D169, D27). Rankings, metrics, quantizers, models and languages
are found by name in registries the states share, which hold them
weakly. A session keeps its last state until its next statement, so a
dropped extension's objects there are retired as the drop is published,
not when the last older state goes.

A program's error keeps its SQLSTATE if it is of a class a routine may
raise, and is a generic external routine exception otherwise. The
database's own conditions of a plug-in have a subclass of their own
(D172). What a plug-in does is shown in the Information Schema, and
EXPLAIN ends with the calls a plan makes (D172).

## 13.4 Storage engines and indexes from outside

A plug-in storage engine is a third storage model beside the row store
and the column store. The two built-in engines own their concurrency with
row versions at logical timestamps (D29, D31). A plug-in engine leaves
concurrency to the transaction coordinator's table locks, a writer
holding its table to the end of its transaction, so the program never
sees two transactions at once (D224). A transaction's writes stay in the
database, in an overlay of the rows it wrote, which its savepoints
return to. The program sees nothing until commit. Then the database
reads the rows to change and applies the overlay in batches, each batch
all or nothing, and a refusal puts every row back and fails the commit.
Reads merge the program's rows with the reader's own overlay.

Its durability is the one log's. Its changes are logged as any table's,
and one commit record ends a transaction that wrote a row table, a
column table and a plug-in's table together (8.1). At a checkpoint
the program is told how far it is durable, it keeps that position with
its rows, and recovery replays the log from there, each change applied
so that applying it twice is applying it once (D225). A process that
stopped while a transaction wrote its table fails that transaction as a
serialization failure, to be run again, so a restarted program never
commits half of one. Its rows stay in the program's care, outside the
database's directory, so a database a group keeps makes no table of it
(D225, 12.1).

```text
writes   -> overlay, kept by the database
commit   -> read rows to change, apply the overlay in batches
         -> the commit record in the one log
later    -> checkpoint tells the program how far it is durable
```

The design rules out a plug-in engine with versions of its own that the
coordinator cannot see, and it rules out a second commit point. Its cost
is a writer that holds the whole table.

A plug-in index method declares which searches it answers, by equality,
by range and order, or nearest by a metric (D226). Its writes are kept
in order and given to the program a batch at a time, before any read and
at a checkpoint. Every entry it gives is checked against the probe, and
every row is read again as the reader's transaction sees it and kept
only if it still has the key. The index is a list of candidates, never
the truth, so a wrong entry may cost a read but never a wrong row (D226,
D34, 6.10). The log holds no index entries (8.2), so an index the program
cannot say is clean when the database opens is rebuilt from its table
(D227). One reopened clean is mended for the rows recovery touched. A
method that SUPPORTS HOLDS is asked whether a row has an entry under a
key, and any other is asked a key's rows once for each batch (D2754).

## 13.5 Types, collations and kinds that must not be called per row

A plug-in type is asked once for each value made from text or from
binary, and answers three byte forms. These are a key the database orders
and groups by as unsigned bytes, a binary form and a canonical text
(D223). Comparing, hashing, keying, storing, showing and logging a value
read those bytes. So the built-in indexes, sorts and joins handle the
type with no call, and a value outlives its program. A stored value is
read and shown with the extension's processes stopped. What a plug-in
type gives up is parameters, casts to anything but strings, and any
order but its key's.

A plug-in collation answers sort keys a batch at a time (D221). Its keys
are calls that may fail and are never made under a lock, so no index
keys by it, and operators that compare a character at a time refuse it.
That is the rule of 13.2 deciding what a kind may do.

A ranking and a language of full-text search are deterministic by their
contracts, so their answers are kept and a repeated question makes no
call (D221, D328). A vector metric gives many distances from one query
in one call, so an index's expansion of a node is one round trip (D169).

An optimizer rule is given the whole plan in a plan form of its own,
apart from the planner's types, so a program built against one release
rewrites another's plans (D275). Nodes the form cannot express are kept
whole, to be moved but not opened. The plan given back is checked whole
for its columns, types and tables, and a plan that fails the check skips
the rule for that statement with a warning (D277). The rule's own promise
is that the plan returns the same rows, which is the optimizer's
freedom of D15 extended to a plug-in. An engine's or an index's
statistics are asked once, kept, and asked again only when stale (D278).

## 13.6 Host plug-ins

The host kinds cover the floor of the database. They include encodings
and checksums of pages, the clock, the log's storage, the catalog's
storage, spill, the file system, keys, the cryptography of packages,
background jobs, listeners and served connections, the buffer pool's
eviction, and every part of replication (D229, D270). Each is argued in
its own decision.

A host plug-in fails differently from an extension (D249). An
extension's failure fails a call, and the next call gets a fresh
process. A host plug-in's failure stops the node. Every later statement
fails, none writes a page or a record, the server exits with the reason,
and the next start recovers from the log as after a crash. Going on
would let a statement see a page the program half wrote, or commit past
a log that lost a record. A kind that takes an error as an answer, such
as a page that does not decode or a file that is not there, does not
stop the node, and an archive's error fails only its call (D274).

## 13.7 What the database trusts, and what it checks

Only the operator chooses what runs (D173). A program runs with the
server's rights. So only the database's owner, or anyone while a
database has no owner, creates, updates or drops an extension, its
directory must be one the node's settings allow, and the keys trusted to
sign packages are the node's settings too. SQL may set none of them.

The database checks what it can. It checks every file of a package
against its digest when the package is installed and each time a process
of it starts, so a file changed afterwards stops it from running
(D173). It rechecks every index entry (13.4). It checks a rule's plan
whole (13.5). It stores every value a program returns in the type the
manifest declares, as a routine's result is assigned. It bounds every
frame and every call in bytes and time (D170).

It trusts the rest. A function computes what it says, a type's key
orders as the type means, a rule keeps the rows the same, an engine's
changes can be applied twice, and a host log keeps what it says it
keeps.

The core makes no cryptography of its own (D26, D3). The node gives it
the digests and signatures that check packages, and a package is refused
without them (D173). A host plug-in that brings that cryptography cannot
be checked by itself, so the node pins its program's digest, which the
node's own cryptography checks before each process of it starts (D252).

## 13.8 Packages are files

Turborel has no registry (D260). A package is one file, which its author
hands to operators by whatever means they share files. Neither the
server nor the command-line client fetches anything, so no setting names
a registry and no cache of fetched packages is kept. What a registry
would vouch for is kept in the file itself. Each entry carries its
digest, and an optional signature covers the manifest and every entry's
path and digest, so it covers every file (D173).

Installing unpacks a package into the first plug-in directory, under its
name and version, with its digests and signature beside it (D173).
Versions are semantic, and requirements are ranges. Resolution chooses
the newest versions that meet every range among the files given and the
packages installed, backtracking where a choice fails, and refuses a
cycle, a conflict or a missing package by naming the file to add
(D171, D261). A version whose manifest's range of releases leaves out
this one is passed over, and an update runs its scripts in the order of
the lowest version each script's range names (D171). A lock records each package file's digest, so the same set
installs again from the same files, to the byte, on this server or
another (D262). A license is told, never enforced (D267).

```text
read entries -> check digests -> check signature against trusted keys
             -> resolve with what is installed -> unpack, write digests
             -> write the lock
```

CREATE EXTENSION is logged with what install found, the manifest itself,
the directory, the signer and the digest. So recovery and a replica make
the extension from the log alone (D168). Stored data keeps its
extension. It cannot be dropped while a table uses its engine, a column
its type or collation, or an index its method, because the rows or their
meaning are the program's (D228).

This rules out an extension that exists only as files in a directory,
and an install that resolves differently on two servers given the same
files.

## 13.9 Adding a data model

The data models of Specialized Data are built in. Full-text search,
vectors, spatial data, JSON, XML and graphs are the core's own. Plug-ins
extend them at the points each leaves open, such as a vector metric,
quantizer or embedding model (D93, D101), a full-text ranking or
language (D221, D328), a collation, or a partitioning strategy (D154).

A data model from outside follows one pattern. It brings a type whose
values the database keeps as bytes (D223), functions over it, an index
method that declares the searches the model needs (D226), optimizer
rules that put those searches in plans (D275), and statistics so the
planner can price them (D278). Each piece is a kind of its own, each
crosses the boundary a batch at a time, and each is checked as 13.7
says.

The SDK is a crate of its own that depends on the core alone (D245). The
frames and payloads stay in the core, where the database and the SDK
both read them, so a program in another language speaks the same bytes.
An author writes one row's answer for each trait, and the SDK handles
batching, errors, cancellation and limits. A harness runs a plug-in in a
test's own process with no database (D220). Its example serves an object
of every kind, host kinds among them, and the tests run it as a real
process, including programs that fail, hang, crash and send garbage
(D245).

## See also

- Decisions D3, D15, D26, D27, D29, D31, D34, D38, D39, D44, D55, D93,
  D101, D154, D167, D168, D169, D170, D171, D172, D173, D220, D221,
  D223, D224, D225, D226, D227, D228, D229, D245, D246, D247, D248,
  D249, D252, D255, D260, D261, D262, D267, D270, D274, D275, D277,
  D278, D279, D282, D283 and D328 in RULES.md, and R-SAFE-3.
- The contracts at the top of `src/db`, among them `StorageEngine`,
  `TableStorage`, `IndexMethod`, `SqlType` and `Log`.
- The modules `src/plugin`, `src/db`, `plugin/` for the SDK, and
  `cli/` for the package commands.
- Plug-ins, Kinds of Plug-in, Host Plug-ins, Packages, Optimizer Rules
  and Statistics, and Writing a Plug-in, in the Client Reference.
- The guides of Specialized Data for the built-in data models.
- Chapter 2 for the rules of calls and locks, chapter 6 for engines and
  index methods, chapter 8 for the log, 12.7 for replication's host
  kinds.

Previous, [Replication](12-replication.md). Next, [The Cluster](14-cluster.md).
