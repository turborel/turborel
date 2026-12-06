# 1. The System as a Whole

Turborel is a relational database built as one library with a few
programs around it. This chapter is the map of the volume. It names the
crates and the direction of their dependencies, draws the layers of the
core, follows a statement down through them, and says where each large
part sits. Each part has a chapter of its own, and the map points to it.

## 1.1 One core, three modes

The core library, the crate `turborel`, is the whole database. It parses
and plans SQL, runs it, keeps the tables and indexes, runs transactions,
writes the log and recovers from it. A program that links it has a
database with nothing else running.

The same core runs in three modes (D42). A program may embed it and open
its databases directly. The server program, `turboreld`, opens a database,
and the others its settings list, and serves them to clients over a
network, each a database of its own (11.9). A program may also do both,
serving the database it embeds beside its own sessions. There is one
core, so the embedded database and the served database are the same
database, with the same plans, the same files and the same errors.

The core depends on nothing beyond the standard library (D3). Every line
it runs can be read and reviewed in the tree, and no supply chain has to
be qualified. Cryptography comes only from vetted crates, in the server,
the client, the protocol crate, the program's `tls init` and plug-ins,
and never in the core (D26, D3215). Compression comes
the same way, as plug-ins (D48). The core holds no unsafe code. The two
crates that need it, the kernels on vector instructions and Turborel's
own binding of the vendored allocator, sit outside it, each block under a rule of its own
(R-SAFE-1).

## 1.2 The crates

Each crate depends only on those below it (D42).

```text
turboreld                       cli (the turborel command)
    |                             |
turborel-server               turborel-client
    |        \                    |
    |         turborel-protocol --+
    |
turborel-replication      turborel-plugin (the SDK)
          \                      |
           turborel  (the core, standard library only)

beside the core   turborel-lz4, turborel-aes    encodings, as plug-ins
                  turborel-simd                 kernels on vector instructions
                  turborel-jemalloc             the server program's allocator
                  turborel-os                   the server's calls of the system
the build         turborel-icon                 the programs' icons, linked on Windows
tools             xtask, turborel-test-support
```

The protocol crate holds the native messages and their encoding with no
I/O, so the server and the client share one codec (11.1). The server
never depends on the client, nor the client on the server. Replication
lives in a crate of its own that depends on the core alone, and the core
never depends on it (12.2). The plug-in SDK depends on the core alone, so
an author's program builds against the same frames the database reads
(13.9). The programs' build scripts alone depend on the icon crate, which
depends on nothing, and it puts each program's icon in its file on Windows
without a tool of that system's (D1601). The server alone depends on the
system's crate, which makes the few calls of the system the standard
library lacks, so the core keeps no unsafe code (D3708).

The direction matters more than the list. Nothing below reaches up. The
core knows nothing of a server, of a network or of replication, and each
of them reaches the core through contracts the core declares. A program
that wants a different server, a different consensus or a different
client can build one on the same contracts.

## 1.3 The layers of the core

Inside the core the parts stack in the order a statement meets them.

```text
SQL text
  lexer, parser                 syntax tree              chapter 3
  binder                        plan as bound            chapter 3
  rewrite rules, planner        physical plan            chapter 3
  executor                      rows and batches         chapter 4
  storage engines, indexes      TableStorage, Index      chapter 6
  storage foundation            pages, blocks, files     chapter 9
beside the stack
  the catalog and settings      snapshots                chapter 5
  transaction coordinator       ids, locks, commit       chapter 7
  the log                       the one commit point     chapter 8
  threads, memory, time         the runtime services     chapter 10
```

Each layer knows the contracts of the layer below it and nothing of the
layers above. The planner reads no page. A storage engine parses no SQL.
The pager knows nothing of rows, and a file system nothing of pages. A
layer can then be tested alone, broken on purpose by a test, and
replaced, and a change inside one layer leaves the others alone.

Four parts sit beside the stack instead of in it. The catalog and the
settings are read by every layer, through one snapshot a statement takes
as it begins (5.2). The transaction coordinator ties the engines of one
transaction together and runs its commit, and the log it commits to
rests on the storage foundation's block files (7.1, 9.4). The runtime
services, the thread manager, the memory budget, the clock, diagnostics
and cancellation, are used by every layer and owned by none (chapter
10).

## 1.4 How a statement travels

A statement arrives as text, from a program that embeds Turborel or from
a client of the server. Its session hands it to the database, and the
statement takes the current snapshot of the definitions. Every later
step reads the definitions from that snapshot and holds no lock on them
(D27, 5.2).

The lexer cuts the text into tokens, and the parser builds a syntax tree
with one method for each production of the grammar. SQL-86, SQL-92 and
SQL:2023 are read as one language, the newer prevailing where they differ
(D32, 3.2).

The binder applies the rules that need the catalog. It resolves names,
checks types and privileges, and builds the plan exactly as the
standard's General Rules describe it, with no optimization. That plan as
bound is the reference whose rows and errors every later plan must equal
(3.3).

The rewrite rules then change the plan's shape. Each rule gives back an
equivalent plan or nothing, and every rule keeps the same rows and
raises the errors of the rows it gives (D15, D35, 3.4). Subqueries become joins, filters move down,
and work nothing reads is removed (3.5, 3.6).

The physical planner chooses how each table is read and how the tables
are joined. Every number it uses comes from a contract, the storage
engine's prices and statistics or an index method's declarations, or
from a setting (D35, 3.7). It never asks which engine holds a table, so
row tables, column tables and a plug-in's tables are planned by one code
path (3.9).

The executor runs the physical plan. Rows are pulled from the top one at
a time, and below the top they move a batch of column vectors at a time
where they can (4.1, 4.2). A query that reads many rows runs on several
threads by morsels, and gives the rows and errors the serial plan gives
(D296, 4.5). An operator that holds rows takes a grant of the memory
budget and spills past it (4.6).

The executor reads and writes through the storage engines and index
methods. A change to a row goes to the table's engine and to each of its
indexes together, and the transaction coordinator records what undoes
both (6.1, 7.1).

At commit the coordinator asks each engine to validate, writes the
commit record to the log with the records the transaction held, and
waits for that record to be durable, unless LOG.COMMIT_SYNC is OFF. The
transaction commits there, and nowhere else (D25, 7.3, 8.1). The pages the transaction changed reach
the data file later, at a checkpoint (8.8, 9.5).

The result goes back the way the statement came, as rows to a program
that embeds Turborel, or as frames of the native protocol to a client
(11.3).

## 1.5 Row and column storage in one engine family

Turborel keeps tables in two built-in engines, the row store and the
column store. They are one code base over one data file (D31). A row
store table is a B-link tree keyed by a row id that never changes (6.4).
A column store table is the same tree with one addition, groups of
compressed columns into which committed rows are frozen once every
snapshot sees them. The tree serves as the column table's delta (6.5).

So a column table takes writes exactly as a row table does. Its rows
have the same ids, the same versions and the same log records, and one
commit covers both kinds of table. A frozen row has no versions, because
every reader sees the same value (7.6). Freezing changes where rows are
kept, never what they are, and writes nothing to the log (8.3). A load
into a column table may write its rows straight as groups, which the log
then carries whole (6.6, 8.3).

The planner and executor see the difference only through what each
engine's `TableStorage` answers, its prices, what its scans can skip and
how its tables are cut into morsels (3.9, 4.7). A plug-in's engine is a
third storage model beside the two, isolated by the coordinator's locks
and logged in the same log (13.4).

## 1.6 One log, one coordinator

A database keeps one log, and every transaction commits there (D25). The
log belongs to the database, not to any engine. Its records are logical.
They speak of tables, generations and row ids, and none names a page. A
transaction may change a row table, a column table and a plug-in
engine's table, and one commit record ends all of it (8.1).

The transaction coordinator owns everything about a transaction except
the rows (D29). It gives out ids and commit timestamps from counters,
keeps the tables a transaction has joined and its savepoints, takes table
locks, queues writers waiting for a row and runs the commit. Each engine
owns its own versions and declares what it does for undo, isolation and
persistence (7.1). The built-in engines keep the newest version of a row
in their tree and older ones in an undo store. A transaction reads at a
snapshot, and a serializable one is checked at commit (7.5, 7.8).

Time in a transaction is logical. Commit timestamps come from a counter,
never the wall clock, and snapshots read at the durable timestamp, so no
snapshot sees a commit a crash could lose (7.2, 7.4).

The log reaches the disk before the data it explains. The data file is
shadowed, so its pages change only when a checkpoint commits, and the
checkpoint syncs its log record first (8.8, 9.5). Recovery, a restore
and a replica all apply records through one replay (8.9).

## 1.7 Indexes

Indexes sit beside storage engines as the second access contract (D34).
An index method, `IndexMethod`, makes indexes, `Index`, and declares which
questions they answer. An index holds pairs of a key and a row id, and
the row id is all an engine and a method share. So any method serves any
engine, a plug-in's included (6.1).

An index keeps no versions and no transactions. It may hold entries a
reader must not see, because no reader takes its word for anything.
Every row an index gives is fetched as the reader's transaction sees it
and judged by the whole condition again (6.9, 6.10). One contract serves
the B-link tree and the hash table, and the spatial, text, document,
graph and vector indexes of the specialized data models (6.11).

## 1.8 The server, replication and plug-ins

The server is a guest of the database (11.1). The core fills no network
role. The server crate serves each of its databases through contracts
the core declares, runs network I/O on asynchronous tasks that never run a
statement, and runs statements on blocking workers (11.2). Every
connection is bounded in time and memory whatever its client does
(11.5), and the native protocol grows by capabilities while its version
stays 1 (11.7).

Replication moves the log, the catalog and the durable files as bytes it
never decodes (D57, 12.1). A replicated log is another `Log`, whose sync
returns once the group has committed the record, so the commit point
stays the core's. The consensus built in is Viewstamped Replication, a
deterministic state machine that a simulator can drive (12.3, 12.9).
A cluster takes the same parts apart over nodes (D3100, 14.1). Log
nodes keep each range's log as a group whose members hold only the log,
page nodes keep its pages, and a compute node writes it holding nothing,
its log the service's through the same `Log` contract.

Plug-ins reach the same contracts the built-in parts fill, in three tiers
(13.1). A program that embeds Turborel hands it objects in its own
process. An extension runs as processes of its own, spoken to over pipes
in the plug-in protocol, and made by CREATE EXTENSION. A host plug-in
serves the points beneath the database and is started before the
database opens. The database asks a plug-in a batch at a time and never
inside a comparison, a page read or a commit (13.2).

## 1.9 Contracts everywhere

The core fixes the contracts between its components, and their
implementations are replaceable (D39). A storage engine is a
`StorageEngine`, a log a `Log`, a rewrite rule a `Rule`, and so on
through a list kept at the top of the database's module. That list and
the storage foundation's traits, such as `FileSystem`, are where an
object of another implementation may enter (D30). Dynamic dispatch is
kept to those points and to the few other uses R-SAFE-3 names, and the
hot paths are generic (R-SAFE-3).

A contract's required methods are its core, and its provided methods are
refinements whose defaults are correct, if slower. An implementation adds
refinements as they pay, and the database stays correct whichever are
missing. This is why a plug-in engine works on its first day with no
transaction code of its own, and why a performance change can replace a
mechanism without touching the contract it serves.

The rules every part keeps, whichever implementation fills it, are
gathered in chapter 2.

## 1.10 How the design is checked

The design is checked by the code and the tests, not by this volume.
RULES.md §4 says how tests are written and what each covers, §5 the
structural coverage the core must reach, §6 how a deviation is recorded,
§7 the process and the tools of `cargo xtask`, and §8 how the project
follows DO-178C. Contracts have tests every implementation runs. Faults
are injected through test file systems, logs that fail, plug-ins that
crash and a simulator of replicas. Mutation testing checks that the
tests notice a change. Where this volume and the code disagree, the
volume is wrong and is fixed (R-DOC-10).

## See also

- Decisions D3, D15, D25, D26, D27, D29, D31, D32, D34, D35, D39, D42,
  D30, D48, D57, D296, D1601, D3215 and D3708, and rules R-SAFE-1, R-SAFE-3 and R-DOC-10, in
  RULES.md.
- The contracts `StorageEngine`, `TableStorage`, `IndexMethod`, `Index`,
  `Log`, `FileSystem` and `Rule`.
- The modules `src/db` for the contracts and the database, and the crates
  `server/`, `protocol/`, `client/`, `replication/`, `plugin/` and
  `turboreld/`.
- The Client Reference for the embedded library, the client library and
  the native protocol, and the Operator's Guide for running the server.
- Chapter 2 for the rules every part keeps, then chapters 3 to 13 in the
  order a statement meets them.

Previous, [Contents](README.md). Next, [What the Design Keeps](02-invariants.md).
