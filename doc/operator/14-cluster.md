# The Cluster *(extension)*

[Contents](README.md)

## Three kinds of node

A cluster spreads a database's work over three kinds of node, each a
`turboreld` started with its own settings.

| Node | Holds | How many |
|---|---|---|
| Log node | every range's log, each a replica group of the log nodes | three or five, an odd number |
| Page node | the pages of the ranges it is given, in a store | one for each range, one keeping many |
| Compute node | nothing of its own; it writes the ranges it is given and serves their clients | one writing each range, one writing many |
| Follower | nothing of its own; it serves the reads of the ranges it is given | any number for each range, or none |

A range is a database of its own. A cluster of one range is one
database whose log is on the log nodes and whose pages are on a page
node, written by one compute node. A cluster of many ranges is many such
databases, each written by a compute node, so writes to different
ranges may go to different machines. A compute node may write several
ranges, each kept apart as databases served together are
([Several ranges on one node](#several-ranges-on-one-node)). A
transaction over several ranges is run by its client
([Transactions over ranges](#transactions-over-ranges)).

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
| CLUSTER.LISTEN | log, page and compute nodes and followers | the host and port it takes links at, at every address a name gives, a compute node's range links for each range it writes; empty, a log node's own in CLUSTER.LOG_NODES, no range links, and a follower takes no part of its writer's queries |
| CLUSTER.BATCH_BYTES | compute nodes, a session's own | the most octets a transaction sends another range in one message, 1 MiB by default |
| CLUSTER.BATCH_CHANGES | compute nodes, a session's own | the most changes or keys in one such message, 16384 by default |
| CLUSTER.RANGES | page and compute nodes and followers | the ranges a page node keeps, a compute node writes or a follower serves, by commas, taken while it runs |
| CLUSTER.DEFAULT_RANGE | compute nodes and followers | the range a client naming no range and no database enters, taken while it runs; 0, the default, the only range CLUSTER.RANGES names ([Several ranges on one node](#several-ranges-on-one-node)) |
| CLUSTER.DROP_RANGES | page nodes | the ranges a page node drops, by commas, taken while it runs |
| CLUSTER.SEED_BACKUP | page nodes | the backup target whose newest backup a range made new is restored from; empty, the default, a range is made empty |
| CLUSTER.SEED_ARCHIVE | page nodes | the archive a range made new is recovered through past its backup, to its end; empty, the backup alone |
| CLUSTER.SEED_UNTIL_TIME | page nodes | the instant a seed recovers to, as `--until-time` takes it; empty, the default, to the end |
| CLUSTER.SEED_UNTIL_LSN | page nodes | the log position a seed recovers through, as `--until-lsn` takes it; 0, the default, to the end |
| CLUSTER.SEED_UNTIL_POINT | page nodes | the restore point a seed recovers to, as `--until-point` takes it; empty, the default, to the end |
| CLUSTER.ADDRESS | compute nodes | the host and port its clients reach it at, which the log nodes tell a client asking for the range's writer |
| CLUSTER.LOG_WAIT_MS | every node | how long a compute node waits for most log nodes before a commit fails in doubt, ten seconds by default; a log node holds a sync half its own, and every node waits as long for another node to answer as it starts or copies a range |
| CLUSTER.REQUEST_BYTES | page and compute nodes and followers | the bytes of records a node asks the log nodes for in one request as it catches up on a range's log |
| CLUSTER.KEEP_SECONDS | page nodes | how long each checkpoint is kept, a day by default |
| CLUSTER.RANGE_KEEP_SECONDS | page nodes | how long each checkpoint of a range is kept, each range by commas its number, =, and seconds, over CLUSTER.KEEP_SECONDS, taken while it runs; empty, the default, none |
| CLUSTER.STANDBY | followers | ON, a follower takes its range's writes once the writer falls silent; OFF, the default, it serves reads alone |
| CLUSTER.STORE | page nodes | the backup target its ranges' pages are kept in, named as a backup's is; empty, the directory `cluster/store` in its own |
| CLUSTER.RANGE_STORES | page nodes | the ranges kept in stores of their own, each set its ranges by commas, =, and a target's location, by semicolons ([Ranges of different owners](#ranges-of-different-owners)) |
| CLUSTER.CERTIFICATES | every node | CLOSED, the default, takes only certificates naming the asker's role, and a compute node's or follower's ranges too, over TLS; OPEN takes those naming none and plain links too |

The links between nodes are secured as a replica group's members are,
by mutual TLS, with REPLICATION.CA, REPLICATION.TLS_CERTIFICATE and
REPLICATION.TLS_KEY, or SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY when
those are empty ([Replication](09-replication.md)), each node presenting
a certificate of its own ([Certificates](#certificates)).
REPLICATION.TLS OFF leaves the links plain, for a cluster on one machine
alone, which then sets CLUSTER.CERTIFICATES OPEN on every node. Every node
ticks every REPLICATION.TICK_MS, which sets how soon a log node that
stopped is given up. A page node's ranges share its STORAGE.CACHE_BYTES
for the caches of their pages, evenly, and a compute node's or a
follower's range has it whole, each counted in the node's
MEMORY.BUDGET_BYTES. Each setting is in
[Appendix C](../appendix/c-settings.md).

## Certificates

A node's certificate says what its holder may do in the cluster, by
subject alternative names that are uniform resource identifiers. Each
`turborel:role:NAME` names a role it serves as, NAME one of `log`,
`pages`, `compute` and `follower`, and each `turborel:range:N` binds it
to range N. A certificate may name several of each, and the scheme and
names are read whatever their case.

```text
log1      subjectAltName = DNS:log1, URI:turborel:role:log
pages     subjectAltName = DNS:pages, URI:turborel:role:pages
compute1  subjectAltName = DNS:compute1, URI:turborel:role:compute, URI:turborel:range:1
```

Turborel issues no node certificates. `turboreld tls init` makes a
database's own server certificate, by an authority whose key it drops,
so it signs no other. A node's certificate comes from the cluster's own
authority, whose certificate every node's REPLICATION.CA names, and the
lines above go in its extensions. Each serves both ends of a mutual TLS
link, so it is for clients and servers both. With the OpenSSL tools,
compute node 1's extensions are written to `compute1.ext`.

```text
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth, clientAuth
subjectAltName = DNS:compute1, URI:turborel:role:compute, URI:turborel:range:1
```

Its key and request are made, the authority of `ca.pem` and `ca.key`
signs it with those extensions, and the names it holds are shown.

```sh
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout compute1.key -subj /CN=compute1 -out compute1.csr
openssl x509 -req -in compute1.csr -CA ca.pem -CAkey ca.key -days 365 \
  -extfile compute1.ext -out compute1.pem
openssl x509 -in compute1.pem -noout -ext subjectAltName
```

```text
X509v3 Subject Alternative Name:
    DNS:compute1, URI:turborel:role:compute, URI:turborel:range:1
```

An authority that takes requests rather than extension files is given
the same names, each `URI:` one a uniform resource identifier of the
subject alternative names.

A log or page node, and a compute node taking range links, takes a
request only if the certificate of the node asking names a role that
asks it, as the table says, and only of a range that certificate and
the node's own both bind. So a compute node
issued for range 1 cannot claim, write or read range 2, cannot open a
member's link of a log group or tell its floor, and a page node issued
for ranges 1 and 2 keeps no other. STATUS is the exception. It tells
who writes a range, which any node asks to send a client on to that
range's writer ([Sending clients to their range](#sending-clients-to-their-range)),
so it is taken of any range the node's own certificate binds, whatever
the asker's binds. COPY makes a new range from one the asker writes, so
on a CLOSED node the asker's certificate need bind only the range
copied, and the page node's own the new range. The copy gives the asker
no right to the new range, which a compute node whose certificate binds
it then writes, so a writer copies its range without a new certificate.

A page node seeding a range from a backup claims the range, appends
the restore's records and syncs them, which are a compute node's
requests otherwise. A log node takes them of a page node's certificate
binding the range only as a seed's. The claim is taken only of a range
no writer has claimed, and the appends and syncs only under the claim
that seed took through the same log node, so a page node never fences
or writes under a compute node's claim but by a restore in place the
compute node ordered ([Restoring a range in place](#restoring-a-range-in-place)).

| Request | Asked by |
|---|---|
| a member's link of a range's log group | log |
| STATUS, a range's state and who writes it, of any range | log, compute, follower, pages |
| READ, a range's log | compute, follower, pages |
| CREATE, CREATEAT, DROP and FLOOR, a range made, made at a base or dropped, and its log let go below a checkpoint | pages |
| CLAIM, APPEND and SYNC, a range's writer and its commits | compute, and pages for a seed of a range no writer has claimed |
| PIN, UNPIN, GET, LIST and SIZE, a checkpoint and its objects | compute, follower |
| FOLLOW, a follower taking parts of its writer's queries | follower |
| FOLLOWERS, the writer asking which followers take parts, and a part's link to one | compute |
| COPY, a range made a copy of another, both bound, or CLOSED the range copied alone | compute |
| RESTORE, a range restored in place as of a point | compute |
| ORDERED, a page node's claim of a range its compute node ordered restored | pages |
| a range link, a writer running a branch of a transaction on another range of its spanning database | compute |

CLUSTER.CERTIFICATES is CLOSED by default. A closed node takes only a
certificate that names a role, and one of a compute node or a follower
only if it names its ranges too, since a certificate naming no range
would serve every range. It takes no plain link, so a node closed with
REPLICATION.TLS OFF refuses to start, SQLCODE -910, saying so. OPEN, a
certificate naming no role serves as any and one naming no range serves
every range, and plain links are taken. A request refused fails with
SQLSTATE 28T02 and SQLCODE -104, saying whether the asker's certificate
or the node's own does not serve it and why. A statement of a compute
node's client refused so fails alone, and its session and connection go
on. Each node checks its own certificate the
same way as it starts, and one that would be refused, of another role
or not binding each range of its CLUSTER.RANGES, refuses to start with
the same SQLSTATE. A name of either scheme that is no role or range
serves as nothing, so a mistake in a certificate refuses rather than
widens what its holder may do.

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
  --set SERVER.TLS_CERTIFICATE=/etc/turborel/log1.pem --set SERVER.TLS_KEY=/etc/turborel/log1.key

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
CLUSTER.NODE. Each node presents its own certificate, of its role, as
[Certificates](#certificates) shows, the page node's naming the role
`pages` and each compute node's the role `compute` and its range. A compute node's directory holds nothing, and a log or
page node's directory holds its own users and settings, as any
database's does. Clients connect to a compute node as to any server,
on SERVER.PORT.

A cluster on one machine may leave its links plain. Each node is then
given `--set REPLICATION.TLS=OFF --set CLUSTER.CERTIFICATES=OPEN`, and
no certificate. Here a compute node of such a cluster shows the
setting.

```sql
SELECT SETTING_NAME, SETTING_VALUE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME = 'CLUSTER.CERTIFICATES';
```

```
 SETTING_NAME                                                 | SETTING_VALUE
--------------------------------------------------------------+--------------------------------------------------------------
 CLUSTER.CERTIFICATES                                         | OPEN
(1 row)
```

A range has no owner until a compute node writing it starts with
`--owner NAME`, which makes NAME the range's first user and its owner
once the node writes the range, and the owner of the node's own
database too. The owner is then in the range itself, in its log and its
pages, so every later compute node and follower of the range has it,
wherever it starts. `--owner` on a later compute node changes nothing
of a range that has an owner, as on any database that has one, and the
event log says so, `owner_kept`. Until a compute node has started with
`--owner`, no one can sign in to the range.

A compute node reads its pages as of the checkpoint it started from,
which its page node keeps for CLUSTER.KEEP_SECONDS after a newer one,
a day by default. So a compute node, and a follower too, must be
started again within CLUSTER.KEEP_SECONDS of its start. One that runs
longer fails to read a page its checkpoint held once that checkpoint is
gone.

A compute node listens for clients only once each of its ranges takes
writes, and then writes its listening line to standard error. The cluster is
ready when every compute node has written that line. A compute node
that cannot reach its log or page nodes within its wait exits with the
cause and never listens.

## Several ranges on one node

A compute node writes every range its CLUSTER.RANGES names, and a
follower serves every one. Each range is a database of its own on the
node, named `RANGE_` and its number, served beside the node's own
database as the databases of one server are
([Several databases in one server](03-databases.md#several-databases-in-one-server)). Its tables, users,
owner and settings are its own, and so are its memory budget
(MEMORY.BUDGET_BYTES), its workers (SERVER.WORKERS) and the time its
statements may take (SERVER.CPU_MICROS). So a range whose budget is
spent refuses its own statements alone, and one whose workers are all
busy holds back no other. The node's memory limit is shared equally
among the node's database and its ranges.

```sh
turboreld --dir /srv/compute1 \
  --set CLUSTER.ROLE=COMPUTE --set CLUSTER.RANGES=1,2 --set CLUSTER.ADDRESS=compute1:7422 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.PAGE_NODES=pages:7431 --owner ann ...
```

The node's own database holds no range. It is kept in memory, and holds
the node's settings, those its `--set` and configuration file give, and
its owner. A session enters it by naming the database NODE, as an
operator's does, and reads there the cluster's views of every range the
node writes ([What a node shows](#what-a-node-shows)). The name NODE
always enters the node's own database there, so a database such a node
lists in SERVER.DATABASES is given another.

A session that names no range and no database enters the node's default
range. That is the range CLUSTER.DEFAULT_RANGE names, or, while it is 0,
the only range CLUSTER.RANGES names. So a client that names nothing, as
one behind a proxy that adds nothing to its connection, reaches the one
range of a node. A node of several ranges and no
default refuses such a session with SQLSTATE 08T05, its message naming
the ranges the node serves, so that no client signs in by mistake to the
node's own database, which holds none of its data. A node whose default
range is not served now, as one let go or fenced, refuses it with
SQLSTATE 08004, and a client tries again or tries its next host. A node
started with CLUSTER.DEFAULT_RANGE naming a range CLUSTER.RANGES does not
name exits at start. The setting is taken while the node runs, by SET
DATABASE on the node's own database or a SIGHUP of its file.

```sh
turboreld --dir /srv/compute1 \
  --set CLUSTER.ROLE=COMPUTE --set CLUSTER.RANGES=1,2 --set CLUSTER.DEFAULT_RANGE=2 \
  --set CLUSTER.ADDRESS=compute1:7422 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.PAGE_NODES=pages:7431 --owner ann ...
```

Here a compute node of range 1 alone shows that it has no default set,
its one range the default.

```sql
SELECT SETTING_NAME, SETTING_VALUE FROM INFORMATION_SCHEMA.SETTINGS
    WHERE SETTING_NAME IN ('CLUSTER.RANGES', 'CLUSTER.DEFAULT_RANGE') ORDER BY SETTING_NAME;
```

```
 SETTING_NAME                                                 | SETTING_VALUE
--------------------------------------------------------------+--------------------------------------------------------------
 CLUSTER.DEFAULT_RANGE                                        | 0
 CLUSTER.RANGES                                               | 1
(2 rows)
```

A setting of the database given at start, by `--set` or the file, is
the node's own database's, and the default range's too, each the range
declares. Those read as a database opens, as MEMORY.BUDGET_BYTES and
STORAGE.POOL_BYTES, are set as the node opens the range, and the others,
as SERVER.WORKERS and SERVER.SHUTDOWN_TIMEOUT_MS, once the node writes
the range, as they are written into its log. So a follower that
never writes gives the range none of the latter, and a standby gives
them once it takes the range. A node of several ranges and no default
keeps them on its own database alone. No other range takes them. Each
range's settings are held by its log, set in SQL in a session of the
range by a user allowed to, so every node of the range has the same.
Of the settings given at start, those of the node that last took the
default range to write stand, so a standby is best given the line its
writer is. Each range is given the node's own
settings, those marked *node* in [Appendix C](../appendix/c-settings.md),
and the settings that secure its links. So where the node listens, its
TLS and its client CA reach every range at once. A node that trusts the
clients of its machine (SERVER.TRUST_LOCAL) trusts them in each range
too.

A range made new holds no user, owner or setting of its own. No client
can sign in to it until its owner is made, which the first node writing
it with `--owner` does once it writes the range, the default range's
settings given at start set just before. So its limits and waits are in
place before any client of its own signs in. For any other range made
new, the owner sets them in SQL, as `SET DATABASE
SERVER.SHUTDOWN_TIMEOUT_MS = 5000`, in a session naming the range,
before making its other users.

A client reaches a range by naming it, as
[Sending clients to their range](#sending-clients-to-their-range)
shows, and enters the range's database while the node writes it. A
client may name the range's database instead, as
`turborel://app@follower1:7422/RANGE_1`, which is how a follower's
range is read. A connection naming a range and a database both is
refused with SQLSTATE 08004.

Each range is claimed and fenced alone. A standby that takes one range
from a node fences that range's writer alone, and the node goes on
writing its other ranges. The node lets the range go, ends its
connections and shows it FENCED, and sends a client naming it on to the
standby. It does not take the range again while CLUSTER.RANGES names
it, as that would fence the standby. Take the range out of the setting
and name it again to have the node claim it back.

Under CLUSTER.CERTIFICATES CLOSED the node's certificate binds every
range it writes or serves. A range it does not bind is refused with
SQLSTATE 28T02 as the node starts, or as the range is added while it
runs.

## Adding and dropping ranges

A compute node and a follower take CLUSTER.RANGES while they run, from
their configuration file when sent SIGHUP or from `SET DATABASE` on the
node's own database, and act within a tick. A range named that the node
does not write is opened and served, as at the start. A range no longer
named is let go, its connections ended and its database closed, and its
log and pages stay for the node that writes it next. The other ranges
are served throughout. A range that cannot be opened is told in the
event log and tried again each tick.

```sql
SET DATABASE CLUSTER.RANGES = '1,2,3';
```

```
OK
```

A page node takes CLUSTER.RANGES, CLUSTER.DROP_RANGES and the seed
settings while it runs, from its configuration file when it is sent
SIGHUP or from `SET DATABASE` by a user allowed to, and acts within a
tick. A value `--set` gave is kept over the file's, as for every
setting SIGHUP takes again, so a page node whose ranges change this way
names them in its file alone. A seed setting and CLUSTER.DROP_RANGES
are taken from the file only as their lines change, as each names
something done once
([A range seeded from a backup](#a-range-seeded-from-a-backup)). A
range named that it does not keep is made, once every log node answers,
and opened. A range it keeps that is no longer named is let go.
It is closed, and its pages stay in the store and its log on the log
nodes, so this page node or another takes it on again later where it
was. A range named by CLUSTER.DROP_RANGES is dropped. The page node
lets it go, removes its pages from its store and its log from every log
node, and asks again each tick until every log node has answered. In a
`dir:` store the directories that held its pages are removed too. A
range named by both settings is refused, and nothing changes until one
of them is put right.

A page node started again does the same with the ranges its settings
name then. A range it kept before and no longer names is let go, its
pages and log kept, and only CLUSTER.DROP_RANGES drops one, as the node
starts as well as while it runs. So a page node started with
CLUSTER.RANGES=1,3 that kept range 2 before leaves range 2 whole, for a
later start or another page node, and one started with
CLUSTER.DROP_RANGES=2 removes it.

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
range of that number named again is made new, empty. Once every range
the setting names is gone from the store and from every log node, the
page node gives the setting its default, as `SET DATABASE` with DEFAULT
does, and tells the event `drop_settings_emptied` naming the ranges
dropped. INFORMATION_SCHEMA.SETTINGS then shows CLUSTER.DROP_RANGES
empty, its source DEFAULT.

The page node keeps a record of its drops in its directory,
`cluster/drop`, written before a drop begins and again once it is done.
The node empties its own setting and never rewrites the configuration
file or its command line. A value there stays as the operator wrote it,
and the node takes it as done. A start whose CLUSTER.DROP_RANGES names
only ranges the record says were dropped, as `--set` or the file gives
it again, empties the setting first, tells the same event, and drops
nothing. So a range of that number that CLUSTER.RANGES names now is
kept, or made new if no log node holds it, and never refused as named
by both settings. A later SIGHUP does not set the setting again from a
line unchanged. A drop cut short by a crash is finished as the node
starts again, whether or not the setting still names it, and a range of
it that CLUSTER.RANGES names is refused until it is.

To drop a range of the same number again, set CLUSTER.DROP_RANGES by
`SET DATABASE`. Through the file, take the line out and send SIGHUP,
then put it back and send SIGHUP again, as a line unchanged is not
taken. A value `--set` gave is taken again neither by SIGHUP nor by a
start after its drop, so drop that range again by `SET DATABASE`.

## A range seeded from a backup

A range made new while CLUSTER.SEED_BACKUP names a backup target begins
with what that target's newest backup holds, recovered through
CLUSTER.SEED_ARCHIVE's records past it to their end, as a restore by
`turboreld --restore` is ([Backups](10-backups.md)). So a database of
its own is moved into a cluster as one of its ranges, its archive
bringing the range to its last commit. The page node restores it into
its store, writes the restore's own records to the range's log, and
only then opens the range, which shows SEEDING meanwhile. A compute
node waits for the range to be open before it claims it.

A range is seeded as its page node starts, CLUSTER.RANGES naming it
and the seed settings given with `--set` or in the configuration file,
or while the node runs, the seed settings set first and CLUSTER.RANGES
then naming the range. The seed recovers to the archive's end, or
stops where one of CLUSTER.SEED_UNTIL_TIME, CLUSTER.SEED_UNTIL_LSN and
CLUSTER.SEED_UNTIL_POINT says, as `turboreld --restore` stops at
`--until-time`, `--until-lsn` or `--until-point`, and chooses its
backup as that restore does. At most one of them is set, and a time or
a restore point is reached through the archive alone, so it needs
CLUSTER.SEED_ARCHIVE. A page node given settings that break these rules
does not start, and one running takes on no range while they stand, its
log telling why. A range a
page node seeds is told in its log as the event `restored`, with the
range, the backup restored, why it was chosen, the records replayed,
the last record and the timeline the range begins, as `turboreld
--restore` reports a restore ([Diagnostics](08-diagnostics.md)), and
its history records the restore as any restore's does.

```sh
turboreld --dir /srv/pages \
  --set CLUSTER.ROLE=PAGES --set CLUSTER.LISTEN=pages:7431 --set CLUSTER.RANGES=1 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.SEED_BACKUP=dir:/backups/sales --set CLUSTER.SEED_ARCHIVE=dir:/archive/sales \
  --set CLUSTER.SEED_UNTIL_POINT=BEFORE_LOAD ...
```

A seed reads its backup and archive with Turborel's built-in encodings
and targets, as a restore from a database of nothing does, so a backup
written through a plug-in's target or under a plug-in's encryption is
restored first and backed up again plainly. The restore claims a new
timeline in the archive, as any restore through an archive does, so the
database the backup was taken from is stopped first. A seed that fails
is undone, its log and its pages removed, and tried again at the next
tick; a page node stopped while seeding undoes the seed when it starts
again and seeds it anew. A range whose pages are in the store with no
log on the log nodes is never seeded over, and is refused until it is
dropped.

The seed settings apply to every range made new while they are set, so
the page node empties them itself once every range it took on under them
is seeded and open, as `SET DATABASE` with DEFAULT does, and tells it in
its log as the event `seed_settings_emptied`, naming the ranges seeded.
Ranges named in one change are all seeded before the settings are
emptied, and a range made new after is made empty. A page node stopped
while seeding keeps the settings, seeds the range anew as it starts
again, and empties them only once it is open.

The seed settings are node settings, which `--set` and the
configuration file give again at each start. So the page node keeps a
record of its seed in its directory, `cluster/seed`, and one started
again under the settings of a seed it has done empties them as it
starts, tells the same event and seeds nothing. SIGHUP takes a seed
setting from the configuration file only as its line changes, so a file
still naming a seed done does not set it again. The settings set again
while the node runs, by `SET DATABASE` or by a line of the file changed,
are a new seed for the ranges made new from then on. A page node started
in a new directory has no record, so take the seed settings out of its
command line and file once its ranges are seeded.

## Followers

A follower serves the reads of the ranges it is given, so reads spread
over more machines than the one writing each range. It may also run parts of the writer's
queries, and stand by to take the range when the writer fails. It is
started as a compute node is, with CLUSTER.ROLE FOLLOWER, and keeps no
file. It needs CLUSTER.ADDRESS only if it stands by, as the address it
then writes at.

```sh
turboreld --dir /srv/follower1 \
  --set CLUSTER.ROLE=FOLLOWER --set CLUSTER.RANGES=1 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.PAGE_NODES=pages:7431 ...
```

A follower opens each range from the page node's newest checkpoint, as
a compute node does, and replays the range's log through every commit the
log nodes hold before it listens, so a client that connects reads every
commit answered before the follower started. Then it replays each
tick what the range commits, so its reads trail the writer's commits by
about a tick. A client reads a follower's range by naming the range's
database, `RANGE_1` for range 1, as a client naming the range is sent to
its writer. It never claims the range, so it never fences the writer.
A change on a follower is refused with SQLSTATE 25000, as on a replica
that follows its primary. A follower reads its pages as of the
checkpoint it started from, as a compute node does, so one that runs
longer than CLUSTER.KEEP_SECONDS is started again within it. A follower
that loses the log nodes holds what it read and catches up once they
are back.

A follower whose CLUSTER.LISTEN names a host and port takes parts of
its writer's queries there. It tells the log nodes so each tick, and the
writer learns from them each tick which followers take parts, so a
session on the writer that sets EXECUTOR.SPREAD_MEMBERS has the
parallel parts of its queries read partly on those followers, as on the
members of a replica group ([Replication](09-replication.md)). EXPLAIN
on the writer then shows a part spread over up to so many members, and
EXPLAIN ANALYZE the morsels they gave. A follower reads a part at the
statement's own snapshot, once it has replayed the log that far, and
otherwise declines it, so the writer reads it itself and the rows are
the same either way. A part's link is secured by REPLICATION.TLS as the
node's other links are, and a follower takes it only of a certificate
naming the role `compute` and the range. A follower that stops taking
parts is left out within the log's view timeout, ten ticks. A follower
of several ranges takes the parts of every range at its one
CLUSTER.LISTEN, each read in its own range's database.

A follower whose CLUSTER.STANDBY is ON is a warm standby. The writer
tells the log nodes it lives each tick, and once they have not heard it
for twice their view timeout, two seconds at the default tick, the
standby takes the range. It claims it, which fences the writer, so a
commit the writer tries after is refused, replays from where it stands
through its claim, and writes from then on, taking clients on SERVER.PORT
and naming CLUSTER.ADDRESS to clients that ask for the range's writer.
It reopens nothing and reads no checkpoint anew, so it takes the range
in the time the log nodes take to notice the silence and the few
records it had not yet replayed. Every commit the writer answered before
holds on it. One standby for each range is enough. Two may both take
the range, and then the later claim wins and the other stops at its
next commit. A standby writes the range once it takes it, so its
certificate names the role `compute` beside `follower`, and with
CLUSTER.CERTIFICATES CLOSED one that does not name both does not start.

```sh
turboreld --dir /srv/standby1 \
  --set CLUSTER.ROLE=FOLLOWER --set CLUSTER.RANGES=1 --set CLUSTER.STANDBY=ON \
  --set CLUSTER.LISTEN=standby1:7432 --set CLUSTER.ADDRESS=standby1:7422 \
  --set CLUSTER.LOG_NODES=1=log1:7430,2=log2:7430,3=log3:7430 \
  --set CLUSTER.PAGE_NODES=pages:7431 ...
```

A follower and a standby are started with the settings their writer
runs with. Each sets the node's settings its `--set` and configuration
file give as it starts, those marked *node* in
[Appendix C](../appendix/c-settings.md), on its own database and on each
range's, and INFORMATION_SCHEMA.SETTINGS shows each with VALUE_SOURCE
NODE. A database's setting given at its start is its own database's,
and its default range's
([Several ranges on one node](#several-ranges-on-one-node)). A range's
database holds the value the range's log holds, the one its writer
committed, so a follower that only reads sets no such value in its
range. SIGHUP changes the node's own database alone. A standby that
takes its default range logs there the database's settings it was given
once it takes it, and a standby started with `--owner` then makes the
range's owner, if it has none.

## Ranges of different owners

A page node keeps every range in the store CLUSTER.STORE names, so one
credential of that store reads all of them. CLUSTER.RANGE_STORES keeps
sets of ranges apart, each in a store of its own, so ranges of
different owners share no store and no credential. Each set is its
ranges by commas, =, and its store's location, named as a backup's is,
and sets are separated by semicolons. A range it names in no set is
kept in CLUSTER.STORE.

```sh
turboreld --dir /srv/pages \
  --set CLUSTER.ROLE=PAGES --set CLUSTER.LISTEN=pages:7431 --set CLUSTER.RANGES=1,2,3 \
  --set CLUSTER.STORE=dir:/mnt/store \
  --set 'CLUSTER.RANGE_STORES=2=dir:/mnt/owner-b; 3=dir:/mnt/owner-c' ...
```

Every object of a range is in its store and in no other, the store
reached by the credential its location gives, so the store of range 2
holds nothing of ranges 1 and 3. A range named for two stores, a set
naming no range, and a location named twice or the same as
CLUSTER.STORE's are refused as the node starts, SQLCODE -910. A compute
node reads a range's objects from its page node as before, and the
page node gives it only the objects of the ranges its certificate binds.

The setting takes effect at once. Changed in the configuration file,
it is taken again on SIGHUP, as BACKUP.TARGETS is, and each range's
thread reads it within a tick. A range is placed in its store as the
node first names one of its objects, and stays there while the node
runs, so the change keeps only the ranges not placed yet, as a range
opened later. A change that would move a range placed, or one whose
store already holds objects of it, is refused whole, SQLCODE -910, and
told once in the event log, naming the range and both stores. Every
range then stays where it was.

```text
[EXTENSION] RULES.md D3763: range 2 is kept in dir:/mnt/owner-b already, so CLUSTER.RANGE_STORES cannot move it to dir:/mnt/owner-d; the stores stay as they were, and a range is moved only with the node stopped
```

A range is moved with the node stopped, its objects copied to the new
store, and the node started with the setting naming it.

## Transactions over ranges

A transaction within one range runs on that range's compute node as on
any database. A transaction over several ranges is run by its client,
through `turborel_client::ranges`, which keeps a schema of tables in
each range (RANGES unless named) and coordinates the ranges' compute
nodes. A transaction so run is serializable. One refused for a conflict
is rolled back and is run again, as SQLSTATE 40001 says. One whose
commit was asked and never answered may have committed, and is told so.
The Client Reference has the calls.

A compute node taking range links (CLUSTER.LISTEN) also runs a
statement over the rows of tables that span the ranges, its session's
transaction opening a branch on each other range it reaches. A read of
keys its own range holds is read there as on any database, with no
message. A read that reaches other ranges sends each range its piece,
its filter with it, and an index join sends the keys of a batch of its
outer rows to each range in one message. Writes to another range go in
batches of up to CLUSTER.BATCH_BYTES octets and CLUSTER.BATCH_CHANGES
changes. The default suits hosts of one data center; a link of a longer
round trip or more bandwidth wants a batch of about nine times its
bandwidth times its round trip. Savepoints and ROLLBACK TO reach every
range the transaction wrote on. A definition, grant, user's change or
SET DATABASE run on one node runs on every range, and commits on every
range with its transaction or on none. A transaction may change
definitions or write rows on another range, not both, and is refused
the second with SQLSTATE 25007. EXPLAIN names the reads that reach other
ranges ([EXPLAIN](../sql/statements/explain.md)). A standby that takes
its range takes its range links too, at its CLUSTER.LISTEN.

Constraints hold over the ranges as on one database. A UNIQUE
constraint whose columns hold the primary key's is checked by each
range alone, as two rows of one primary key lie on one range. Any other
is kept in a hidden table of DEFINITION_SCHEMA spanning the ranges,
whose one entry of each key names the row holding it, so a value taken
on one range is refused on another. Such a constraint may not be NULLS
NOT DISTINCT or WITHOUT OVERLAPS, and ALTER TABLE adds one only while
the table is empty. A foreign key reads its parent, and a parent's
delete or update its children, wherever they lie, at every isolation
level, and a deferred constraint is checked before any range prepares
to commit. With P's rows keyed below 1000 on range 1 and the rest on
range 2, a session of APP's on range 1 runs

```sql
CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY, U INTEGER UNIQUE);
INSERT INTO P VALUES (1, 5);
INSERT INTO P VALUES (1500, 5);
```

```
OK
OK
turborel: SQLCODE -201 (SQLSTATE 23000): UNIQUE APP.P_UNIQUE1 (U) of APP.P would be violated: a row of these values is there [X3.135-1986 §6.4 GR2]
```

A sequence generator gives its values on one range, the one holding its
key, and a node of another range asks it for a block at a time, from
32 values up to 1024, so values drawn on two nodes interleave and none
is given twice. Values a node holds when it stops are skipped.

The commit of a transaction over ranges is decided on the range of the
node running it. A range whose branch of it prepared and then lost its
link, or whose writer restarted, asks that range for the decision
through the job `turborel-branch-outcomes` until it hears one, and
holds the branch's locks until then. It asks again after a wait drawn
between REPLICATION.TICK_MS and a ceiling that doubles with each ask left
undecided, up to CLUSTER.LOG_WAIT_MS, so many ranges asking after one
failure do not ask together. A transaction the
deciding range keeps no record of is told it rolled back.

While that range cannot be reached, as while its writer fails over, a
branch prepared asks the other ranges of its transaction instead, which
each branch is told as it prepares and keeps through a restart. A range
whose branch learned the decision tells it, and one whose branch has not
yet prepared refuses it for good, so the transaction rolls back. When
every other branch is prepared too, none can tell, and the branch waits
for the deciding range's new writer, whose own log keeps the decision.

### Transactions over ranges shown

A compute node taking range links shows the transactions over ranges
its range takes part in, in INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS, and
the records its range keeps of them in RANGES.TXNS. Each is read from
what the node holds, asking no other node, and is seen as the cluster's
other views are, by the owner, a holder of REPLICATION_ADMIN and a
holder of MONITOR or OPERATOR, while any other user sees no row.

CLUSTER_TRANSACTIONS has a row for each transaction in flight on the
range and each it recently decided. TRANSACTION_ID names it, the same on
every range. ANCHOR_RANGE is the range of the node that runs it and
decides its commit, and ROLE is ANCHOR on that range and BRANCH on the
others. STATE is ACTIVE for a branch not yet prepared, REFUSED for one
another range's question refused, PREPARED for a branch prepared and
waiting for the decision, COMMITTING for one told to commit and waiting
for the commits before it, COMMITTED, and ROLLED BACK. PARTICIPANTS
names its ranges, the anchor first, as far as this range knows them,
and on the anchor AWAITING names the ranges yet to learn a decision it
keeps. PREPARE_TIME and PREPARED_AT are when its branch here prepared,
GLOBAL_TIMESTAMP and DECIDED_AT the time it committed at, each a
reading of the range's hybrid clock and the wall clock time of that
reading, and AGE_MS how long it has stood so. A range remembers the
last few hundred decided, and none after a restart.

RANGES.TXNS has a row for each record the range keeps. TX is the
transaction's name. STATUS is P for a branch prepared here, C for a
decision this range keeps as the anchor until each range learned it,
and R for a branch refused here. G is the global timestamp of one
committed or told to commit, and PARTICIPANTS its ranges as known here.
Neither view can be written.

A transaction over ranges 1, 2 and 3 committed from the compute node
writing range 1, and the COMMIT to range 2 was lost with its link. Run
by the owner on that node, the decision is kept for range 2.

```sql
SELECT ANCHOR_RANGE, ROLE, STATE, PARTICIPANTS, AWAITING
    FROM INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS;
```

```
         ANCHOR_RANGE | ROLE   | STATE       | PARTICIPANTS                                                 | AWAITING
----------------------+--------+-------------+--------------------------------------------------------------+--------------------------------------------------------------
                    1 | ANCHOR | COMMITTED   | 1,2,3                                                        | 2
(1 row)
```

On the compute node writing range 2, its branch is still prepared.

```sql
SELECT STATUS, PARTICIPANTS FROM RANGES.TXNS;
```

```
 STATUS | PARTICIPANTS
--------+--------------------------------------------------------------
 P      | 1,2,3
(1 row)
```

Once range 2 asked range 1 and committed, it shows the transaction
committed, and keeps no record of it.

```sql
SELECT ROLE, STATE, GLOBAL_TIMESTAMP IS NOT NULL AS DECIDED
    FROM INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS;
SELECT COUNT(*) AS KEPT FROM RANGES.TXNS;
```

```
 ROLE   | STATE       | DECIDED
--------+-------------+---------
 BRANCH | COMMITTED   | TRUE
(1 row)
                 KEPT
----------------------
                    0
(1 row)
```

## Sending clients to their range

A client need not know which compute node writes which range. A
connection that names its range, by the connection setting `range`,
may be made to any compute node. A compute node that writes that range
serves it, entering the connection into the range's database, and so
does a standby follower once it has taken the range. A node serves the
range by what it does
now, not by the role it was started in, so a compute node fenced by
another or restoring its range sends the client on as any other node
does. Any other, or a follower, asks the log nodes
which node writes the range now and refuses the connection with
SQLSTATE 08T03, the writer's CLUSTER.ADDRESS its detail, and the client
connects there. While the range is restored in place no node writes it,
and a connection naming it is refused with SQLSTATE 08004, which the
client tries again a moment later. So a client is told one compute node, or a few, and
finds every writer, wherever a writer is started or moved. The node
never carries the connection on itself, since each range keeps its own
users and the client signs in to the writer as to any database. A
connection URI names the range so, `turborel://app@compute1:7422/?range=2`
([Connecting](../client/04-library-connections.md)).

A server that is no node of a cluster refuses a connection naming a
range with SQLSTATE 08004. A connection that does not name a range is
served by any server as before. On a compute node or a follower it
enters the database it names, or the node's default range if it names
none ([Several ranges on one node](#several-ranges-on-one-node)).

## Splitting and merging ranges

The ranges of a spanning database each hold the keys of one interval,
a key being a table's span tag and its row's primary key. A range is
given bounds once, holding every key, and later hand-offs divide them.
A range never given bounds holds every key it is sent. The bounds are
the range's own, logged and kept by its checkpoints, so a restart or a
standby taking the range keeps them.

A split gives the keys of a range from a key up to its end to a range
made new by its page node, as
[Adding and dropping ranges](#adding-and-dropping-ranges) tells, which
takes the source's catalog first. A merge gives every key of a range to
the range next to it, and the range merged away is forwarded there. A
move of a boundary gives the keys between the old boundary and the new
from one of the two ranges at it to the other. Each is one hand-off,
run by the writer of the range giving keys. It copies their rows while
both ranges serve, reads the changes made meanwhile from its log, and
then, both ranges' bounds locks closed for a moment, sends the last
changes and commits the move over both ranges. A transaction waits to
begin while its range's lock is closed, and a step another range sends
there is refused with SQLSTATE 40001 and is run again. A hand-off cut
off by a failure is ended by the next hand-off its range runs. A range
merged away is never given keys again, since a transaction's record may
still name it. Its page node keeps it, and it is never named by
CLUSTER.DROP_RANGES.

The hand-offs are the statements ALTER RANGE BOUND, SPLIT AT, MERGE
INTO and MOVE BOUNDARY TO
([ALTER RANGE](../sql/statements/alter-range.md)), run by the
database's owner or a holder of OPERATOR at any compute node, and an
operator runs them with `turborel range`
([Ranges](../client/02-turborel-commands.md#ranges)), naming any compute
node with the connection options of any `turborel` session. A key is
written as a table's name and the values of its primary key. Here OPS,
the owner, its password in TURBOREL_PASSWORD, gives range 1 every key
at compute node 1, then splits it at key 100 of APP.T into range 2,
which its page node made.

```
$ turborel range -h compute1 -p 7422 -U ops --tls ca.pem bound 1
Range 1 holds every key.
$ turborel range -h compute1 -p 7422 -U ops --tls ca.pem split 1 2 APP.T 100
Range 1 gave its keys from APP.T (100) to range 2.
```

At compute node 2 the boundary between the two is moved down to key
50, and range 2 is merged back into range 1, which then holds every key
again.

```
$ turborel range -h compute2 -p 7422 -U ops --tls ca.pem move 1 APP.T 50
The boundary of range 1 is at APP.T (50).
$ turborel range -h compute2 -p 7422 -U ops --tls ca.pem merge 2 1
Range 2 gave every key to range 1.
```

A key is resolved by the catalog of the node the statement runs on, so
a split names its key at a node of a range that holds the table.

Definitions go on while keys move. Before a range made new takes the
source's catalog, the source closes its bounds lock a moment, so no
definition is open on it, and names the new range its peer in its
bounds. Every table, index, grant or user made after that reaches the
new range as well, at whichever node it is made, so the new range holds
the chain's catalog as it takes its keys. A hand-off cut short leaves
the source naming its peer, so the new range keeps up until the
hand-off is run again. At the cutover the two ranges' catalogs are
compared, and a hand-off whose target holds another is undone with
SQLSTATE 40001. A split run again into a range made new by a hand-off
cut short, whose catalog is no longer the chain's, is refused with
SQLSTATE 0A000, and its keys are given to another range made new.

A client of any release is served by a range that keeps bounds, as by
any other, since the node a client reached writes each row on the range
that holds its key.

## When a node fails

| Node lost | What follows |
|---|---|
| A log node | its ranges go on while most log nodes stand; a log node started again catches up from the others |
| Most log nodes | commits wait for CLUSTER.LOG_WAIT_MS, and then fail as the database's log fails, in doubt and never answered as committed, refusing changes until the log nodes are back |
| The page node | compute nodes go on with the pages they hold, and a read of another page fails until it is back; started again it opens every range from its store and follows the logs from there |
| A compute node | its ranges take no writes until a compute node is started for them, anywhere, or a standby follower takes each within twice the log's view timeout; either claims the range, which fences the one before, and serves every commit that was answered |
| The links of a compute node | as a compute node lost, for its range, while they stay cut; joined again, it serves on if no other claimed its range, and stops if one did |
| A follower | its clients connect to another follower or to the compute node; nothing else changes |
| A client during a transaction over ranges | the node running it rolls it back on every range, unless its commit was asked, which commits on every range or on none |

A compute node whose commit could not be confirmed refuses changes for
a moment, claims its range again and serves on. Its client is told the
commit is in doubt, SQLSTATE 08007, and may find it committed or not,
so it never runs the commit again on its own.
A change refused meanwhile fails with SQLSTATE 08006, a connection
lost, or 25000 while the node follows its log again, and the client
runs it again a moment later. A try to serve again that fails, as when
the database cannot be promoted, is made again after a tick of
REPLICATION.TICK_MS, and each that fails after it doubles the wait, up
to CLUSTER.LOG_WAIT_MS. Each try after one that failed joins the range
from the newest checkpoint its page node keeps, so it replays only the
log past that checkpoint. Meanwhile CLUSTER_RANGES shows the tries that
failed and the last failure, and the node's log tells a failure once,
and again only when another follows it. A compute node that
finds another has claimed its range stops, since the range is that
node's. A compute node reads its pages as of the checkpoint it started
from, which its page node keeps for CLUSTER.KEEP_SECONDS after a newer
one, so a compute node that runs longer than that is started again
within it.

A compute node waits up to CLUSTER.LOG_WAIT_MS at each step of its
start for the log nodes to know its range and for a page node to have
opened it. A page
node that cannot open a range keeps trying, logs each failure, and tells
a compute node asking for the range why, so the compute node's own
failure to start names the cause.

## What a node shows

Each node of a cluster shows what it knows of the cluster in three views
of the Information Schema, kept as it works, so reading one asks no
other node. A database of no cluster has none of them, as one of no
replica group has no REPLICAS.

CLUSTER_NODES has a row for each node this node knows, itself among
them. A log node knows the log nodes, a page node the log nodes and
itself, and a compute node the log nodes, the page nodes and itself.
NODE_KIND is LOG, PAGES or COMPUTE. NODE_NUMBER is a log node's number
in CLUSTER.LOG_NODES, and NULL of the others, which have none. ADDRESS
is its host and port. IS_SELF says whether it is this node, and
IS_CONNECTED whether this node's link to it is up, as its last request
or frame went through. LAST_HEARD_MS is how long ago an answer or a
frame came from it, NULL of this node and of a node never heard. RANGES
names, by commas, the ranges it holds as far as this node knows, every
range of a log node's on a log node, a page node's own ranges on a page
node, and on a compute node the ranges it writes. A compute node shows
each other node once, with every range its ranges know it holds.

CLUSTER_RANGES has a row for each range this node logs, keeps or writes.
A compute node or a follower shows its views in its own database, which
a client enters by naming the database NODE, a row of each of its
ranges, and each range's database shows its own range's.
WRITER_ADDRESS is where the writer of the claim in force takes clients,
and CLAIM_EPOCH that claim. LOG_PRIMARY is the log node last seen
serving as primary of the range's group, and LOG_VIEW_NUMBER that
group's view. PAGE_NODE is the page node keeping the range, or on a
compute node the one it last read a page from. CHECKPOINT_POSITION is
the position the checkpoint a compute node opened from holds the log
through, or of the newest its page node keeps. LOG_POSITION is through
where the range's log is known committed, or on a page node replayed.
A column a node cannot know is NULL. A log node knows no page node or
checkpoint. A page node knows no writer, claim or view, and it reads
the log from whichever log node answers, so it shows LOG_PRIMARY and
LOG_VIEW_NUMBER NULL.

KEEP_SECONDS, CURRENT_BYTES and RETAINED_BYTES are known on a page node
alone, and NULL on the others. KEEP_SECONDS is how long the page node
keeps each checkpoint of the range. CURRENT_BYTES is the bytes of the
range's files in the store as its newest manifest names them, the
pages of a copy it shares with its parent among them. RETAINED_BYTES is
the bytes of the range's history the store keeps, its checkpoints but
the newest and the page versions only they read, as RETAINED_HISTORY
counts a database's, once its checkpoint has counted them, and NULL
before and while the range is not open
([Stores and Copies](12-stores.md#monitoring)).

FAILED_TRIES and LAST_FAILURE are known on a compute node alone, and
NULL on the others. FAILED_TRIES is how many of the node's tries to
serve the range again failed in a row, 0 once it serves. LAST_FAILURE
is the last one's message, NULL once the node serves, cut at 1024
characters. A range whose FAILED_TRIES keeps rising while its STATE is
WAITING has a writer that fails the same way at every try, and
LAST_FAILURE names why.

Neither a page node's own database nor a compute node's shows its
ranges' bytes as a database kept in a store does. A page node's own
database is kept in its directory, in no store, and its ranges are not
databases the server serves beside it, so DATABASES has no row of them,
and RETAINED_HISTORY shows CHECKPOINT_BYTES and PAGE_VERSION_BYTES NULL
with COUNTED YES. A compute node's RETAINED_HISTORY shows them so too,
as the node keeps none of its range's history, which the page node
keeps. A range's bytes are CLUSTER_RANGES's on its page node.

STATE is SERVING when the range takes writes. On a log node a writer's
claim of it is committed in its group, and on a page node it is
open and followed. It is CLAIMING while a compute node claims its range
and follows the log to its claim, before it writes. It is WAITING while
a compute node waits to try again after its log failed, while a page
node has not yet opened the range, and while a log node knows no claim
of it. It is SEEDING while a page node seeds the range from a backup
([A range seeded from a backup](#a-range-seeded-from-a-backup)). It is
RESTORING while the range is restored in place
([Restoring a range in place](#restoring-a-range-in-place)), on the
compute node from ALTER RANGE until it writes the restored range, and
on the page node from the restore's decision until the restored range
is open again. It is FENCED when a compute node finds another
writer's later claim, and then CLAIM_EPOCH and WRITER_ADDRESS are that
writer's. A compute node so fenced lets that range go, and goes on
writing its others.

On a log node CLUSTER_LOG_GROUPS has a row for each member of each
range's group, as REPLICAS has for a replica group
([Replication](09-replication.md#serving)). RANGE_ID and MEMBER name
it. ROLE is PRIMARY, BACKUP or UNKNOWN in the view this node knows,
EPOCH the group's epoch of members and VIEW_NUMBER that view, or NULL.
LAG_LSN is, on the group's primary, the positions of the log the member
lacks, 0 of the primary itself, and NULL on another node.

They are shown as REPLICAS is. The owner of a node's database and a
holder of REPLICATION_ADMIN see every row and column. A holder of
MONITOR or OPERATOR sees every row with ADDRESS, WRITER_ADDRESS,
PAGE_NODE and LAST_FAILURE NULL, as how the cluster is reached is the
owner's to know, and a failure may name an address.
Any other user sees no row ([Monitoring](11-monitoring.md#who-sees-what)).

Run by the owner on the compute node writing range 1, which takes
clients at `compute1:7422`, its log nodes 1, 2 and 3 and one page node.

```sql
SELECT NODE_KIND, NODE_NUMBER, IS_SELF, RANGES
    FROM INFORMATION_SCHEMA.CLUSTER_NODES ORDER BY NODE_KIND, NODE_NUMBER;
```

```
 NODE_KIND |          NODE_NUMBER | IS_SELF | RANGES
-----------+----------------------+---------+--------------------------------------------------------------
 COMPUTE   |                 NULL | YES     | 1
 LOG       |                    1 | NO      | 1
 LOG       |                    2 | NO      | 1
 LOG       |                    3 | NO      | 1
 PAGES     |                 NULL | NO      | 1
(5 rows)
```

Its range serves at its own address.

```sql
SELECT RANGE_ID, WRITER_ADDRESS, STATE FROM INFORMATION_SCHEMA.CLUSTER_RANGES;
```

```
             RANGE_ID | WRITER_ADDRESS                                               | STATE
----------------------+--------------------------------------------------------------+-----------
                    1 | compute1:7422                                                | SERVING
(1 row)
```

Run by the owner of log node 1's own database, it shows the same range
and its group.

```sql
SELECT RANGE_ID, WRITER_ADDRESS, STATE FROM INFORMATION_SCHEMA.CLUSTER_RANGES;
SELECT RANGE_ID, MEMBER, EPOCH FROM INFORMATION_SCHEMA.CLUSTER_LOG_GROUPS ORDER BY MEMBER;
```

```
             RANGE_ID | WRITER_ADDRESS                                               | STATE
----------------------+--------------------------------------------------------------+-----------
                    1 | compute1:7422                                                | SERVING
(1 row)
             RANGE_ID |               MEMBER |                EPOCH
----------------------+----------------------+----------------------
                    1 |                    1 |                    0
                    1 |                    2 |                    0
                    1 |                    3 |                    0
(3 rows)
```

## Copies of a range

CREATE DATABASE COPY on a compute node makes a copy of its range a range
of its own when it names a range, `range` and the number of one no node
keeps, beside the range's own directory in the store
([CREATE DATABASE COPY](../sql/statements/create-database-copy.md)).
The compute node asks the page node keeping its range, which makes the
copy in its store as of the point, sharing the range's checkpoint and
its pages, and gives the copy a log group of its own on every log node.
It then keeps the copy as it keeps the range, naming it in its
CLUSTER.RANGES, and a compute node of the copy's number writes it from
then on, apart from the range. AS OF POSITION, TIMESTAMP and RESTORE
POINT mean what they mean for a database kept in a store. A restore
point the range made is found in its log when no checkpoint kept tells
of it. A point before the range's newest checkpoint needs an older one
kept, as CLUSTER.KEEP_SECONDS or CLUSTER.RANGE_KEEP_SECONDS keeps them.
The copy reads the range's pages, so CLUSTER.RANGE_STORES must keep both
in one store, and a copy as a range it keeps elsewhere is refused.
On a CLOSED cluster the writer's certificate need bind only its own
range, and a compute node for the copy is started with a certificate
binding the copy's number. The page node refuses a copy as a range it
keeps or names in CLUSTER.RANGES, one CLUSTER.DROP_RANGES names or
being dropped, and one the log nodes or its store hold already. Two
copies asked as one number make one range, the other refused.

A copy is made whole or not at all. One the page node stops making, as
it fails, is marked in the store as not yet whole, and no node opens it.
Asked again, the page node undoes what was made of it, its group and its
files, and makes it anew. Page nodes sharing a store each own the copies
they make, so another page node asked a copy as that range is refused,
saying which node owns it, and never undoes the first's. A copy left by
a page node that will not start again is cleared by dropping the range,
naming it in CLUSTER.DROP_RANGES of any page node, after which any page
node makes it. A page node that finds such a copy named in
its CLUSTER.RANGES refuses to open it and says why, and the copy is
asked for again from the range's compute node.

Any other copy is refused with SQLSTATE 0A000. A compute node keeps what
it writes in memory, over the page node's pages, so a copy made there
would be lost as it stops.

Run by the owner on the compute node writing range 1, it makes range 2
a copy of range 1 as of now.

```sql
CREATE DATABASE COPY 'range2';
CREATE DATABASE COPY 'copies/monday';
```

```
OK
turborel: SQLCODE -900 (SQLSTATE 0A000): range 1 is written by a compute node, which keeps what it writes in memory, so a copy made here would be lost; a copy of a range is a range, named as 'range' and its number (at character 21)
```

A range's checkpoint that a copy shares is kept while the copy is, as
for a database kept in a store, though the range's log is not kept back
for it. A range that has copies is dropped once they are, and the page
node refuses to drop it before. Each copy dropped lets go of the
range's checkpoint it shared.

## Restoring a range in place

ALTER RANGE on the compute node writing a range restores the range in
place as of a point, the same POSITION, TIMESTAMP or RESTORE POINT a copy
takes ([ALTER RANGE](../sql/statements/alter-range.md)). The range keeps
its number, its log group, its page node and its bounds, and holds every
transaction committed by the point and none after. Its owner or a holder
of OPERATOR runs it, outside a transaction.

The compute node first claims the range's log with no address, so it
commits nothing more and no client is sent to it. It then asks the page
node keeping the range, with an order, a random secret its claim was
made of. The page node claims the range by that order, which a log node
takes of a page node's certificate only while that claim of the compute
node stands, so a page node fences no writer on its own. It then takes
the newest checkpoint it keeps at or before the point and the log's
records from there to the point, and decides the restore by a note in
its store. A point no
checkpoint kept reaches, past the log's end or later than now is
refused then with SQLSTATE TBB02, and the range goes on as it was.

Once decided, the restore is finished whatever fails. The page node
appends a mark to the range's log that undoes every record from the
point on, puts the range's files back to the checkpoint, replays the
records to the point and checkpoints the range on a new timeline. The
range opens from that checkpoint, and the log goes on after the mark.
A page node that fails part way finishes the restore as it starts again
and before it opens the range, so a range is whole as it was or whole as
restored, never a mix. CLUSTER_RANGES on the page node shows the range
RESTORING from the decision until the restored range is open again,
SERVING before and after with no other state between, and on the
compute node RESTORING from ALTER RANGE until it writes the restored
range. The event log tells `restored` with the `branch`, the position
the range was restored to ([Diagnostics](08-diagnostics.md)).

Every session of the compute node and of the range's followers is ended
by the restore, the one that ran ALTER RANGE among them once it has its
answer. Its next statement is refused with SQLSTATE 08006, and a
transaction it had open is rolled back, as a lost connection's is.
Clients connect again, and find the range restored. The compute node
and each follower stop at the mark and open the restored range in
place, with no restart. A transaction over ranges is undone only in the
range restored, so one that also wrote other ranges keeps its changes
there. An answer lost on the way back is SQLSTATE 40003, and whether the
range was restored is then seen once the compute node writes it again.

A statement on the compute node while the range is restored is not
held until the restore ends. A read is answered from what the node
holds, the range as it was, and a change is not committed, as the node
has fenced itself. From when the node opens the restored range until
it writes it, a statement is refused with SQLSTATE 08T02, as by a
database being opened again, and then its session ends with SQLSTATE
08006. Holding the statement would
gain nothing, since what it reads belongs to the history the restore
undoes and its session ends with the restore. The client connects again
and runs it once the compute node shows the range SERVING. A
connection naming the range meanwhile is refused with SQLSTATE 08004
and tried again ([Sending clients to their range](#sending-clients-to-their-range)).

A split, a merge or a move of a boundary changes a range's bounds, and
a restore across it would leave the range holding keys another range
holds now, or lacking keys it holds now. So a restore is refused with
SQLSTATE TBB02 when the range's bounds changed past the point, and the
message names the position of the change.
A restore as of that position or later is restored. A point an earlier
restore of the range undid, or one reached only by reading across that
restore's mark, is refused too.

Run by the owner on the compute node writing range 1, a restore as of a
time to come and one of another range are refused.

```sql
ALTER RANGE 1 RESTORE AS OF TIMESTAMP '2999-01-01 00:00:00';
ALTER RANGE 2 RESTORE AS OF POSITION 1;
```

```
turborel: SQLCODE -910 (SQLSTATE TBB02): the page node refused the restore of range 1, as the time 32472144000000000 microseconds from 1970 is later than now, and the range is unchanged (at character 12)
turborel: SQLCODE -910 (SQLSTATE TB910): range 2 is restored by its own compute node, and this one writes range 1 (at character 12)
```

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
and keeps no more of each range's journal behind its floor than the
room the limit leaves free.

A range's member on a log node that stops on a failed write of its
journal, as a full disk or the limit makes it, is started again in place
from its files, as a replica is
([Replication](09-replication.md#serving)). It tries
again, waiting twice as long each time, and rejoins its range's group
once the disk or the limit leaves room, with no restart of the node.

## See also

- [Replication](09-replication.md), for the replica groups the log
  nodes keep and their TLS.
- [Stores and Copies](12-stores.md), for the stores a page node keeps
  its ranges in.
- [Appendix C](../appendix/c-settings.md), for each setting.
- The Internals volume, [The Cluster](../internals/14-cluster.md), for
  how it is built.
