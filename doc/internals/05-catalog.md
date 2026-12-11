# 5. The Catalog

The catalog describes what a database holds. It names the schemas, the
tables and their columns, the views, the constraints, the indexes, the
privileges and every other object a definition makes. This chapter says
what the catalog is, how statements read it while others change it, how
a change joins a transaction, and how the system tables and the settings
are built on the same snapshots.

## 5.1 Descriptions, and nothing else

The catalog is a contract, `Catalog`. It holds descriptions and answers
questions about them. It keeps no file, writes no log and knows nothing
of commit. One implementation is built in, `MemoryCatalog`, kept in
memory, and the database makes it durable.

Durability belongs to the database. A change of definitions is logged as
the text of the statement that made it, with what the text alone would
not tell a replay (D25). A checkpoint writes an image of the
descriptions themselves, through a second contract, `CatalogStorage`,
which opens or makes the `CatalogStore` the images are kept in (D25).
The built-in store appends each image to a block file in the database's
directory and syncs it. Once the file holds as many images as
CATALOG.COMPACT_AFTER_IMAGES says, the next goes alone to a second file,
synced before the first is removed, so a crash during the switch leaves
one of them whole (9.4). The new file's header is synced before an
image goes into it, so a new file a crash left without a whole header
holds none, and opening removes it beside the other. Alone, such a file
is refused, as nothing then shows it to be the remains of a switch
(D3630), unless the directory holds no data file, or is marked made
again, so no catalog there was ever whole. A crash as the database was
first made leaves such a directory, or a catalog whose log was never
made, and opening makes it whole (D4318). Opening installs the last image and replays only the
definitions logged after it (8.9).

So the definitions take two forms on disk, and each has its reason.
Text in the log replays through the same code that ran the statement,
so replay cannot drift from what the statement did. Descriptions in the
image let a database open without replaying every definition it ever
had. A separate binary record of each definition in the log would be a
second encoding to keep in step, and is ruled out.

A table's description names the storage engine that holds its rows,
the options it set for that engine (D41), and the generation of its
storage (5.5). In a database whose tables span ranges it holds the
table's span tag too, the same on every range, which leads the keys of
its rows in the keyspace the ranges divide (D3771). The record of the
definition that made the table keeps its tag, and a definition made
again from the log takes it from there, so a copy rebuilt by recovery
or by a standby holds the tag every other range's copy holds (D4234).
An index's names its method and options (D34). The catalog knows engines and methods only by name. The engines and methods
themselves are registered with the database and kept beside the catalog
(5.2), so the catalog has no code of theirs to load.

A remark that COMMENT ON sets on an object is a description too. It is
keyed by the object's kind and name, and by a part such as a column.
It is logged as its statement's text, kept in the image's last section,
moved by a rename and dropped with its object, by the same code live
and on replay (D3582, D3583).

## 5.2 Snapshots of the definitions

A statement reads the definitions from a snapshot (D27). The snapshot is
more than the catalog. It holds the catalog, a handle to every table's
storage and every index, the lock of each table, the registered engines,
index methods, functions, types and rules, the settings, and the users.
It is published as one value.

```text
snapshot
  catalog           descriptions
  storage, indexes  handles to the data they describe
  locks             one per table, shared by every snapshot
  engines, methods  registered contracts, by name
  settings, users   the database's values
```

Publishing the handles with the descriptions means a statement that sees
a table's definition also sees the storage that definition describes. A
plan never finds a description without its storage, or storage of a
generation its description does not name.

A snapshot is never changed once published. A statement takes the
current one as it starts and keeps it to its end, holding no lock on the
definitions while it runs. Snapshots point down to descriptions and
handles, never back up, so each is freed when its last reader finishes.
The data behind the handles, each table's lock and the transaction
counter are shared by all snapshots and guard themselves.

## 5.3 Changing the definitions

A change of definitions copies the current snapshot, edits the copy, and
publishes it if the edit succeeds (D27). If the edit fails, nothing is
published and the definitions stay as they are. Changes take turns
among themselves. Statements never take a turn, so schema changes and
queries never wait for each other, and no cycle of locks can form
through the definitions.

The turn knows which thread holds it. A plug-in or a routine that calls
back into the database and tries to change the definitions on the same
thread is refused with an error (R-ERR-4). The alternative, letting the
call wait for the turn its own thread holds, would hang.

The turn also binds a statement's change to the service of the database
it began in. A database opened again in place begins another service
while it holds the turn, so a change made under the turn for a statement
of an earlier service is refused as a connection lost, and none is made
on the state an opening begins from (11.6, 12.4). What the new service
carries over from the old, the node's settings among them, is read once
the turn is held, so a setting changed while the old service ends is
carried over too (D4316).

Each session keeps its own copy of the last snapshot it took, and takes
the current one again only after a change has been published (D780). A
statement of a session then writes nothing that another session's
statements write, so steady queries on many threads do not slow each
other down through the definitions.

The price is the copy. The built-in catalog copies its descriptions
whole for each change, while handles and registries are shared. Changes
are rare beside statements, and that is the trade.

## 5.4 Schema changes in transactions

Schema statements run in transactions (D33). CREATE, ALTER and DROP of
tables, views and the other objects, CREATE SCHEMA, GRANT and REVOKE
all join the session's transaction, and may share it with statements
that change rows. SQL-92 allows that, and a schema change that cannot be
taken back is a trap. Schema statements stand alone, outside a schema
definition, one at a time, and only the owner of a schema defines
objects in it (D47).

A transaction's changes are staged on a copy of the definitions that
only it sees. Each change is logged under the transaction as it is
made, and the copy records it in order with whatever it made, new
storage for an altered table for instance.

```text
published g7      staged = g7 + [c1, c2]
others publish    published g8
next statement    staged = g8 + [c1, c2]      c1, c2 made again
COMMIT            decided, then c1, c2 made on the current snapshot,
                  published before any snapshot counts the commit
ROLLBACK          staged copy and what it made discarded
```

When another transaction publishes meanwhile, the staged changes are
made again, in order, on a copy of the newer snapshot. This is the
transaction's own logged changes replayed by the code recovery uses. A
change that cannot be made on the newer copy fails the statement, and
the transaction can only roll back.

What a change draws from outside its transaction is logged with it, so
making it again gives the same. A sequence generator's epoch and the
order of creation that ends a routine's generated specific name come
from one counter that every snapshot shares and no transaction controls
(D62, D3410). So a transaction's routine keeps its name when its
changes are made again on a newer copy, at commit, in recovery
and on every replica, and no two transactions are given one number. A
statement made again for the locks it found it needs takes the numbers
it took before, and a number that a failed statement or a rolled back
transaction took is skipped (D3411).

A schema statement takes the lock of the name it defines first. It then
makes its change on the definitions as they are. If the change shows it
needs further locks, of names it reads or tables whose definitions it
touches, it throws the change away, takes them, and makes it again on
the definitions then current. So a statement that waited sees what the
other did, and never edits definitions it does not hold.

At commit, once the commit is decided and before any snapshot counts
it, the staged changes are made on the current snapshot and published
with the transaction's rows (D25, D33). Other transactions see the new
definitions and the new rows together, or neither. Recovery makes a
transaction's definitions at its commit record and forgets them at its
abort. A savepoint notes how many changes are staged, and going back to
it drops the later ones, makes the copy again from those kept, and
discards what the dropped ones made, which no one else saw (D88).

## 5.5 Generations, and transactions that began before

Some changes give a table new storage. ALTER TABLE that rebuilds a table
copies its rows into a new generation of storage (D33), and TRUNCATE
starts an empty one (D64). Rows are logged with their generation, so
recovery applies each change to the storage that change is made in. A
rollback leaves the old generation intact, because nothing is changed in
place.

A transaction that began before a table has new storage cannot see
the rows copied there. It is refused when it next reads or writes
the table, and may run again (D27, D33). The alternative, holding the
schema change until every such transaction ends, would put schema
changes back on the path of queries. A statement whose snapshot is of an
older generation is refused the same way.

Indexes are the exception to transactional schema changes. CREATE, DROP
and ALTER INDEX run outside any transaction, each effective at once,
because an index is built while transactions go on writing its table
(D34). On a table whose engine keeps versions, the index is published as
being built, kept up to date by every write from then on, and filled
with the versions its snapshot holds. Then it is published ready to
read and logged, or taken out of the catalog if filling fails. A
transaction that wrote the table before the build began is refused
rather than waited for (D27). On a table whose engine leaves
concurrency to the coordinator, the index is built under the table's
exclusive lock. How the table hands over its versions is told in 6.12.

## 5.6 System tables and the Information Schema

A system table is a table whose rows the database makes from its
definitions as a statement reads it. It is a contract, `SystemTable`,
with a name, its columns and its rows, so a plug-in may add one (D37,
D39). Its rows are made from the snapshot the statement runs against,
as its user may see them, with its session's settings. A cursor over
one keeps the rows it found when opened.

The Information Schema is the standard's own view definitions, over a
Definition Schema that only those views may read (D37). The standard
lets an implementation simulate the Definition Schema, and Turborel
does. Its tables hold no rows of their own, and each is made from the
snapshot when a view reads it.

```text
INFORMATION_SCHEMA views     the standard's text
        │ only these read
DEFINITION_SCHEMA tables     rows made per statement
        │ from
snapshot                     catalog, settings, users
```

This gives the standard's answers with no second description of the
catalog to keep in step. A hand-written Information Schema, or stored
system catalogs updated with every change, would each be a copy that
could drift, and are ruled out. Turborel's own system tables, of
settings, memory, jobs, files, statistics, activity and storage, sit
beside the standard's views in the same schema, as the standard allows,
and are built the same way. `src/system.rs` holds their list.

A database whose tables span ranges is given two more as it is given
its ranges, RANGES.TXNS and INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS
(D4253, D4254). Their rows are made from the transactions over ranges
the range keeps and remembers, not from the snapshot's definitions,
and 14.14 tells what they show.

## 5.7 Settings

Every setting is declared once in a registry, with its kind, its
default, whether a session may set it, and when a change takes effect
(D36). The core declares its own. Every plug-in declares its own through
one hook, `Configurable`, under its own name, and keeps no configuration
of its own. A plug-in is told the values as they are published, and
calls nothing back while it is told.

A value comes from one of a few places. The default, the database's
value, a session's own, and for the settings that belong to one node,
that node's (D36, D57). The database's values are definitions.
They are logged, outside any transaction, and replayed, and only the
database's owner changes them. A session's values end with the session.
A node's value is never logged or imaged, because replicas share their
logs and images, and one met there, as a build that took the setting
for the database's wrote it, is left as the node gives it (D4104). So
every member of a group sets its node's values as it starts, whatever
its role, and a database opened again in place, which
begins from its first opening and takes its definitions from its image
and log, keeps the node's values it held before. A few of the node's
settings bound the owner, as the targets backups may name and the users
whose sign-in and protection no statement changes, so SQL never sets
them and the operator alone does (D3381).

When a change takes effect is part of the declaration. It may be the
next statement, the next transaction, the next connection, the next
start, or never after the database is created. The settings that fix
the database's files, such as the page size, are of the last kind and
are recorded in its first image (D36, D48).

Settings live in the snapshot, so a statement reads one set of values
throughout, as it reads one set of definitions.

Which numbers are settings is itself decided (D36). A number an
operator tunes a subsystem by is a setting. Formats on disk, shapes
fixed when a structure is made, the planner's measured weights and
limits on reading a format stay constants. This keeps a setting from
changing what a file means, and keeps a tunable from hiding in code. The
size of a batch a transaction sends another range is such a setting,
CLUSTER.BATCH_BYTES and CLUSTER.BATCH_CHANGES (D3775), its default
derived from the link it is meant for.

## See also

- Decisions D25, D27, D33, D34, D36, D37, D39, D41, D47, D48, D57,
  D62, D64, D88, D780, D3410, D3411, D3582, D3583, D3771, D3775, D4234,
  D4253 and D4254 in RULES.md, and rule R-ERR-4.
- The contracts `Catalog`, `CatalogStorage`, `CatalogStore`,
  `SystemTable` and `Configurable`.
- The modules `src/catalog`, `src/db/state.rs`,
  `src/db/database/published.rs` and `src/db/ddl.rs` for the published
  snapshot, `src/db/snapshot.rs` for the checkpoint's image,
  `src/db/sequences.rs` for the counter of epochs,
  `src/db/catalog_file.rs`, `src/system` and `src/settings`.
- The Information Schema and the schema statements' pages in the SQL
  Reference Manual, and Settings in the Operator's Guide.
- Chapter 2 for the rule of snapshots, chapter 6 for table storage and
  indexes, 7.9 for the locks, 8.2 and 8.9 for how definitions are logged
  and replayed.

Previous, [Execution](04-execution.md). Next, [Tables and Indexes](06-tables.md).
