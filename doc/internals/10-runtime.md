# 10. Threads, Memory and Time

Some services are used by every layer of Turborel and owned by none of
them. This chapter covers how threads start and background work runs,
how memory is bounded, what the database takes as time, how it reports
what it does, how a running statement is stopped, and what a panic in a
plug-in leaves behind.

## 10.1 Threads and jobs

Threads start only in a short list of places (D55, R-SAFE-5). The
database's own start through its thread manager, and the rest are the
graph algorithms' scoped workers, the server's runtime, and the threads
of the command-line client and of the plug-in SDK. Threads
started ad hoc are invisible to operators, outlive their purpose,
swallow errors and make tests depend on timing. A check in the build
reads every production source for anything that starts a thread, scoped
threads included, and refuses it outside that list (D972). Each thread
is named by its kind, as `turborel-<kind>` for the jobs, the workers and
the server, with a number where there are several, so an operator's
tools tell them apart.

Every thread starts from one builder, which gives it one stack (D1472).
A statement is bound, planned and run by recursion over its tree, each
recursion bounded by a limit, so the deepest statement the limits allow
needs a stack that can be measured. The stack is set at twice the most
measured on each platform, and the server's runtime gives it to
the threads statements run on. A thread of a default size would make
whether a valid statement fits depend on where it runs and on the
environment.

Background work is a job, a function of the database that something asks
for as it comes due (D55). Checkpoints, maintenance, the log's syncs,
read-ahead, the sweep that writes old pages in new formats and the
archive are all jobs, and a plug-in adds its own through the
`BackgroundJob` contract. JOBS.POLICY decides how jobs run.

```text
asked for            a session, the buffer pool, a plug-in's thread
     |
job marked due
     +-- AUTOMATIC   on a thread of its own, started the first time
     +-- MANUAL      when the program runs what is due
     +-- PAUSED      kept until the policy changes
```

Under MANUAL the program, or a test, runs every due job on its own
thread, so no test waits on a timer. A job's run says when to run again,
at once, after a while, or when asked. A failure is told as an event, and
a panic is caught, counted and told, and the thread goes on (D40, D55).

A part below the database that knows no database asks for a job through
a handle that holds the database weakly. The buffer pool asks for
read-ahead this way. A job's own thread also holds its database weakly
between runs. So no background thread keeps a database open, and the
program's last handle dropped closes it. As a database closes, its jobs'
threads are stopped and joined before its files and lock are released
(D55).

Work that must not run twice at once takes a turn. A turn refuses the
thread that already holds it, so a plug-in that calls back into the
database inside such work fails at once instead of waiting for itself
(R-ERR-4). A turn may also be held shared, as an export holds the
checkpoints' turn for its whole life (D57).

INFORMATION_SCHEMA.JOBS shows the database's owner each job, its state,
whether a thread of its own runs it, how often it ran and panicked, and
its last error.

## 10.2 Workers for statements

A statement starts no threads. Each database has one pool of workers,
shared by all its statements and sized by EXECUTOR.WORKERS (D290). A
part of a plan run in parallel offers its morsels to the pool, and the
statement's own thread takes morsels too (Leis, Boncz, Kemper and
Neumann 2014). A part therefore never waits for a free worker, and a full
pool slows a query without stopping it (D1246). A user's WORKER LIMIT is a
share of the pool for all its statements, a count alone on its cache
lines, which slows them and never refuses one (D1486). The pool knows nothing of
sockets or memory nodes, because the core reads no system's topology
(D3). EXECUTOR.WORKERS of 0 means the processors the process may run
on. They are counted as the database starts and again as any setting
changes or a program asks, as `turboreld` does on SIGHUP, never as a
statement is planned (D405). On Linux the count is the processors the
process's threads allowed more than one may run on, or those it started
on if every thread is held to one, within its control group's cpuset
and quota, whatever thread asks, since a session's thread or the first
may be held to fewer (D682, D2520, D3070). A setting a
program names, as the server names SERVER.WORKERS, has a default that
follows the count (`threads/processors.rs`). The rest is told in 4.5.

A few kinds of work are scoped to the call that needs them, the graph
algorithms and parallel path search among them. Their threads are named,
joined before the call returns, and look for a cancel as they take each
morsel. The readers of a plug-in process's pipes are never joined, so
a pipe a plug-in's child holds open never holds up the database, and a
worker numbered past a pool made smaller ends on its own. Neither holds
anything of a database.

A query's part spread over its replica group has a thread on the asking
node for each member it feeds, which ends as that member's link does and
is never joined. A member serving a part runs its morsels on a thread
scoped to the part and joined as the part ends, while the thread of the
link hears what the asker says (D1514).

## 10.3 The memory budget

Each database has one memory budget, MEMORY.BUDGET_BYTES (D38). Its
caches, operators' grants and spill areas reserve shares of it, and a
reservation that would pass it is refused, as is a page wanted from a
pool with every frame held. A server must bound its memory, and one
budget over every cache bounds it without tying plug-ins to one page
cache. Plug-ins are given the budget as they are registered, so their
caches draw on the same limit. INFORMATION_SCHEMA.MEMORY_RESERVATIONS
shows the owner what holds each share.

The data file's buffer pool and the undo store of older row versions hold
standing reservations while the database is open (D746). Operators'
grants share half of what those leave, and the other half stays for
spill areas (D683, D298). Each grant takes half of the grants' share
still free, so all of them together never pass it however many sessions
run.

```text
budget
  standing     buffer pools, the undo store's kept batches
  what they leave   half for grants      half for spill areas and others
  one operator      its grant -> past it, a spill area of its own (4.6)
```

The planner costs a plan at the grant a statement running alone would
get, so a plan depends on the settings and not on its neighbors (D1159).
Beside other statements an operator may then spill more than its plan
costs. The budget changes how fast a statement runs, never its
result or its plan.

Undo is never refused by the budget (D19, D38). A refused undo would
leave a table half undone, which no transaction produced. While a thread
undoes a statement or a transaction, what it reserves may pass the limit
until it gives the memory back.

The budget is an account of reservations, not a count of every byte. An
operator too small for a grant, and the rows a cursor reads ahead, hold
small areas of their own that take no grant (D298). Plans and
definitions lie outside it, and a server bounds each connection's memory
by settings of its own (D233). The core installs no allocator of its
own, so it could not count at the allocator if it wanted to.

The budget follows the memory limit its program gives it (D2960). A
`LimitSource` gives the limit, and the job `turborel-memory` reads it
again each second while one is followed. The server gives the
machine's, the least of its container's limit and its physical memory,
and a source of several bounds tells which one bounds it at each read, so one
program fits a small virtual machine and a large host alike (D3700). The
node setting MEMORY.LIMIT_BYTES stands over it. Under a limit the defaults
of the budget, the buffer pool, a store's cache, an operator's work area
and the system's cache the planner prices are shares of it, the pool
derived from the budget so the budget always admits it, and a value set
is held to them (D2961, D3701). The quarter left is the process's
own, its threads, its connections and what the allocator keeps, which
the budget does not count. A library follows nothing until its program
asks, so a test's sizes stay its own. Those defaults are in no image nor
log, so a database opened again in place takes them anew from the limit
its budget follows, and its pool keeps its share (D3460).

A raised limit grows the pool in place (D2521). A lowered one would
refuse a statement under way memory it had a moment before, so the
budget keeps its limit before as a grace until every transaction open as
it fell has ended (D2962). A fall with none open keeps none (D3326). The
grace stands for every reservation until the new limit's settings are
applied, a budget that falls takes its limit only once the pools have
shrunk and given back their share, and changes of the limit take turns,
so a statement begun meanwhile is never refused for what the pools are
about to give back (D3480). The pools let their clean frames past the new
bound go at once, a checkpoint writes the dirty ones back, and the
source gives the memory freed back to the system. A work area granted
after the fall takes its share of the lower budget, so the fall moves a
statement's speed, never its result. SERVER shows the limit, its source
and the sizes held to it (D2963). A server divides one limit equally
among the databases it serves, each with a budget of its own (D2965).

A server's connections are a class of their own in the budget (D3910).
Each is charged a floor, what it holds however little it does, as it
logs in, and stands as a pool does. The copies of pages its thread
keeps are elastic. The work grants share half of what the standing
reservations leave, and every thread may keep as many copies as are free
of the other half. The copies of a database's connections are one
reservation, sized again as each comes and goes. The pool keeps the
share of itself the budget keeps once the most each connection may hold
is taken off, down to a work area's sixteenth of the budget, so a login
whose floor does not fit takes the copies' room and then the pool's.
Only a floor that fits after both is refused.

The pool yields to the system's cache too (D3912). Under a limit read of
the control group or the machine, the job that follows the limit reads
the group's pressure stall each second and steps what the pool yields
against a target, as a feedback controller sizes a group's memory by
its stall. The yield is no reservation, so nothing is refused for it,
and a pool attached or resized is held beside it.

## 10.4 The program's allocator

Which allocator serves the process is the program's choice, not the
core's (D765). The server program allocates through jemalloc wherever it
builds, through a crate of Turborel's own over jemalloc's released source
kept in the tree, so nothing the build needs can be withdrawn by another
party. Analytical work allocates and frees many buffers from many
threads, and an allocator that serves each thread from its own caches
hands what a thread frees to its next request with no lock. An operator
may build the program on the system's allocator instead. The library
crates set none and leave the choice to whoever links them.

jemalloc keeps the pages a free leaves for reuse and gives them back as
they decay, over a second, by one thread of its own serving every arena,
so they leave even while nothing allocates and few threads wake under a
quota (D765, D3910). The crate's `purge` asks every arena to give them
back at once, which the server does as its limit falls (D2964).

That crate is one of three allowed unsafe code, each block one call of
jemalloc (R-SAFE-1). An allocator only makes allocation cheaper, and the
core cuts its own allocations in the paths that make them, which every
build gains (D765).

## 10.5 Time

Turborel keeps three kinds of time apart.

| Time | Orders or measures | Comes from |
|---|---|---|
| logical | transactions and versions | counters that never go back |
| the clock | datetimes, a commit's wall time | the `Clock` contract |
| monotonic | timeouts and waits | the process's steady clock |

Transaction ids and commit timestamps come from counters, never the wall
clock (D29). A clock can be set back, and an order of commits must never
follow it.

The clock is a contract, the system's by default (D54). It gives
CURRENT_DATE, CURRENT_TIME and CURRENT_TIMESTAMP, read once at the start
of a statement so every one of them in it is the same instant. It also
gives each commit its wall time, by which a recovery to a point in time
finds its target (D164). Results must not depend on the machine, and
tests give a clock that stands still. A host plug-in's clock is never
called inside a commit. A job asks the program its time from time to
time and keeps the largest answer, which commits read, so that time
never goes back (D247).

Timeouts and waits use the process's steady clock instead. A clock that
stands still does not stop a statement's timeout, and a clock set back
does not stretch one.

## 10.6 Diagnostics

The database reports what it does as typed events to a sink, a
`Diagnostics` plug-in, and by default drops them (D40). Operators and
the programs that embed Turborel want events a program can route and
filter, not text to parse.
DIAGNOSTICS.LEVEL drops the less severe events before any sink sees them.

An event tells of the database's life, its checkpoints, settings and
plug-ins, the threads of its jobs, failures beyond a statement's own
making, and statements slower than DIAGNOSTICS.SLOW_STATEMENT_MS. A
server tells its own through the database it serves. A failure of a
statement's own SQL belongs to its client and is no event. What is
counted stays in counters and is read when wanted.

A statement's own counts are kept where its work is (D2540). Each thread
counts the bytes it reads and writes through the file manager and the
pages it finds in a pool or has read in, in cells of its own that no
other thread writes (D2541). A statement reads them as each span of its
work begins and ends, so a cursor fetched on several threads is counted
on each, and a parallel part hands its workers' counts to the thread
that reads its results. The thread's CPU time is read from the
scheduler's own count for about one statement a second of a session,
since each read is a system call and the kernel's formatting (D2542).
That statement reads it in the first spans of its work alone, and the
CPU of a cursor's later fetches is scaled from theirs by their time
(D2901).
A random countdown of statements chooses which, its mean from the
session's rate averaged over a window, so the time read,
scaled to every call, estimates the statement's CPU without bias
(D2546, D2547). A new session draws its first countdown from the mean
the database last learnt, so many short sessions read the clock about
as rarely as a long one (D2892). A session times its waits for locks and
for the log's sync as it wakes, and a server tells it how long its
request waited for a worker (D2543). The tally keeps each statement's
calls in fixed buckets of latency, and the identifier of its plan, a
hash of the plan's shape (D2544, D2545).
A database's CPU is summed from its own threads, each worker of its
pool, each background worker and each connection's home in a server,
not from its statements. A thread that runs a request apart from a
home, checks a login, or serves a part spread to it is counted while it
does. Each registers as it starts and reads the scheduler's count of
itself only when the database's CPU is read, so a statement pays
nothing for it, and a thread that ends leaves its time behind (D3570).
The count is read of a file the thread holds open, or of the system's
clock of the thread where a program registers one, as a server does,
which holds no file and costs one call (D3709).
A member tells the CPU each morsel of a spread part took on it with the
morsel's counts, and the asking node adds it as it takes the morsel's
rows, so the asker's count holds its spread work too (D3579).

Events carry no wall-clock time, since the sink stamps them as it takes
them. They carry no row data except a slow statement's text, and not
that while anything is encrypted (D56). Anything that could flood is
told at a bounded rate, with a count. No lock is held while a sink runs,
and a sink never calls back into the database (R-ERR-4). A plug-in's
sink only queues, and a thread of its own hands events to its process in
batches, so no event waits on a process (D222).

## 10.7 Cancellation

A running statement can be canceled from any other thread, through a
handle its session gives (D44). A server needs to stop a statement its
client gave up on without ending the session, and never stop the wrong
one. So each call into a session and each fetch of a cursor opens a
window with a generation of its own, and a cancel marks only the
generation running then.

```text
window 7 opens    a statement runs
cancel            marks generation 7
window 7 closes   the statement fails, its changes undone
window 8 opens    the next statement runs, untouched
```

A statement looks for a cancel as it reads rows or batches, as an
operator reads back what it spilled, as a parallel worker takes a
morsel, and while it waits for a lock. A canceled statement fails, is
undone as any failed statement is, and its transaction goes on (D44).
STATEMENT.TIMEOUT_MS cancels one that runs too long.

The same handle carries what else a statement must reach from whichever
thread pulls its rows, such as the warnings it raises and what a server
sends back with its reply.

## 10.8 What a panic leaves

Production code does not panic (R-ERR-1), so a lock poisoned by a panic
means a plug-in panicked while the database held it. Taking such a lock
is an SQL error, never an unwrap, so the database refuses to go on with
state it cannot trust (R-ERR-4). The locks of built-in parts that run no
plug-in code while held cannot be poisoned that way.

No lock or borrow is held across a call into a plug-in, or into anything
that may take it again (R-ERR-4). The turns of 10.1, the sinks of 10.6
and the pool's calls into its eviction policy all keep that rule.

## See also

- Decisions D3, D19, D29, D38, D40, D44, D54, D55, D56, D57, D164, D222,
  D233, D247, D290, D298, D683, D746, D765, D972, D1159, D1246, D1472,
  D1486, D2960, D2961, D2962, D2963, D2964, D2965, D3460, D3700,
  D3701, D3709 and D3910, and
  rules R-ERR-1, R-ERR-4, R-SAFE-1 and R-SAFE-5, in RULES.md.
- The contracts `BackgroundJob`, `Clock`, `Diagnostics`, `LimitSource`, `Spill` and `ThreadClock`.
- The modules `src/threads`, `src/memory`, `src/clock`,
  `src/diagnostics`, `src/db`, `src/txn`, `jemalloc/` and `turboreld/`.
- Settings and Diagnostics in the Operator's Guide, for JOBS.POLICY, the
  memory settings and the events as an operator sees them.
- Chapter 2 for the rules of memory, threads and time, 4.5 and 4.6 for
  parallel execution and spilling, 9.3 and 9.7 for the file manager and
  the buffer pool.

Previous, [The Storage Foundation](09-storage.md). Next, [The Server](11-server.md).
