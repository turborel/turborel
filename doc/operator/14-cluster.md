# The Cluster *(extension)*

[Contents](README.md)

## Three kinds of node

A cluster spreads a database's work over three kinds of node, each a
`turboreld` started with its own settings.

| Node | Holds | How many |
|---|---|---|
| Log node | every range's log, each a replica group of the log nodes | three or five, an odd number |
| Page node | the pages of the ranges it is given, in a store | one for each range, one keeping many |
| Compute node | nothing of its own; it writes one range and serves its clients | one writing each range |
| Follower | nothing of its own; it serves one range's reads | any number for each range, or none |

A range is a database of its own. A cluster of one range is one
database whose log is on the log nodes and whose pages are on a page
node, written by one compute node. A cluster of many ranges is many such
databases, each written by its own compute node, so writes to different
ranges go to different machines. A transaction over several ranges is
run by its client ([Transactions over ranges](#transactions-over-ranges)).

A compute node keeps no file. Started, it reads its range's newest
checkpoint from the page node a page at a time, as the database needs
it, and the records after it from the log nodes. So a compute node is
started on any machine, stopped, or replaced, and no data is copied for
it.

## Settings

Each node is told what it is by node settings, read as it starts and
never kept, given on its command line by `--set` or in its
configuration file ([Running the Server](02-turboreld.md)).

| Setting | Of | What it says |
|---|---|---|
| CLUSTER.ROLE | every node | LOG, PAGES, COMPUTE or FOLLOWER; NONE, the default, is a database of its own |
| CLUSTER.LOG_NODES | every node | the log nodes, each its number, =, and the host and port it takes links at, by commas |
| CLUSTER.PAGE_NODES | compute nodes and followers | the page nodes' hosts and ports, by commas |
| CLUSTER.NODE | log nodes | its number in CLUSTER.LOG_NODES |
| CLUSTER.LISTEN | log and page nodes | the host and port it takes links at, at every address a name gives; empty, a log node's own in CLUSTER.LOG_NODES |
| CLUSTER.RANGES | page and compute nodes and followers | the ranges a page node keeps, by commas, taken while it runs; or the one range a compute node writes or a follower serves |
| CLUSTER.DROP_RANGES | page nodes | the ranges a page node drops, by commas, taken while it runs |
| CLUSTER.SEED_BACKUP | page nodes | the backup target whose newest backup a range made new is restored from; empty, the default, a range is made empty |
| CLUSTER.SEED_ARCHIVE | page nodes | the archive a range made new is recovered through past its backup, to its end; empty, the backup alone |
| CLUSTER.ADDRESS | compute nodes | the host and port its clients reach it at, which the log nodes tell a client asking for the range's writer |
| CLUSTER.LOG_WAIT_MS | compute and log nodes and followers | how long a compute node waits for most log nodes before a commit fails in doubt, ten seconds by default; a log node holds a sync half its own |
| CLUSTER.KEEP_SECONDS | page nodes | how long each checkpoint is kept, a day by default |
| CLUSTER.STORE | page nodes | the backup target its ranges' pages are kept in, named as a backup's is; empty, the directory `cluster/store` in its own |

The links between nodes are secured as a replica group's members are,
by mutual TLS, with REPLICATION.CA, REPLICATION.TLS_CERTIFICATE and
REPLICATION.TLS_KEY, or SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY when
those are empty ([Replication](09-replication.md)). REPLICATION.TLS OFF
leaves the links plain, for a cluster on one machine alone. Every node
ticks every REPLICATION.TICK_MS, which sets how soon a log node that
stopped is given up. Each setting is in
[Appendix C](../appendix/c-settings.md).

## Starting a cluster

The log nodes start first, then the page node, then the compute nodes.
A page node makes each of its ranges in the log nodes once every log
node answers, and a compute node waits for its range to be made and for
its page node, up to six hundred ticks.

```sh
turboreld --dir /srv/log1 \
  --set CLUSTER.ROLE=LOG --set CLUSTER.NODE=1 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set REPLICATION.CA=/etc/turborel/ca.pem \
  --set SERVER.TLS_CERTIFICATE=/etc/turborel/node.pem --set SERVER.TLS_KEY=/etc/turborel/node.key

turboreld --dir /srv/pages \
  --set CLUSTER.ROLE=PAGES --set CLUSTER.LISTEN=pages:7431 --set CLUSTER.RANGES=1,2 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.STORE=dir:/mnt/store ...

turboreld --dir /srv/compute1 \
  --set CLUSTER.ROLE=COMPUTE --set CLUSTER.RANGES=1 --set CLUSTER.ADDRESS=compute1:7422 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.PAGE_NODES=pages:7431 ...
```

Log nodes 2 and 3 are started as log node 1 is, each with its own
CLUSTER.NODE. A compute node's directory holds nothing, and a log or
page node's directory holds its own users and settings, as any
database's does. Clients connect to a compute node as to any server,
on SERVER.PORT.

A compute node listens for clients only once its range takes writes,
and then writes its listening line to standard error. The cluster is
ready when every compute node has written that line. A compute node
that cannot reach its log or page nodes within its wait exits with the
cause and never listens.

## Adding and dropping ranges

A page node takes CLUSTER.RANGES, CLUSTER.DROP_RANGES and the two seed
settings while it runs, from its configuration file when it is sent
SIGHUP or from `SET DATABASE` by a user allowed to, and acts within a
tick. A value `--set` gave is kept over the file's, as for every
setting SIGHUP takes again, so a page node whose ranges change this way
names them in its file alone. A range named that it does not keep is made, once every log node
answers, and opened. A range it keeps that is no longer named is let go.
It is closed, and its pages stay in the store and its log on the log
nodes, so this page node or another takes it on again later where it
was. A range named by CLUSTER.DROP_RANGES is dropped. The page node
lets it go, removes its pages from its store and its log from every log
node, and asks again each tick until every log node has answered. A
range named by both settings is refused, and nothing changes until one
of them is put right.

```toml
# /etc/turborel/pages.toml, the page node's --config: it keeps ranges 1,
# 2 and 3, and drops range 4.
[CLUSTER]
RANGES = "1,2,3"
DROP_RANGES = "4"
```

```sh
kill -HUP "$(pidof turboreld)"
```

A range dropped cannot be had back except from a backup. The compute
node writing it and each follower of it find within a few seconds that
no log node holds it any more, and stop, saying so. A range dropped is
taken out of CLUSTER.DROP_RANGES once the page node has done it, since a
range of that number named again is made new.

## A range seeded from a backup

A range made new while CLUSTER.SEED_BACKUP names a backup target begins
with what that target's newest backup holds, recovered through
CLUSTER.SEED_ARCHIVE's records past it to their end, as a restore by
`turboreld --restore` is ([Backups](10-backups.md)). So a database of
its own is moved into a cluster as one of its ranges, its archive
bringing the range to its last commit. The page node restores it in its
memory, copies it into its store, writes the restore's own records to
the range's log, and only then opens the range, which shows SEEDING meanwhile. A compute
node waits for the range to be open before it claims it.

The page node's memory holds the restored database while it is
copied, so a database larger than that memory is seeded on a page node
given more memory, and the range is then moved to another page node,
let go by the first and taken on by the other. A seed reads its backup and archive with Turborel's built-in encodings
and targets, as a restore from a database of nothing does, so a backup
written through a plug-in's target or under a plug-in's encryption is
restored first and backed up again plainly. The restore claims a new
timeline in the archive, as any restore through an archive does, so the
database the backup was taken from is stopped first. A seed that fails
is undone, its log and its pages removed, and tried again at the next
tick; a page node stopped while seeding undoes the seed when it starts
again and seeds it anew. A range whose pages are in the store with no
log on the log nodes is never seeded over, and is refused until it is
dropped. The seed settings apply to every range made new while they are
set, so they are emptied once the range is seeded.

## Followers

A follower serves one range's reads, so reads spread over more machines
than the one writing the range. It is started as a compute node is,
with CLUSTER.ROLE FOLLOWER and no CLUSTER.ADDRESS, and keeps no file.

```sh
turboreld --dir /srv/follower1 \
  --set CLUSTER.ROLE=FOLLOWER --set CLUSTER.RANGES=1 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.PAGE_NODES=pages:7431 ...
```

A follower opens its range from the page node's newest checkpoint, as a
compute node does, and replays the range's log through every commit the
log nodes hold before it listens, so a client that connects reads every
commit answered before the follower started. Then it replays each
tick what the range commits, so its reads trail the writer's commits by
about a tick. It never claims the range, so it never fences the writer.
A change on a follower is refused with SQLSTATE 25000, as on a replica
that follows its primary. A follower reads its pages as of the
checkpoint it started from, as a compute node does, so one that runs
longer than CLUSTER.KEEP_SECONDS is started again within it. A follower
that loses the log nodes holds what it read and catches up once they
are back.

## Transactions over ranges

A transaction within one range runs on that range's compute node as on
any database. A transaction over several ranges is run by its client,
through `turborel_client::ranges`, which keeps a schema of tables in
each range (RANGES unless named) and coordinates the ranges' compute
nodes. A transaction so run is serializable. One refused for a conflict
is rolled back and is run again, as SQLSTATE 40001 says. One whose
commit was asked and never answered may have committed, and is told so.
The Client Reference has the calls.

## Sending clients to their range

A client need not know which compute node writes which range. A
connection that names its range, by the connection setting `range` or
through the ranges client, may be made to any compute node. A compute
node that writes that range serves it. Any other, or a follower, asks
the log nodes
which node writes the range now and refuses the connection with
SQLSTATE 08T03, the writer's CLUSTER.ADDRESS its detail, and the client
connects there. So a client is told one compute node, or a few, and
finds every writer, wherever a writer is started or moved. The node
never carries the connection on itself, since each range keeps its own
users and the client signs in to the writer as to any database. A
connection URI names the range so, `turborel://app@compute1:7422/?range=2`
([Connecting](../client/04-library-connections.md)).

A server that is no node of a cluster refuses a connection naming a
range with SQLSTATE 08004. A connection that does not name a range is
served by any server as before.

## Splitting and merging ranges

A range may be given bounds, the keys of the ranges client it holds,
from its lowest key up to the key past its last. A client asks a range
for a key, and a range that does not hold the key tells the client the
range toward it and what it holds itself, so the client goes there and
remembers. Bounds are given once, to one range that then holds every
key, and later splits and merges divide them. A range that keeps no
bounds holds the keys its client's own route sends it, as before.

A split moves the keys of one range from a key up to another range,
which holds nothing and was made by its page node already. A merge
moves every key and record of a range into the range next below it.
Both run while transactions run. A key is held by one range at every
moment, and a step on a key being moved waits until the move commits
the batch that holds it. A transaction that read keys a move changed
is refused with SQLSTATE 40001 and is run again. A split or a merge cut
off by a failure is finished by running it again. A range merged away
holds nothing from then on and sends every step to the range it was
merged into, and its number is never given keys again, since a
transaction's record may still name it. Its page node keeps it, and it
is never named by CLUSTER.DROP_RANGES, as a transaction anchored there
could no longer be decided.

A split takes an empty range made by its page node, as
[Adding and dropping ranges](#adding-and-dropping-ranges) tells, so a
range is first named in CLUSTER.RANGES and then split into.

Splits and merges are calls of the ranges client, `split`, `merge` and
`bound`, which the Client Reference has. Every client of ranges that
keep bounds must be of a release that reads them.

## When a node fails

| Node lost | What follows |
|---|---|
| A log node | its ranges go on while most log nodes stand; a log node started again catches up from the others |
| Most log nodes | commits wait for CLUSTER.LOG_WAIT_MS, and then fail as the database's log fails, in doubt and never answered as committed, refusing changes until the log nodes are back |
| The page node | compute nodes go on with the pages they hold, and a read of another page fails until it is back; started again it opens every range from its store and follows the logs from there |
| A compute node | its range takes no writes until a compute node is started for it, anywhere; that node claims the range, which fences the one before, and serves every commit that was answered |
| The links of a compute node | as a compute node lost, for its range, while they stay cut; joined again, it serves on if no other claimed its range, and stops if one did |
| A follower | its clients connect to another follower or to the compute node; nothing else changes |
| A client during a transaction over ranges | its transaction holds its rows until another client meets them after the deadline and aborts it, unless it had committed |

A compute node whose commit could not be confirmed refuses changes for
a moment, claims its range again and serves on. Its client is told the
commit is in doubt, SQLSTATE 08007, and may find it committed or not,
so it never runs the commit again on its own.
A change refused meanwhile fails with SQLSTATE 08006, a connection
lost, or 25000 while the node follows its log again, and the client
runs it again a moment later. A compute node that
finds another has claimed its range stops, since the range is that
node's. A compute node reads its pages as of the checkpoint it started
from, which its page node keeps for CLUSTER.KEEP_SECONDS after a newer
one, so a compute node that runs longer than that is started again
within it.

A compute node waits up to a minute at the default tick for the log
nodes to know its range and for a page node to have opened it. A page
node that cannot open a range keeps trying, logs each failure, and tells
a compute node asking for the range why, so the compute node's own
failure to start names the cause.

## A log node's storage

A log node keeps each range's journal in `cluster/` of its directory,
the directory its own database opens from, so they count against its
STORAGE.MAX_BYTES as they are written
([Databases](03-databases.md#a-storage-limit)). The node serving a
range admits each append against that limit, with the room its
checkpoints keep, and refuses one there is no room for with SQLSTATE
53100, before the range takes any of it, and the change the compute
node writing the range was making fails with it. A log node catching up stages what it
fetches within the limit too, waiting for room rather than stopping,
and keeps at most an eighth of the limit of each range's journal behind
its floor.

## See also

- [Replication](09-replication.md), for the replica groups the log
  nodes keep and their TLS.
- [Stores and Copies](12-stores.md), for the stores a page node keeps
  its ranges in.
- [Appendix C](../appendix/c-settings.md), for each setting.
- The Internals volume, [The Cluster](../internals/14-cluster.md), for
  how it is built.
