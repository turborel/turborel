# 4. Execution

The executor runs the plan chapter 3 chose. This chapter says how rows
move between operators, where they move a batch at a time, how a query
runs on several threads, how memory is bounded and what happens past
it, and how row and column tables differ once they are being read. One
rule runs through all of it. However a plan is run, it gives the rows
the plan run row by row on one thread gives, and raises an error of any
of them (D15, D296).

## 4.1 Plans become iterators

Each node of the physical plan becomes an iterator over rows, and rows
are pulled one at a time from the top. A failure is the iterator's next
item, so it reaches the caller as an error, never as a panic, and a plan
that names something the state lacks fails as a broken invariant
(R-ERR-1). The iterator owns what it reads, so a cursor keeps it between
fetches and pulls rows as it is fetched from. An operator that must see
all its input first, a grouping, a recursive query's fixed point or a
polymorphic table function, does that work as its cursor opens (D67,
D78).

Scans look for the statement's cancellation as they read, and so does
every other long loop (D44). Operators are opened one function a node,
none inlined into the others, so every level of a deep plan adds little
to the stack (R-CF-6).

The iterator at the top is there for SQL's sake. A cursor, FETCH, a
positioned UPDATE and a client taking rows a few at a time all speak in
rows, and the standard's General Rules are written of rows. What runs
below the top need not.

## 4.2 Batches

Below the operators that read their input whole, rows move a batch at a
time (D31). A batch holds a vector for each column read, all of one
length. An exact number is kept as integers of its scale, an
approximate one as floats, a string as its bytes in one buffer, a
datetime as its instant and a truth value as a bit. Nulls are a bitmap,
a word of them covering many rows, and the rows an operator keeps are a
selection of places, passed on in place of the rows copied (D354).

```text
cursor pulls rows
  Project                 reads its input by batch, gives rows
    HashJoin              probes a batch at a time
      Filter              narrows the batch's selection
        Scan T            vectors, late columns as places
      Scan U              built into one table of slots
```

The batch path is entered by the consuming operator as it runs, not
chosen by the planner. A grouping, a projection, a sort, DISTINCT,
EXCEPT, INTERSECT and a phase of predicate transfer read their input by
batch if it is a stream and EXECUTOR.BATCHES is on, and give rows
upward. A stream is a table's scan, a filter, a projection, a hash
join, a product or an outer join of streams, or a UNION ALL of them. An
operator that runs row by row under a hash join is gathered into
batches so the join still runs by batch (D600, D1072). A scan that makes
its rows one by one starts with small batches and doubles them, so a
cursor that fetches a row or two reads little more.

Expressions of a batch's columns are compiled once for their operator
into a tree of nodes, then evaluated a vector at a time, after Boncz,
Zukowski and Nes, "MonetDB/X100" (2005) (D362). The cost of
interpreting the tree is paid once a vector, not once a value. Exact
arithmetic runs in machine words and sets a flag on overflow (D699). A
filter's conjuncts each narrow the selection the one before kept (D354),
and a scalar function may take a whole batch, provided it gives what a
row at a time would (D104).

Vector code may not change which error a statement raises. A batch
whose vector path would overflow, raise or warn gives no vector, and is
evaluated again row by row, in order, so its error, its warnings and the
rows before them are those of the row path (D362). A filter that can
raise judges every conjunct of every row and combines the results, as a
row at a time would. A vector path writes nothing but its result, so
evaluating a batch twice changes nothing.

```text
batch -> vector path -> clean?  yes -> its vector
                                no  -> the same batch row by row, in order
```

The row path is kept as the reference. EXECUTOR.BATCHES OFF reads every
plan a row at a time, and the tests read each answer both ways (D31).
The design rules out batch-only operators, vector code with side
effects, and generated machine code, since the core has no dependencies
to compile with (D3).

## 4.3 Reading less

The cheapest row is the one never read or never decoded. Four
mechanisms aim at it, and each stops where it could change an error.

A scan is told the conjuncts of the filter above it that cannot raise,
and an engine may skip rows they rule out, by zones of the row store or
frozen chunks of the column store (D31). The filter still judges every
row it is given.

A column that no operator reads before a filter or an inner join drops
rows is carried as its rows' places and decoded only for the rows kept,
after Abadi, Myers, DeWitt and Madden (2007) (D361). Every column of a
stream that drops no rows is decoded at once, since there early
decoding is faster. A column read only for its length is never decoded
(D1267).

A hash join tells its probing side a range and a Bloom filter of the
keys it built (D369). They travel down through operators that cannot
raise, an inner hash join's two operands, index and merge joins and a
grouping of COUNT, MIN and MAX among them, into the scan, which can then
skip rows before decoding their other columns (D600, D1294). At any
other operator, an outer join, a limit, another grouping or one that can
raise, they stop and are judged just above it, since a row they drop
below it might have raised there. A filter that keeps nearly every row it sees
stops judging.

Predicate transfer, where the planner chose it, reads a chain's tables
first, each filtered by the keys of those read before it, and then runs
the joins as planned over the rows kept (D665). A table too large to
hold is read again with its filters. The rows and their order are the
plan's either way.

## 4.4 Kernels

The loops over vectors, a selection by a comparison, an exact sum, the
extremes, a gather, the unpacking of packed integers, are kernels behind
the `Kernels` contract (D354). Each has a portable body, written without
branches where a branch would be mispredicted, and that body is the
default of its method. A set of kernels that predates a method still
runs it.

The core keeps no unsafe code (R-SAFE-1), and the vector instructions of
a processor need it. So kernels on vector instructions live in a crate
of their own, which detects the processor's widest set as it starts and
runs only on a set the processor has (D460, D570). The server program
registers them with its databases, a setting sets them aside, and a
program that embeds Turborel runs the portable kernels unless it
registers others.

Every set of kernels is held to one contract, each primitive equal to a
plain loop over the same values at every length, with nulls and
selections, at the extremes of each type. The contract is written once
in the shared test support crate and run against each implementation
(R-TEST-10). A faster kernel that gives a different answer is a bug,
whatever it saves.

## 4.5 Morsels

A query that reads many rows runs on several threads by morsels, after
Leis, Boncz, Kemper and Neumann, "Morsel-Driven Parallelism" (2014)
(D290). Its tables are cut into small parts, and each part is taken by
whichever thread is free, so the work balances itself without a split
chosen ahead.

Each database has one pool of workers, shared by all its statements and
started through the thread manager (D55, D290). A statement offers its
part to the pool with one worker fewer than its degree, because its own
thread takes morsels too (D1246). Each claim takes the next morsel by
one atomic step. No statement waits for a worker. If every worker is
busy, the statement's thread does the work itself, so a full pool slows
a query without stopping it, and a part started inside a morsel cannot
wait on itself. Workers serve the statements a morsel at a time, so
several queries share them. A user's WORKER LIMIT bounds the workers
serving all its statements at once (D1486). A worker that finds the
user's share full takes no morsel of it, and the statement's thread
takes the rest.

```text
morsels   0   1   2   3   4   5  ...   each the next number taken
thread    S   W1  W2  S   W1  W2       S the statement's, W the pool's
results given back in number order
the operator ending the pipeline merges by partitions, in first-row order
```

No operator passes rows to another between threads. A morsel goes
through its whole pipeline on the thread that took it, and the operator
that ends the pipeline merges what each morsel made (D290). A pipeline
is the reads of tables, cut by the engine (D292) or an index range cut
at the inner keys of its tree (D297), with the filters, projections and
join probes over them. It ends in a grouping whose functions' states
merge (D293), DISTINCT, a sort (D294), window functions or a set
operation (D295), or a hash join's build (D292). There is no exchange
operator to plan or tune, which rules out a whole class of planning
mistakes, and NUMA placement too, since the core reads no topology of
the machine (D290).

Each morsel reads as the statement's transaction, in its snapshot and
with its own writes (D296). Results come back in morsel order, groups
numbered by their first row, sorted runs merged with ties to the
earlier, so rows come in the order the serial plan gives. A morsel that
fails stops later ones from starting, and the error raised is the first
in row order, after the rows before it. The degree, the morsel size and
the timing of threads never change a result. The one difference allowed
is the last bits of a floating sum merged from partial sums, which the
standard leaves to the implementation (D293).

Morsels are read by batch where every step of their pipeline reads by
batch, through the same functions as the serial stream, so a worker
costs a row what the statement's thread costs (D354). A pipeline whose
consumer is not itself parallel, such as an outer join's operand, is
read by batch too (D389).

Some work stays on the statement's thread (D291). A part of few rows
does, as a point query does, so it pays only for the planner's walk. So
does a part with an expression only the statement can evaluate, a
subquery or a sequence's next value, a grouping of so many groups that
its morsels would hardly shrink (D355), and a part whose engine cannot
cut its table. Data changes write on the statement's thread, though the
query choosing their rows may run in parallel (D299). They choose every
row before changing any, so they never see their own changes. Writing
from several threads would need undo, locks, constraint checks and
triggers to take one statement's work from many threads, for a gain only
on bulk changes.

On a member of a replica group a part may spread past its own node,
some of its morsels read on other members at the statement's snapshot,
their rows taken here as a morsel's own, so whoever reads the pipeline
reads them unchanged (D1511, D1514). A morsel a member does not give
back whole is read here (D1519). A node of one thread makes a part of
degree 1 only for its members, its one thread reading a share, when they
are worth their links by the same count with that one thread here, each
member weighed by the threads it stated as its link opened and the
members sharing the threads worth asking in order, the last a share
(D1511, D1518). So EXECUTOR.DEGREE of 1 reads serially only while no
member is asked. A nearest read its index searches in rounds is weighed
by the measured work of its lists, not its table's rows, and takes
threads here only as it spreads, as its parts measured slower than the
read alone on this node's threads (D1518).

A lateral derived table's query of no subquery and no routine is
planned once with a slot for each outer reference, and becomes a step
of its input's pipeline (D1605). Each worker runs it for each row of
its morsels with that row's values, under the statement's work areas
and stop, and the rows merge in morsel order as any step's do. Its part
is cut by its input's rows, a list of constants by their places, so a
member runs the same plan for the rows of the morsels it is given. The
list goes to members as the values it settles to here, a kept plan's
slots among them. A row whose probed value is null runs the subquery as
the serial plan does, here, as a null placed in a probe says nothing of
what the query's own comparison finds, and a member declines its morsel.

An index's build reads its table by morsels on the same pool, its
workers making the entries and, for most methods, writing them too
(D1520, D1565 to D1569, 6.12). A load that takes every entry before it
writes any runs the pieces of its passes on the pool, cut by its data
alone, so it builds the same index at any degree, but for an HNSW graph,
whose entries it links beside one another once its quantizer is trained
(D1569). A whole load cut at its sort loads ranges of its keys on the
pool, and a full-text index's adds beside writers are written a batch at
a time in pieces on it, so they too build the same index at any degree
(D1568).

Graph algorithms and path searches cut their work into morsels too.
They run them on threads of their own, scoped to the statement and
numbered by EXECUTOR.GRAPH_THREADS, not on the pool, and put results
back in morsel order (D145, D152).

## 4.6 Memory and spill

An operator that holds rows takes a grant of the database's memory
budget as it starts, up to MEMORY.WORK_BYTES (D298). How the grants share
the budget is told in 10.3. Grants shrink as more sessions run, and
half of what the standing reservations leave stays for spill areas, so
an operator past its grant always finds room to spill (D683).

Past its grant an operator spills. Spilling keeps the orders the planner
relies on. A sort writes stable runs and merges them by a tree of
losers (D38, D364). A hash join is partitioned by its keys' hash, Grace
style, and grouping, DISTINCT, EXCEPT and INTERSECT partition likewise,
again and again up to a setting's depth, then keep keys in a spill table
or make a partition in passes (D38). A grouping read by batch may write
partly made groups rather than their rows, if every set function can
write its state.

Where the bytes go is the `Spill` contract (D38). An area makes tables of
byte keys and runs of byte records. The built-in one keeps an area in a
temporary pager file behind a buffer pool of its own, so spilling reuses
the storage foundation. Keys are written so that two are the same bytes
exactly when the operator would find them equal. Spill files live under
the database's directory, are cleared at open, are never made durable,
and pass through the database's encodings while it encrypts anything
(D48). A large object in a spilled row is named, not copied (D79).

Rows held outside operators, a cursor's, the rows a change chose, the
checks of its constraints, are held to the same limit and then written
to a list that spills (D38). A spilled operator's passes look for
cancellation as they read back (D44).

A part run in parallel holds one grant for all its threads (D296). A
sort or a window past it spills its runs or partitions. A grouping or a
hash join's build that would pass it gives way to the plan run on one
thread, as soon as its first morsels show it would, and that plan
spills, reading its rows again in the same snapshot. A grant changes
speed, never results (D298).

## 4.7 Row and column tables at run time

Both built-in engines run through the same operators. They differ in what
their scans decode, skip, cut and count.

- Both read by batch. A row table's records, and a column table's tree,
  are decoded straight into vectors under the leaf's latch, no row made
  (D350). A column table's frozen chunks are decoded straight into the
  vectors' shapes (D352, D354).
- A column table's scan judges the conjuncts of their own columns first,
  then decodes the others only at the rows kept (D360), and asks a join's
  filter keys before decoding the rest (D1294).
- A row table is cut into morsels at row ids, a column table at the
  starts of its groups (D292).
- A column table kept in an order gives its rows in it, and a top-N
  tells its scan the bound of its first key, so groups past it are not
  read (D379, D1241).
- A bare count is summed from the row store's settled zones or the
  column store's directory, and MIN and MAX come from groups' summaries
  (D351, D1181).
- A frozen row fetched by id reads a page per column (D31).

A plug-in engine's table gets the defaults of the `TableStorage`
contract. Its batches are its rows gathered, it cannot be cut, so its
parts stay serial, and nothing is skipped. It runs correctly, and as
fast as it chooses to tell the executor how.

## 4.8 Short paths

A kept plan that probes a whole unique key runs as one read of its index
and table, with none of the executor's operators (D752). It records its
read and counts its entries as the index scan would, so its rows,
errors and conflicts are the plan's.

A routine's body, a trigger's action or a control statement run directly
is bound once into a program, run by one interpreter from two places
(D76). The session runs procedures and triggers, each statement under
its own mark so a failure undoes it alone (7.11). The executor runs a
function that changes nothing inside the query that invokes it. A
procedure body kept between calls is compiled at its first call to a
tree of code, whose point reads and changes go straight to their tables
(D841).

EXPLAIN ANALYZE wraps each operator in a counter that only an analyzed
plan holds, counting a batch as one pull and each thread once, so a plan
run to be shown pays for counting and a plan run to be used does not
(D376, D378). It shows what an operator spilled and the batches it gave
(D620, D621).

A running statement's progress is counted by the threads doing its
work, and a plan run to be used pays for it only at each batch (D2641,
D2642). A plan made holds no count. The statement about to run it gives
each scan, index scan, index join and sort a count of its own, by a
walk in the order that numbers the plan's nodes for its identifier
(D2545), which hashes a plan its meter did not in the same walk. The
counts are held in the statement's one list, so a node allocates none,
and a part cloned for its threads shares its node's count. A
thread gathers its rows in a local and adds them to its own stripe of
the count once a batch, and a reader sums the stripes with no lock
(D2640). A parallel scan's pipeline holds its scan's count in each
branch, so every morsel adds what it reads. A point read of a kept plan runs no operators and counts
nothing. An index's build and a load are counted alone (D2643, D2644),
and a member reading morsels of a spread part tells its rows read with
each morsel's counts (D2645). The session holds the counts weakly and
lists them only while the statement's own hold on them is held, so a
statement that ends takes its progress with it, though a spread part's
feeder holds a count a moment longer (D4215).

In a database whose tables span ranges, whether a read reaches other
ranges is judged of its table and the keys it reads (`exec/reach.rs`,
D3774). A table that spans none, and a read of keys the node's own range
holds, take every path above. A read that reaches other ranges takes
the same paths made aware of them. A scan sends its pieces to the other
ranges, its filter and runtime filters with them (`exec/spanned.rs`,
`exec/batch/spanned.rs`), an index join sends the keys of a batch of
outer rows to each range at once (`exec/join/indexed/spanned.rs`), and
a parallel scan reads the other ranges' rows as more morsels
(`exec/parallel/spanned.rs`). Chapter 14 tells the links they travel.

## See also

- Decisions D3, D15, D31, D38, D44, D48, D55, D67, D76, D78,
  D79, D104, D145, D152, D290 to D299, D350 to D352, D354, D355,
  D360 to D362, D364, D369, D376, D378, D379, D389, D460, D570, D600,
  D620, D621, D665, D683, D699, D752, D841, D1072, D1181, D1241, D1246,
  D1267, D1294, D1486, D1520, D1565 to D1569, D2545, D2640 to D2645,
  D3774 and D4215, and the rules R-CF-6, R-ERR-1, R-SAFE-1 and R-TEST-10.
- The contracts `TableStorage`, `Spill` and `Kernels`.
- The modules `src/exec`, `src/spill`, `src/kernels`, `src/threads`,
  `src/storage` and `simd/`.
- Settings in the Operator's Guide for the EXECUTOR, MEMORY and SPILL
  settings, and EXPLAIN in the SQL Reference Manual for what a plan
  shows.
- Chapter 2 for the rules of errors and memory, chapter 3 for the plan,
  chapter 6 for the engines' scans, 9.4 for the pager a spill area uses,
  10.2 for the pool of workers and 10.3 for the budget.

Previous, [From Text to Plan](03-statements.md). Next, [The Catalog](05-catalog.md).
