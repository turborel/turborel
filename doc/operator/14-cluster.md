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
| CLUSTER.ROLE | every node | LOG, PAGES or COMPUTE; NONE, the default, is a database of its own |
| CLUSTER.LOG_NODES | every node | the log nodes, each its number, =, and the host and port it takes links at, by commas |
| CLUSTER.PAGE_NODES | compute nodes | the page nodes' hosts and ports, by commas |
| CLUSTER.NODE | log nodes | its number in CLUSTER.LOG_NODES |
| CLUSTER.LISTEN | log and page nodes | the host and port it takes links at, at every address a name gives; empty, a log node's own in CLUSTER.LOG_NODES |
| CLUSTER.RANGES | page and compute nodes | the ranges a page node keeps, by commas, or the one range a compute node writes |
| CLUSTER.ADDRESS | compute nodes | the host and port its clients reach it at, which the log nodes tell a client asking for the range's writer |
| CLUSTER.LOG_WAIT_MS | compute and log nodes | how long a compute node waits for most log nodes before a commit fails in doubt, ten seconds by default; a log node holds a sync half its own |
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
node that writes that range serves it. Any other asks the log nodes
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
transaction's record may still name it. Its page node keeps it.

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
| A client during a transaction over ranges | its transaction holds its rows until another client meets them after the deadline and aborts it, unless it had committed |

A compute node whose commit could not be confirmed refuses changes for
a moment, claims its range again and serves on. Its client is told the
commit is in doubt, SQLSTATE 08006, and may find it committed or not.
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
