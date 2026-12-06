# 6. Tables and Indexes

A table's rows are kept by a storage engine, and its indexes by index
methods. This chapter describes the two contracts that make them
replaceable, the one code base behind both built-in engines, the frozen
column groups that turn a row table into a column table, and the single
index contract that every index method keeps, from the B-link tree to
vector, full-text, spatial and graph indexes.

## 6.1 Two contracts and a row id

Storage has two contracts, and they meet at one point.

```text
        planner, executor, transactions
           │                     │
   StorageEngine           IndexMethod
   TableStorage               Index
           │ rows by id          │ (key, row id) pairs
           └────── row id ───────┘
   the database writes a row and its entries together
```

A storage engine, `StorageEngine`, makes the storage of each table
placed in it, a `TableStorage`. The table hands back rows by id, scans
them, prices its work and declares what it does inside a transaction
(D31, D39). An index method, `IndexMethod`, makes indexes, `Index`, and
says which questions they answer (D34). Each index holds pairs of a key
and a row id.

Neither contract knows the other. An engine is never told that its
table has indexes, and a method never reads a table. The database
writes a row and its index entries together, in one statement, and
records what undoes both. So any engine works with any method, and the
row id is all they share. No planner or executor knows which engine
holds a table or which method built an index. Each asks the contract
what it can do and chooses by estimate.

This split rules out an engine that owns its indexes, and an index that
points at a row's physical place. What it buys
is that every index method serves every engine, a plug-in's included,
and that recovery, maintenance and the statistics views treat all of
them alike.

## 6.2 What an engine must do, and what it may

A table's contract is small at its core. An engine must insert, update,
delete, put back and fetch a row by id, scan every live row, and count
them. That is a complete engine. Everything else the contract offers is
a refinement with a default that is correct, if slower. An engine adds
refinements as they pay, and the database stays correct whichever are
missing.

The refinements fall into families. Reads can be narrowed to some
columns, given in batches of column vectors, split into morsels for
parallel workers (D290), or given in an order the engine keeps. Writes
can avoid copies and report the row they replaced. Prices and statistics
tell the planner what a scan or a fetch costs and what the rows hold.
The transaction methods let an engine isolate and undo for itself.
Versions and their collection, durability across a restart, large
objects and maintenance each have their own.

The core promises are few and strict. An id given to a new row has never
belonged to another row, live or deleted, so undo can always put a row
back under its old id. A fetch gives exactly the live row. A scan gives
every live row once. A row the engine cannot read is an error, never a
row left out. A failed undo is reported, and the table is then damaged
rather than wrong (D19). Commit does not fail once validation succeeded.
No method calls back into the database (R-ERR-4).

## 6.3 What an engine declares

An engine declares what it does for transactions, how its changes are
undone, who isolates its transactions and how its data persists (D25,
D29). The three choices are told in 7.1, and the kinds of persistence in
8.1. The default asks nothing of the engine. The coordinator undoes its
changes through the core methods, isolates its transactions by locking
whole tables, and the database recovers it from the log. So an engine
that keeps no versions and cannot undo is still correct. An engine that
isolates itself keeps row versions and lets readers and writers pass
each other (D29).

The built-in engines undo their own changes, isolate transactions
serializably with versions, and are logged. A plug-in's engine is
isolated by the coordinator's locks and logged (D224, 13.4). A temporary
table's instance isolates itself and is never recovered (D49).

The engine's part of a transaction ends at its data. It validates and
commits at the one timestamp the coordinator gives every engine, and
the commit record decides (D25, 7.3).

## 6.4 The row store

A row store table is a B-link tree keyed by row id (D31), after Lehman
and Yao, "Efficient Locking for Concurrent Operations on B-Trees" (1981).
Each entry is the newest version of a row. Readers lock nothing. A
writer locks a few nodes at a time, in a fixed order, so writers never
deadlock.

Row ids are logical and stable. They never change when a row is updated
or a page splits, and an id is never given out twice. This is the choice
the rest of the chapter rests on. Because a row's id never moves, no
index entry ever has to be rewritten when its row does. Physical
addresses in index entries would save a lookup and cost a rewrite of
every index whenever a row moved. The one concession is a hint. An entry
a B-link index writes remembers the table leaf that holds its row as it
writes, and a fetch tries that leaf first (D500). The hint is a guess,
checked before it is trusted, so a stale one costs a page and never a
wrong row. Every path that writes an entry apart from its row's write,
rows inserted a batch at a time, a load's index built at its end, and
recovery's and replay's mend, notes the row's leaf first, so no entry
is written without one (D3715, D3716). An update that keeps an entry
and moves its row gives the entry the row's new leaf (D3717).
TABLE_ACTIVITY counts the reads each hint answered, moved, missed or
lacked, so hints lost show as counts and not only as time (D3718). A
global index's entry carries its row's leaf in its partition, and an
entry an undo puts back takes its row's leaf once the row is back
(D3719). A split moves rows and leaves their hints stale, and it does
not mend them, as that would cost every write that splits. A read through
an index that goes past a stale or missing hint writes the leaf that
answers it over the entry's hint once the index leaf is let go, unlogged as
every index change is, so each stale hint costs one read (D3870). The
repair is made only if no writer owns the index leaf then, and is
otherwise left to the next read, so a read never waits on a write for
it (D3871).

Older versions of a row live apart, in an undo store that a database
kept in a directory keeps on disk. A long reader then holds disk, not
memory (D31, 7.5). Values too long for a leaf go out of line, each in
pages that name the row and column they belong to, so a stale reference
is refused and never followed into another row. Large objects are a
space of immutable objects beside the table, each owned by one row
(D79).

A record keeps a column whose values all take one width at an offset in
its fixed part, read without the others, and only a value of varying
width can move out of line. A type of one width can still be long, as
a vector of hundreds of dimensions is, and one kept in place could make
a row longer than a leaf takes, refused whatever else the row held. So
a column of one width wider than a bound is placed among those of
varying width, its bytes unchanged, and goes out of line as a long
string does (D1608). The bound is half the room of a row on the
smallest page, so a column kept in place leaves as much again for the
others on every page. A short vector keeps its place and is read as
before, and a long one costs the read of its page only when it is out of
line. Every reader takes a column through the record's format, which
fetches a value from its page, so no reader knows where a column is
kept.

## 6.5 The column store, a row store with frozen groups

The two built-in engines are one code base over one data file (D31).
They share the record format, the value codec, statistics, the buffer
pool, versions and row ids. The column store is the row store with one
addition, frozen groups.

```text
tree (the delta)   newest versions, and deletions of frozen rows
──────────────────────────────────────────────────────────────
directory  ─▶  group [ids a..b]   group [ids c..d]   ...
                col 0 chunks | col 1 chunks | col 2 chunks
a row's newest state is its tree entry if any, else its group's value
```

Every write goes into the tree, as in a row table, so inserts, updates
and lookups by key cost what they cost in the row store. Once rows are
committed before every snapshot, the maintenance thread freezes them
into an immutable group, each column's values in chunks of their own,
and takes their entries out of the tree (D31). It takes them out only
once no reader still holds the directory from before the group, so no
reader misses a row. The directory holds a summary of each group, and a
table opened reads it only as a statement first needs it, or as the
maintenance job reads it soon after the open, so a start does not read
more the more groups there are. Recovery reads it before it settles the
groups of loads a crash left open, unless its first page says it holds
none (D1496). The summaries lie on leaves under a small root, so a group
published writes again only the leaves whose groups changed and the
root, and a load that adds groups at the end writes its last leaf alone,
however many groups came before (D3852). One publish at a time stores
the next directory under a lock of its own and takes the directory's
lock only to swap it in, so no reader, and no load encoding its next
group, waits while it is written (D3853).

A frozen row has no versions, because every reader sees the same value.
A change to it is made in the tree, over a version that holds its
frozen value, and a deletion stays in the tree until the group is
written again. A scan merges the tree and the groups in row id order,
the tree's entry first. When enough of a group's rows have changed, or
the table's choices of sort order, filters or layout change, maintenance
writes the group again with the changes folded in.

A chunk keeps each value as its type writes it in a record, so every
type, a plug-in's too, can be kept by column. The smallest of several
encodings is chosen for each chunk, among them frame of reference,
runs, dictionaries, ALP (Afroozeh and others 2023) and FSST
(Boncz, Neumann and Leis 2020). FSST's table of symbols is chosen of
each block of about 768 KiB of a column's texts, so it fits texts alike,
and the group's header holds each table once with the chunks it reads
(D3855). A table chooses whether a group's pages
hold one column each or whole rows, the latter after the PAX layout of
Ailamaki and others (2001). A column store table holds no large object
and no XML value (D79, D106).

Why one engine with groups, and not a columnar engine of its own? The
tree as delta gives the column store the row store's write path, its
versions, its row ids and its recovery for nothing, and the two share
one checkpoint and one log. A separate engine would need its own
versioning, its own recovery, and a protocol to commit with the row
store. The cost is that a row fetched by key from a group reads a page
for each column, which the row layout of groups lessens.

Freezing changes where committed rows are kept, never what they are. It
writes no log record (8.3), and it never touches an index. A
frozen row keeps its id, so every entry still names it. Only its leaf
hint misses.

## 6.6 Loads straight to groups

Writing a load through the tree and then freezing it writes every row
twice. So a load into a column table that holds no row past its last
group writes each batch straight as a group (D533). Several loads into
one table at once each write their own groups, each taking a run of row
ids no other shares (D1142). A load sent in batches smaller than a group
leaves groups that small, and maintenance merges each run of them into
groups of the full size once they are committed before every snapshot,
every row kept with its id and seen by each snapshot as before. A run is
written a column at a time, each column's chunks written before the next
is read, so a merge holds one column of the run. It is appended to a
segment as a load's group is, so the segments of the groups it replaced
are removed after the next checkpoint, and the pool gives up the frames
of their pages at once. While a load is under way the merges follow it
one run at a time on the maintenance thread, leaving the processors to
the load, and once it ends the runs left are each encoded on a thread of
their own, on half the processors the server may run on (D3854).

Such a group is stamped with who made it. While its transaction is
open only that transaction sees it, once committed each later snapshot
does, and once older than every snapshot it is a group like any other.
Rolling back takes it out of the directory. A load's groups are written
to segment files of their own, outside the buffer pool, and logged
whole, so a replica or a point in time restore can make them again
(D1146, 8.3).

A load goes to groups only if its table can take it without losing
anything a row would have given. A table that a trigger, a foreign key or
an assertion reads takes its loads through the tree, as does a table
whose constraints a group cannot keep (D1147). A table with keys and
indexes may still load by column, and each index then takes the group's
entries at once, in key order (D1235). An empty index of a
loading table, not a unique one, is built whole from its sorted entries
as the load ends (D532). Where a load's rows land changes no result of
any statement, only how often they are written.

## 6.7 Scans told conditions

A scan may be told the conjuncts of its filter that cannot raise an
error. Each holds for every row the filter keeps, so the engine may
leave out rows that cannot match, though another conjunct can raise, as
that one is inessential on a row left out. The filter above still judges
every row the scan gives (D31, D15). An engine that skips wrongly can only
return too many rows, and the filter removes them.

The row store skips blocks of row ids by zone maps, the least and
greatest values each block holds. The column store skips groups and
chunks by their summaries, their bounds and their filters. Each engine
also tells the planner what share of the rows it expects to read under
the conditions, and the planner prices the scan by it. A zone is never
narrower than what a snapshot may read, so a skip never hides a row a
reader should see. A table opened reads its saved zones a segment at a
time, as a zone of each is first asked for, and each zone not yet read
stands as one not known, which every scan reads (D1496).

## 6.8 Maintenance

Maintenance is work an engine or an index leaves for later (D31). The
row store gathers statistics and sums its zones. The column store
freezes rows, writes groups again and takes frozen entries out of its
tree. An index may count its keys or compact what it keeps in memory.

An engine says when work is due, and does some of it when asked. One
maintenance job runs it through the thread manager, a table at a time,
under the checkpoint gate (D55). No transaction's end waits for it
(D31). A plan waits for no pass but one. A table opened with no
statistics saved has its first pass made by the plan that first asks
for them, and plans asking meanwhile wait for that pass (D1092, D1158).
While the maintenance runs on threads of its own, a table made has its
first pass made so once rows are committed to it (D3200). A pass whose
statistics the changes since have outgrown is made by the next plan to
ask, which waits for none another thread runs (D3202). Every other
later pass is the maintenance job's (D35). A failure leaves the work
for a later call.

This rules out a commit that pays for a freeze, and a query that stalls
because its statistics are due. The price is that a table's layout and
statistics lag its writes by a while, which changes costs and never
results.

## 6.9 What an index is

An index is a counted set of pairs of a key and a row id. The same pair
may be inserted more than once, and each insert is taken back by one
remove (D34). It is not versioned. For a table that keeps versions,
an index holds one entry for each run of consecutive versions of a row
with the same key (D443). An update that leaves the key's columns alone
adds nothing, and the entry is taken back with the run's last version.

So an index may hold entries a reader must not see, of versions not yet
committed or already replaced. That is allowed, because no reader takes
an index's word for anything (6.10). Versions live in one place, the
table.

An index has no transactions of its own. Its inserts and removes are
recorded in the coordinator's undo log, whatever the table's engine does
for its own rows, and undone from there. A failed undo damages the
table (D19). Index entries are not logged, save the stale ones a
checkpoint lists (8.2, 8.8). In a database kept in a directory a
built-in index keeps its pages in the data file beside the tables, and a
checkpoint commits tables and indexes together. After a crash, recovery
mends each reopened index for the rows it touched, asking it whether a
row has an entry under a key (`Index::holds`), and builds again any
index its method could not reopen (D25, D1497, 8.9). Every built-in
method answers that by one look up of the row's entry, however many
rows share the key, and says so (`Index::holds_one`). A vector engine
finds the entry by the row and its vector, and a plug-in's method that
supports HOLDS is asked it. For any other index recovery reads a key's
rows once for each batch of the rows it mends. So mending costs as much
as the rows touched, never as much as the index holds (D2750 to
D2754).

This rules out per-entry visibility in an index, physical log records
of index pages, and recovery code in each method. It is why a method
can be simple. It keeps pairs, answers questions about them, and leaves
correctness to the table and the recheck.

## 6.10 What an index answers, and why every answer is rechecked

A method declares which questions its indexes answer (D34). The
questions are a closed set that SQL asks.

```text
comparison    column op value, of the first key column
prefix        equal first columns, then one comparison
range         equal first columns, then two bounds
columns       independent comparisons, a window in several columns
all           every entry, in key order
predicate     a registered Boolean function of the column and a value
nearest       entries by distance or score, best first
```

A predicate is how text, document and spatial searches reach an index.
The function opts in, promising to be deterministic, to have no side
effects and to raise no error for any argument its types accept, and
the method declares that it finds every match (D34). The planner probes
beside conjuncts that can raise, which the filter over the lookup judges
of each row it gives. An error of a row the lookup leaves out may go
unraised (D15).

A nearest read is answered in one of three ways (D94). An index may
decline. It may answer exactly, certifying bounds, as the R-tree does
for distance and the full-text index for rank. Or it may answer
approximately, which only a query that asks for approximation may use,
and only by the index's own metric. One contract thus serves spatial
distance, full-text ranking and vector search.

Every answer is rechecked. The executor fetches each candidate's row as
the transaction sees it, and judges the whole WHERE condition, even
after an exact index (D34). Only TRUE keeps the row. A method may return
extra candidates for a predicate. It may keep a projection of its keys,
such as a document's hash or a geometry's envelope, and the original
values are then compared again (D85). An approximate index may miss
rows but never return a wrong one, and its distances are computed again
by the query's own expression (D94). A plug-in's index is a list of
candidates, never the truth (D226).

```text
probe ─▶ index ─▶ candidates   extra, stale or approximate allowed
                      │ fetch the version the transaction sees
                      ▼
                  WHERE judged ─▶ TRUE kept
```

This is the rule that lets so many methods exist safely. A method can
make a query slower, or, if approximate and asked to be, return fewer
rows. It cannot make a query return a row its condition rejects, and it
cannot change whether an error is raised. Estimates are statistics only,
and no result depends on them.

## 6.11 One contract, many kinds

Every built-in index, and every plug-in's, is an `Index` made by an
`IndexMethod` (D34). The kinds differ in their structure and in which
questions they answer. A data model that needs more than the shared
questions adds an optional capability to the same contract, which every
other method declines. Path search asks for an index's adjacency (D141),
label tests for its numbering of rows (D149), a graph search for its
reachability (D150), ranking for its statistics (D87), spatial reads for
the envelopes they cover (D134, D138), and XQuery for its lookups
(D106).

The families are these, and `src/index` holds the authoritative list.

- Ordered and hashed. A B-link tree for comparisons, ranges and order,
  and a linear hash table for equality, after Litwin (1980). A hash
  table opened reads its directory of buckets a segment at a time, as a
  bucket of the segment is first used (D1497). A key whose entries
  outgrow a page keeps them in a B-link tree its bucket names, so a look
  up or a remove of one row is a seek of that tree however many rows
  share the key, and a key that loses most of them goes back to its
  bucket (D2751).
- Spatial. An R-link tree with R* splits, after Beckmann and others
  (1990), its readers following split stamps after Kornacker and Banks
  (1995). It holds coordinates exactly, or envelopes of one geometry
  column (D72, D85). The rows of one rectangle past what a sparse leaf
  holds move to a B-link tree in the same file, one leaf entry standing
  for them, so a look up of one row is one exact search and one seek
  however many rows share the rectangle (D2752). A search reads those
  rows a leaf's share at a time, each entry where it lies (D2890). That
  is a trade kept by decision, cheap inserts, joins and nearest reads of
  such rows for a decode of each entry a window reads of them.
- Text and documents. Inverted indexes of a text column's words and of
  JSON documents' paths and values, each in one B-link tree (D86, D91).
- XML. B-link trees of an XML column's paths, values and nodes, after
  Pal and others (D106). XML values are not comparable, so no SQL
  comparison probes them.
- Graph. An edge table's edges by endpoint, an element table's rows
  numbered for label bitmaps, and landmark labels for reachability,
  after Yano and others (2013), each over a B-link tree (D141, D149,
  D150).
- Vector. Graph indexes after HNSW (Malkov and Yashunin 2020) and
  DiskANN (Subramanya and others 2019), lists by nearest centroid, and
  an inverted index of sparse vectors (D93, D95, D99).
- Hybrid. A text part and a vector part in one index, each made by its
  own method, read together by a hybrid search (D100).
- Plug-in. A method in an extension's process, which declares equality,
  range or nearest and is rebuilt when it is not known whole (D226,
  D227).

Most of these are built on the B-link tree that also holds the tables.
What differs is how a key is encoded and what is kept beside the tree.
Several kinds keep a structure in memory, a compacted adjacency, a dense
numbering, landmark labels, a graph of neighbors or a set of
centroids. Such a structure draws on the memory budget (D38) and is
always made again from the durable pages, never the other way round.
A vector index of a database reopened reads its structure on first use,
or as the maintenance job opens it soon after the database opens, so a
start reads no more as the vectors grow (D1495, D1497).
Every built-in index is changed as its table is, with no separate store
of changes merged later (D94).

Every built-in method keeps its pages in the same data file as the
tables, through the same buffer pool (D30). So a checkpoint is one
commit of tables and indexes together.

An index read in parts, here or on other members of a replica group, is
cut by its method in an order every member shares, never by its pages
or its tree's shape (D1570). A B-link tree is cut by its keys. A hash
index is cut by its keys' hashes with the bits reversed and then rows,
so a bucket is one run of that order however far its table has grown
(D1572). An R-tree is cut in stripes by the x of each entry's centre,
each part reading only the subtrees that may hold its stripe (D1573).
A json index is cut by its documents, a read of every entry by row and
a call's search by hash and row, each part reading only its range of
each posting list (D1574). An XML index is cut by row, since its paths
are numbered on each member as it meets them, and its probe goes in
the part (D1575). A label, reachability or adjacency index is cut at
the keys of its tree, made of values and rows alone (D1576). A
full-text index numbers its documents by their rows, so it is cut by
row, and its Rank read carries its statement's statistics to each part
(D1577, D1578). The statement takes those statistics once, and every
part here or on a member weighs by them, so a part never ranks by an
index that changed after another part read it (D3080). An IVF index's nearest read is cut by its lists, which
hold the same rows on every member as its training is logged (D1580).
The count it probes for a target accuracy is the least it measured to
meet that accuracy on its own entries each time it trained, logged with
its centroids, and grows in step with the deleted entries its lists
still hold (D3930). A search of the k nearest goes in rounds of a list a
part, each part telling its list's tally beside its rows, until the
asker finds the serial search's stop (D1580). Such a read is priced by
its lists' entries, measured, and is cut only to spread, where that
work outweighs its rounds' starts and links, so a short one stays
serial. An HNSW or DiskANN index's
nearest read is cut into shares of one whole walk, every part walking
the graph, which the log makes the same on every member, and keeping the
candidates whose rows' hashes fall in its share (D1584). An inverted
index of sparse vectors is cut by row (D1581), and a hybrid index as its
parts cut theirs (D1582).
Whether a method cuts a read is decided before the read by the kind of
its probe, by the same test the method's cuts make, so a read of a probe
its method never cuts is planned whole and EXPLAIN names no cut of it
(D1570).

## 6.12 Indexes over row and column storage

The two contracts meet the row and column storage at a few places, and
the row id holds each together.

A UNIQUE constraint makes its own index, of a method a setting names
(D34, D36). The index may report as it inserts that no other row holds the
key, so the check need not look again at the statement's end. Otherwise
the rows counted are those whose newest version holds the key, whoever
committed it, as the table tells. A transaction must not commit a
duplicate of a row it cannot see, and a row another open transaction is
changing refuses the statement, to be run again (D29).

A scan may read only an index when every column it needs is in the key,
of a type the key gives back exactly, and every reader sees the row's
one version. The table says which rows are so settled, and the index
cannot, since it keeps no versions (D34, D443). The scan takes the
table's settle mark before it reads the index and asks of each entry as
of that mark. A zone settled after the mark is not counted settled,
since collection may have taken back the entries the scan copied.

An index is built beside writers, published as being built and filled
from the table's versions as of that moment (D27, 5.5). The table hands
over those versions whether they sit in its tree or in its groups. A
table whose engine keeps no versions is indexed under its exclusive lock
instead.

Every fill of an index from its table's versions, a build's and
recovery's, reads them by morsels on the workers of 4.5 (D1520). The
engine cuts its versions at the bounds its scans split at, the versions
awaiting collection first, and a global index takes each partition's
morsels in turn (D1524). Workers make the entries, and most methods are
written by many threads at once. A method whose load sorts its records
gives the sort as the cut, and each worker sorts the records of the
morsels it takes into a run of its own, the runs merged into the one
order the method builds from (D1521, D1522). A whole load may cut its
records into ranges of their keys instead, bounded by a sample, each
range sorted, merged and loaded into leaves of its own on a worker and
the ranges joined (D1568). A b-tree beside writers has each worker load
its own run instead, nothing merged, as batches of sorted inserts that
add their counts (D1566). A full-text index beside writers takes its
documents a batch at a time in the order one thread reads them, read on
the workers. Each document is numbered by its row, as a writer numbers
it (D1577). The workers look for each batch's documents and number them
in pieces, the batch is counted a leaf at a time under every row lock,
and the workers write it in pieces while the next batch is read, each
term's records in one piece, its postings put in row order (D1568). A
whole load numbers its documents in chunks of whole rows on the workers
too. A method
whose structure takes inserts at once has each worker insert the
entries it makes, beside the others. An HNSW graph so built keeps its
nodes in arrays reserved ahead, read with no lock, each list written
under its node's lock. A DiskANN graph does so beside writers, and an
IVF index beside writers takes each part's entries as runs of inserts,
each run written under one hold of its lock (D1565, D1567). Such a
load beside writers ends by training what its method's maintenance
would train once the index holds enough entries, on the same workers
and before the index's definition is logged. IVF trains its centroids
and places each entry, and an HNSW or DiskANN graph that keeps codes
trains its codebook and codes its nodes in pieces. So an index built on
a filled table is logged trained, and every copy holds it so before any
write (D1565). Any other method is handed its entries in the order one
thread reads them, each morsel's made by a worker and held until its
turn, and a method whose add first reads its document has that reading
done there too (D1527, D1528). One that takes every entry before it
writes any, as IVF trains its centroids and DiskANN links its graph by
Vamana's passes, runs the pieces of its passes on the workers, cut by
its data and never by the threads (D1569). A quantizer that trains
does so there too, PQ's k-means cut by its sample alone, and an HNSW
index whose quantizer trains takes every entry before it links any, so
its whole load is such a load and not inserts at once, then on more than
one thread links them in pieces beside one another (D1569). The index is
the one a fill on one thread makes, whatever the degree, or for a graph
whose shape depends on the order its inserts meet in, one holding the
same rows and vectors. Tests show it by a read built for them alone of everything each
index holds, an approximate one's rows and vectors and its structure's
invariants (D1529). The fill is bounded by the statement's degree and
cancel and by its work area (D1523, D1525), and each is told as an
event (D1526).

A freeze or a rewrite of a group changes no index entry, because no row
id changes. A load adds the entries of its new rows, a group at a time
(D1235).

## See also

- Decisions D15, D19, D25, D27, D29, D30, D31, D34, D35, D36, D38, D39,
  D49, D55, D72, D79, D85, D86, D87, D91, D93, D94, D95, D99, D100,
  D106, D134, D138, D141, D149, D150, D224, D226, D227, D290, D443,
  D500, D532, D533, D1092, D1142, D1146, D1147, D1158, D1235, D1520
  to D1529, D1565 to D1570, D1572 to D1578, D1580 to D1582, D3200 and
  D3202 in RULES.md,
  and rule R-ERR-4.
- The contracts `StorageEngine`, `TableStorage`, `IndexMethod` and
  `Index`.
- The modules `src/storage`, `src/engine`, `src/engine/rows`,
  `src/engine/columns`, `src/engine/tree`, `src/index`,
  `src/db/maintenance.rs` and `src/plugin/bridge`.
- CREATE TABLE and CREATE INDEX in the SQL Reference Manual, Appendix
  G for the table options, Writing a Plug-in in the Client Reference, and
  the guides of Specialized Data for the data models whose indexes 6.11
  names.
- Chapter 2 for the rule of rechecks, chapter 7 for versions, isolation
  and the coordinator's undo, 8.3 and 8.9 for how rows and loads are
  logged and indexes mended, 9.5 and 9.7 for the data file and the
  buffer pool.

Previous, [The Catalog](05-catalog.md). Next, [Transactions and Versions](07-transactions.md).
