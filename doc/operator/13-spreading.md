# Spreading Queries *(extension)*

[Contents](README.md)

## Parts on other members

Every member of a replica group holds the whole database
([Replication](09-replication.md)). A query reading many rows runs its
parts on several threads, each reading its tables in morsels
([Parallel queries](04-settings.md#parallel-queries)). On a member of a
group, such a part may have some of its morsels read on the other
members as well. Each member reads its own copy of the tables at the
query's snapshot and sends back the rows its morsels give. The operator
the part ends in, a grouping, a sort, window functions or a set
operation, runs on the member the query runs on, over every morsel's
rows. So the query's rows are those it gives read on one member alone.

A session asks it by EXECUTOR.SPREAD_MEMBERS, the most other members a
part spreads to. It is 0 by default, and every part then stays on its
own member. EXECUTOR.SPREAD_WORKERS is the threads each member is asked
to give a part. At 0, its default, each member is asked for the threads
it stated as its link to the others opened, its own EXECUTOR.WORKERS
then, so a small member spreading to large ones uses all their threads.
A member of an older build states none and is asked for as many as the
part has on its own member. A change of EXECUTOR.WORKERS on a member is
stated on its next link. A member gives no more than its own
EXECUTOR.WORKERS ([Appendix C](../appendix/c-settings.md)). The examples here ask each member
for two threads, so the plans they show are the same on any machine.

A query on the primary and one on a backup spread alike. A change, and
the rows it reads to change, stays on the primary.

## Which parts spread

The planner spreads a part only where its rows are worth sending. A
morsel read on another member costs that member what it costs here, and
costs this member the decoding of the rows it sends back. A part whose
filters keep a fraction of what it reads spreads over at most as many
members as that fraction leaves this member's threads time to decode,
each member counted by the threads it gives, and never more than
SPREAD_MEMBERS. Members are taken in order, each asked for as many of
the threads the part can use as it gives, so the last one asked may give
only some of its threads, and a large member is never left out for
having more threads than the part can use. Each morsel a member gives back
also costs the round trips of its link, EXECUTOR.SPREAD_MORSEL_COST
rows read, a part's opening twenty times that, so a part whose morsels
read little, as a scan its zone maps cut short, keeps them here. The
default fits hosts of one network. A slower network asks more, and zero
counts none. A part that
keeps every row it reads gains nothing and is not spread. Nor is a part
whose threads here read less than a part costs to open on its members,
nor a part of no more morsels than
its own threads take, a part reading a temporary table, which no other
member holds, nor a hash join built in passes. A part is spread over
the members whose links are up as it runs, so a plan kept while a
member is down spreads once the member is back.

A member of one thread, as one whose EXECUTOR.DEGREE is 1, makes no part
for its own threads, but it still spreads a part its members are worth
by the same count, its one thread reading a share of the morsels. EXPLAIN
then shows `Parallel  (degree=1, spread over up to 2 members)`. So
EXECUTOR.DEGREE of 1 reads serially only while SPREAD_MEMBERS is 0, and
a session that sets DEGREE to 1 to read serially leaves SPREAD_MEMBERS
at 0.

A part calling JSON_EXISTS, JSON_VALUE, JSON_QUERY, XMLEXISTS or
XMLQUERY carries each call as it was written, with the asking
session's time zone and current time and the namespaces in scope, and
the member makes the call again of them, so it gives what it gives on
the query's own member. A part whose XML query is statically typed,
validates, imports a schema or a module, or is read beside an XQuery
function a user registered stays on the query's own member.

## What a member reads

A part carries its query's snapshot. A member reads it only once it has
applied the group's log through the last commit the snapshot sees. A
backup behind waits, at most a heartbeat and a tick of
REPLICATION.TICK_MS, and declines the part if it is still behind. A
member also declines a part whose snapshot is older than what its
collection of old versions has kept. A part declined is read on the
query's own member, and the query never waits longer than that for it. A
part ranking by a full-text index, by RANK, carries the statistics its
query read of the index, so a member that has applied more of the log
ranks each row as the query's own member does.

## Security

A part travels on a connection to the member's REPLICATION.LISTEN,
made and secured as the replication links are, by mutual TLS, so only
members whose certificates REPLICATION.CA verifies ask parts of each
other or serve them.

A member reads a part as the session that asked it, its authorization
identifier and its current role, never as the member's own owner. It
checks in its own catalog that they hold SELECT on every table the part
reads, and declines the part otherwise. A session that reads a table
through a view only, without SELECT on the table, so has its parts read
on its own member.

## Indexes

A part that reads through an index is cut into morsels by the index's
method, and a member cuts its own copy of the index where the query's
member cut. Each method cuts in an order every copy shares, whatever
shape its own copy has grown to. A B-link index is cut at its keys, and
a hash index at its keys' hashes. An R-tree is cut in stripes by the
centre of each entry's box, a full-text index at the rows its documents
are of, a json index at its documents, and an XML index at its rows.
The graph methods are cut at
their keys or rows. A nearest read is cut too. An inverted index cuts
its search at rows, and each morsel gives its own nearest rows, which
the query's member puts in order, so a query asking the nearest 10
reads each morsel's best 10. An IVF index cuts its search at its
lists, nearest centroid first. Its lists are the same on every member,
as the primary logs the centroids it trains and the other members place
their rows by them, so a member cutting where it is told searches the
same lists. A search within a distance is cut into runs of the lists it
probes. A search of the nearest rows goes in rounds, each morsel one
list giving its nearest rows and how many its filter took. The first
round is the lists the index probes. While a filter turning rows away
would have the index alone read further, the next round reads as many
lists again, until the query's member finds where the index alone
stops, so the rows are those the index alone gives. A filter refusing
many rows so still spreads over the members. Morsels finding fewer rows
than the query asks have the whole read made again on the query's own
member, as the index alone would widen then. EXPLAIN shows such a read
cut by lists in rounds, and EXPLAIN ANALYZE how many rounds it took.
Such a read is spread only where the entries its lists hold, and the
rows a filter has it fetch, outweigh what each round costs to start and
its links, so a short read stays on one thread of the query's
member. On a node's own threads alone its parts never gained, so it is
not cut there unless it spreads.
An HNSW or DiskANN index's search has no piece a member could walk alone, so every morsel
walks the whole graph as the read alone does, once on each member, and
keeps of the candidates its share, cut by the rows they are of. EXPLAIN
says it is cut by rows after the whole walk. A member walks a part only
if its graph is the one the query's member cut, which it knows by the
sequence of the last change its graph took and by the graph's
fingerprint, and declines the part otherwise, so the query's member
reads it. The members share only the fetching and measuring of the
candidates, so such a read spreads by cost only where its walk gives
many candidates to measure again, as a DiskANN index re-ranking its
list does. An HNSW index of no quantizer, whose walk gives the rows
asked, is read on the query's own member. A hybrid index is cut as its
parts are.
A nearest read of a score of words stays on the query's own member.
A lateral derived table is cut by the rows before it, and each member
runs its query whole, an index's probe or a nearest read, for the rows
of its morsels, so a batch of query vectors spreads by query
([Lateral derived tables](../sql/06-queries.md#lateral-derived-tables)).
A morsel with a row whose probed value is null is read on the query's
own member.

A read of a probe its method never cuts, as a function's call through a
B-link index or a path compared with no value through XML_VALUE, is
planned whole, in no part, and read on the query's own member.

EXPLAIN names each index a part reads and how it is cut. Here a part
reads the 200 rows of sensor 3 through an index of a table READINGS of
20,000 rows, cut by their keys and rows, in morsels of 4 rows on two
threads.

```sql
CREATE TABLE READINGS (ID INTEGER PRIMARY KEY, SENSOR INTEGER NOT NULL, READING INTEGER NOT NULL);
INSERT INTO READINGS
    WITH RECURSIVE N (I) AS (VALUES (CAST(0 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 19999)
    SELECT I, MOD(I, 100), MOD(I * 7, 101) FROM N;
COMMIT;
CREATE INDEX READINGS_SENSOR ON READINGS (SENSOR);
SET EXECUTOR.DEGREE = 2;
SET EXECUTOR.MORSEL_ROWS = 4;
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
SET EXECUTOR.SPREAD_MEMBERS = 2;
SET EXECUTOR.SPREAD_WORKERS = 2;
SET EXECUTOR.SPREAD_MORSEL_COST = 0;
EXPLAIN SELECT COUNT(*), SUM(READING) FROM READINGS WHERE SENSOR = 3 AND READING < 50;
```

```
OK
OK
OK
OK
OK
OK
OK
OK
OK
OK
 PLAN
--------------------------------------------------------------
 -- bound:
 Project COUNT(*), SUM(READINGS.READING)
   Aggregate group by [] computing [COUNT(*), SUM(READINGS.READING)]
     Filter READINGS.SENSOR = 3 AND READINGS.READING < 50
       Scan OWNER.READINGS
 -- rules: none
 -- optimized:
 Project COUNT(*), SUM(READINGS.READING)
   Aggregate group by [] computing [COUNT(*), SUM(READINGS.READING)]
     Filter READINGS.SENSOR = 3 AND READINGS.READING < 50
       Scan OWNER.READINGS
 -- physical:
 Project COUNT(*), SUM(READINGS.READING)
   Parallel  (degree=2, cut by keys of READINGS_SENSOR, spread over up to 2 members)
     Aggregate group by [] computing [COUNT(*), SUM(READINGS.READING)]
       Filter READINGS.READING < 50  (est. rows=99)
         IndexScan OWNER.READINGS using READINGS_SENSOR [btree]: READINGS.SENSOR = 3  (est. rows=198, cost=1714.8)
 -- plan id: 3afb4f33355db78e
(18 rows)
```

## A member lost

A member stopped, cut off from the group or failing mid part loses
nothing of a query. A morsel's rows are taken only once the member has
sent them whole, and every morsel a member has not given back is read
on the query's own member in its place. A member that sends nothing for
a view timeout is given up as lost, as a backup gives up a primary. An
error a morsel's rows raise is raised by the query as it would be read
alone. So a query gives the same rows, or the same error, whatever the
members do, and only takes longer.

## Watching it

EXPLAIN shows a part that may spread, and over how many members at most.
EXPLAIN ANALYZE notes of the operator ending it `morsels on members`, the
morsels the members gave, and `rerun here`, those placed on a member and
read on the query's own instead. A nearest read searched in rounds notes
`rounds`, how many it took
([EXPLAIN](../sql/statements/explain.md)).
While the query runs, INFORMATION_SCHEMA.STATEMENT_PROGRESS shows the
rows the part's scan has read, a row for the query's own member and one
for each member that read some of its morsels, as each member tells
with each morsel it gives
([Monitoring](11-monitoring.md#how-far-a-statement-has-gone)).

A part spread over the two other members of a group of three, its
morsels of 256 rows read on two threads, over a table ORDERS of 2,000
rows, too few to spread unless the links are counted as costing
nothing:

```sql
SET EXECUTOR.DEGREE = 2;
SET EXECUTOR.MORSEL_ROWS = 256;
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
SET EXECUTOR.SPREAD_MEMBERS = 2;
SET EXECUTOR.SPREAD_WORKERS = 2;
SET EXECUTOR.SPREAD_MORSEL_COST = 0;
EXPLAIN SELECT REGION, SUM(AMOUNT) FROM ORDERS WHERE AMOUNT < 50 GROUP BY REGION;
```

```
OK
OK
OK
OK
OK
OK
 PLAN
--------------------------------------------------------------
 -- bound:
 Project ORDERS.REGION, SUM(ORDERS.AMOUNT)
   Aggregate group by [ORDERS.REGION] computing [SUM(ORDERS.AMOUNT)]
     Filter ORDERS.AMOUNT < 50
       Scan OWNER.ORDERS
 -- rules: none
 -- optimized:
 Project ORDERS.REGION, SUM(ORDERS.AMOUNT)
   Aggregate group by [ORDERS.REGION] computing [SUM(ORDERS.AMOUNT)]
     Filter ORDERS.AMOUNT < 50
       Scan OWNER.ORDERS
 -- physical:
 Project ORDERS.REGION, SUM(ORDERS.AMOUNT)
   Parallel  (degree=2, spread over up to 2 members)
     Aggregate group by [ORDERS.REGION] computing [SUM(ORDERS.AMOUNT)]
       Filter ORDERS.AMOUNT < 50  (est. rows=204)
         SeqScan OWNER.ORDERS  (rows=2000, cost=1866.7)
 -- plan id: a965e8618cd70987
(18 rows)
```

## See also

- [Replication](09-replication.md)
- [Settings](04-settings.md)
- [EXPLAIN](../sql/statements/explain.md)
- [Appendix C: Settings](../appendix/c-settings.md)
