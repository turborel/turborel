# Replication *(extension)*

[Contents](README.md)

## A replica group

A database may be kept by a group of servers, its replicas, each a node
holding the whole database. One, the primary, takes the changes. The
others, the backup replicas, hold what it commits and serve reads. A change is
committed once a majority of the group holds it durably, so the group
bears the loss of fewer than half its nodes. Three nodes bear one lost,
and five bear two. When the primary is lost, the backup replicas choose the next
primary among themselves within seconds, and go on. The node lost, run
again, rejoins and catches up. A group whose nodes all stop at once, as
a power cut stops them, serves again once a majority of them runs, with
every change it committed. The protocol is Viewstamped Replication,
and each term of a primary is a *view*.

Replication is set up on each node by its settings, given as the server
starts (`--set`, or a
[configuration file](02-turboreld.md#configuration-files)). They are the
node's own, and kept with no database.

| Setting | Meaning |
|---|---|
| REPLICATION.REPLICA | this node's number among the members, or 0 if it is not replicated |
| REPLICATION.MEMBERS | every member, each as its number, `=`, and the host and port its replica listens at, by commas |
| REPLICATION.LISTEN | where this node listens for the others, by default its own member's host and port |
| REPLICATION.CA | the PEM file of the authorities the members' certificates are verified against |
| REPLICATION.TLS_CERTIFICATE, REPLICATION.TLS_KEY | the PEM files of the certificate chain and key this node presents to the other members, by default the server's ([Certificates of the members](#certificates-of-the-members)) |
| REPLICATION.TLS | ON, the default, has the members secure their frames by mutual TLS. OFF is for one machine only |
| REPLICATION.TICK_MS | the pace of the protocol's clock, which sets the heartbeats, how soon a lost primary is given up and how long a majority's answer confirms the primary. The round trips between members must fit well within the ticks ([When the links are slower than the ticks](#when-the-links-are-slower-than-the-ticks)) |
| REPLICATION.RETAIN_BYTES | how much of the group's log the node keeps before its last checkpoint. A backup replica behind by less catches up from the log |
| REPLICATION.SEED_BACKUP, REPLICATION.SEED_ARCHIVE | the backup and the archive a new node's directory is made from as it joins ([Seeding a new member](#seeding-a-new-member)) |

[Appendix C](../appendix/c-settings.md) gives the default of each. A
backup replica that has not heard from its primary for a *view timeout*,
ten ticks, asks the other members whether they have lost it too, and
starts the choice of another once a majority, itself counted, has. The
members the group has at a
time make an *epoch*, which ends as the members are changed
([Changing the members](#changing-the-members)).

Each node presents REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY
to the others, and takes only a member whose certificate the authorities
of REPLICATION.CA verify, with its name the host REPLICATION.MEMBERS
names for it. A group of three nodes is started so, its clients shown a
certificate of a public authority and its members one of the group's
own.

```
$ turboreld --dir /var/db --keys keys --set REPLICATION.REPLICA=1 \
    --set REPLICATION.MEMBERS=1=db1.example.com:7423,2=db2.example.com:7423,3=db3.example.com:7423 \
    --set REPLICATION.CA=/etc/turborel/replicas-ca.pem \
    --set REPLICATION.TLS_CERTIFICATE=/etc/turborel/db1-member.pem \
    --set REPLICATION.TLS_KEY=/etc/turborel/db1-member.key \
    --set SERVER.TLS=ON --set SERVER.TLS_CERTIFICATE=/etc/turborel/db1.pem --set SERVER.TLS_KEY=/etc/turborel/db1.key
```

The same is run on `db2` and `db3`, each with its own number and its own
member's certificate.

A new database is made by the group as its nodes first start, each over
an empty directory. Each is given `--owner NAME`, which tells the node the
group is new. The owner is made once a node serves, as a majority of the
nodes are up. A node whose service ends while it makes the owner, or
sets the settings it was given at start, does that again once it serves
again. The settings fixed when the database is made, and every
other setting, are the database's, replicated with it, but for the
node's own. Those are each node's, kept with no database and never sent
to the others. They are the REPLICATION settings, STORAGE.MAX_BYTES,
MEMORY.LIMIT_BYTES, BACKUP.TARGETS, USERS.PINNED, DATABASE.HOLD and its
message, and PLUGINS.HOST, PLUGINS.DIRECTORIES, PLUGINS.TRUSTED_KEYS and
PLUGINS.REQUIRE_SIGNED, each marked *node* in
[Appendix C](../appendix/c-settings.md). Every member sets those its `--set`
and its configuration file give as it starts, as a backup and as the
primary alike, and INFORMATION_SCHEMA.SETTINGS shows each with
VALUE_SOURCE NODE. A member keeps them while it runs, through a view
change that makes it primary or deposes it, and as it fetches the
primary's database. A database's setting given at a backup's start is
not set there, as the group's log holds the database's value. It is
logged once that node serves as primary, so until then the backup holds
the value the group committed. SIGHUP leaves a database's setting of
the backup's configuration file as the log holds it too, and tells no
failure. A follower of a cluster's range treats them as a backup does
([Followers](14-cluster.md#followers)).

`--owner` is given only as the group is made. A node started with it later
over an empty directory would make a database of its own, as a new group
of one. A node started over its files is made from them, whatever it is
given. A database already running alone, with its data, is made a group
in place instead ([Making a running database a
group](#making-a-running-database-a-group)).

Each directory says what it holds in its file `member`, written before
anything else as the directory is made ([A database's
directory](03-databases.md#a-databases-directory)). It reads
`standalone` for a database kept by no group, as `turboreld tls init`, a
user command, a restore or a server not replicated makes one, and
`member` for a member, as a node's first start with REPLICATION.REPLICA
set makes one. A node started with REPLICATION.REPLICA set over a
directory that records a database kept alone is refused as it starts,
SQLCODE -910, before anything there is read, saying how such a database
becomes a member, and the directory is left as it was. A member's
directory opened alone, as by a server or command whose settings name no
replica, is refused the same way, saying to start it as its member, to
take it out as a group of one, or to restore a backup of its group into
a new directory to keep its data alone. A directory holding a database
but no `member` was made by a build before the file was kept. It is
opened as it is asked to be, and its file is written then. Started as a
member, its log is read first, and a log that is no replica's journal is
refused, saying so.

A node starting over an empty `log/`, because it is new to the group or
its log is lost, learns the group's state from the others before it
takes part, told as a `recovering` event. It joins once a majority of
the members answer it, the primary among them, and fetches the
primary's database if its own is behind.

A node whose `log/` directory is lost while its database's files remain
cannot recover them without the log. It keeps them as they are, serves
nothing, and fetches the primary's database, and nothing need be copied
by hand ([The log kept](#the-log-kept)). The same holds for a node whose
log does not reach back to its database's last checkpoint. A node started over an empty directory without `--owner`
waits in the same way, since it cannot tell a new group from one that
holds a log elsewhere. It is a new member, or one whose directory was
lost, and takes the group's state.

A database a server serves beside its default is replicated on its own,
its node's settings given in the configuration file of its directory
([Several databases in one server](03-databases.md#several-databases-in-one-server)).
Each such database is a member of its own group, at its own
REPLICATION.LISTEN, and closing it stops its node while the server's
other databases serve on. Opened again, it follows its group from its
log as a node started again does.

### Certificates of the members

A node presents its member's certificate to the other members both as it
connects to one and as one connects to it, so the certificate serves
both ends of mutual TLS. Where REPLICATION.TLS_CERTIFICATE and
REPLICATION.TLS_KEY are not set, the node presents SERVER.TLS_CERTIFICATE
and SERVER.TLS_KEY to the members as to its clients. The two are set
together or not at all. A node given one of them alone is refused as it
starts, saying so.

The members' listener, at REPLICATION.LISTEN, presents the member's
certificate, and the clients' listener, at SERVER.HOST and SERVER.PORT,
presents the server's. Each is on a port of its own, so each knows what
to present.

Each link is TLS 1.3 alone, at both ends, whatever
SERVER.TLS_LEAST_VERSION lets clients take, since every member is
Turborel and none needs an older version. A peer of TLS 1.2 alone is
refused by a member's listener, and a member connecting to one refuses
it, each handshake failing. The links agree their keys by the groups of
SERVER.TLS_KEY_EXCHANGE, as the clients' connections do
([Versions and key exchange](06-network.md#versions-and-key-exchange)).
It is the database's setting, logged from the primary, so every member
offers the same groups, and MLKEM1024 alone has every link agree by
ML-KEM-1024. A change is taken as each link is next made or taken. A
member's certificate may be one of ML-DSA-87, issued by an authority of
ML-DSA-87.

A certificate that lists extended key usages serves only those it
lists. A member's must list both serverAuth and clientAuth, or list
none. Public authorities often issue certificates listing serverAuth
alone. Such a certificate serves clients as SERVER.TLS_CERTIFICATE, while
the members present certificates of the group's own authority. A node
whose member's certificate lacks either usage is refused as it starts
(SQLCODE -915), told which it lacks. A member presenting a certificate
the authorities of REPLICATION.CA did not issue, as the one its clients
are shown, is refused by the others at each attempt, told as
`connection_refused` and `disconnected` events.

A member's certificate, key and authorities are taken again without a
restart, as the server's are ([Certificates
renewed](06-network.md#certificates-renewed)). That is done as a link is
next made or taken after REPLICATION.TLS_CERTIFICATE, REPLICATION.TLS_KEY,
REPLICATION.CA or SERVER.TLS_KEY_EXCHANGE is changed, and on SIGHUP for files renewed in place.
The links up go on as they are. Files that cannot be taken, a
certificate lacking a usage, or one of the pair alone leave the node
with those it had, told as a `tls_reload_failed` event. Files taken are
told as `tls_reloaded`. As the settings are the node's, a change of
them on one node is that node's alone, never sent to the others.

A backup's member certificate is renewed as a primary's is. Its owner
connects to the backup itself and runs SET DATABASE
REPLICATION.TLS_CERTIFICATE and SET DATABASE REPLICATION.TLS_KEY there,
naming the new files. A backup refuses SET DATABASE of the database's
settings, as those are logged from the primary, but takes these two and
REPLICATION.CA, as it takes every node setting, since none is logged.
The node takes the new pair as its next link is made or taken. A node
setting holds while the node runs, and as it starts again it takes its
node settings from `--set` and its configuration file, so the new names
go there too. Files renewed in place under the names set already need no
statement, only SIGHUP to the node's `turboreld`.

## Links between members

Each node keeps a link to every other member, a connection it makes to
the host and port REPLICATION.MEMBERS names for that member, and takes
the links the others make to it. Each attempt to make a link resolves
the member's host name afresh, and no address once resolved is kept. So
a member started again at a new address, its name now giving that
address, is reached at the next attempt, and nothing need be done on the
other nodes. Each step of an attempt, the connection, the TLS handshake
and the answer to the node's offer, has three ticks, and an attempt that
fails is made again three ticks later. A member whose round trips take
longer has its steps given longer
([When the links are slower than the ticks](#when-the-links-are-slower-than-the-ticks)).

A link carries heartbeats both ways. Each end sends one at every tick it
sends nothing else, and drops the link once it has heard nothing on it
for four ticks, or longer on a link whose round trips outlast the ticks,
though its own writes still go out. The ticks are those
the node itself runs, so a node stalled for a while, as one short of
processor time, counts the stall as a single tick. The node that made
the link makes it again a tick later. A member whose old address drops
every packet, a link cut without being closed, and a peer that stopped
reading are so found within four ticks and dialled again, and the group
hears the member again within a view timeout, before a backup replica
gives its primary up. The system's TCP keepalive watches each link too,
probing it after a view timeout of quiet, in whole seconds, and dropping
it at the first probe unanswered, should the heartbeats stop with a
stopped node. REPLICAS shows each link as IS_CONNECTED and LAST_HEARD_MS
([Serving](#serving)).

The protocol has a heartbeat of its own beside the links'. Every two
ticks the primary sends each backup replica how far the group's log is
committed, with the records that backup has not yet acknowledged, so a
backup hears its primary several times within a view timeout though no
client writes. A backup replica counts its view timeout from the last
message of its primary it heard, one of these or a new change's records,
and a link's own heartbeats do not count.

Each link begins with a hello and an offer in which its node says what
its release can carry, such as asked view changes and heartbeats, names
its group, and says how many threads it gives a query's part, its
EXECUTOR.WORKERS as the link opens, and the other node answers with its
own. A release that says no threads is asked for as many as the asking
node's part has ([Spreading queries](13-spreading.md)). The link then
carries only what both have, so nodes of two releases run in one group,
as while the group is upgraded one node at a time. A node of a release
that makes no offer is taken to have none of these and to be of group 0.
A member of a release without asked view changes is never asked, and
counts as willing while it is heard from, since it changes views by its
own timer. While such a member serves, a node that stops hearing its
primary but still hears that member can again start a view change that
replaces a healthy primary, so finish an upgrade before leaving the group
to run. Every 0.1.0 release has asked view changes. A link to a member
without heartbeats carries none and is never dropped for that member's
silence, TCP keepalive alone watching it. A node of another group is
refused at both ends of the link. The node that made the link tells
`disconnected` and the other tells `connection_refused`, each naming
both groups, as in `member 2 is of group 4, and this member of group 0`,
and the link is tried again until the groups agree. A node's database is
group 0.

A member started again, at its old address or a new one, takes the view
it last knew from its log, and asks the others for a view change only
once it hears no primary. A member that answers in a later view tells it
so, and it then joins that view and fetches what it lacks from the
view's primary, as a backup replica that fell behind does. It never
chooses a primary of its own while the others follow one.

A node short of processor time, as one under a tight quota or on a busy
machine, runs its ticks late. A backup replica counts its primary's
silence only in the ticks it ran in time, so a node that stalled counts
the stall as one tick, and a group whose process was frozen past a view
timeout keeps its view when it runs again. A primary that is gone is
still noticed a view timeout of the backup replica's own ticks after it
was last heard.

### When the links are slower than the ticks

The ticks must outlast the round trips between members. The primary
serves a statement only while a majority of the group lately answered
its heartbeat, within a lease of five ticks from when the heartbeat was
sent, and it sends one every two ticks. When the round trips to a
majority are longer than that, the group takes no transaction at all
until the links are fast enough again. It does not take them more
slowly. Each statement on the primary waits a view timeout for a
majority to confirm it, and is then refused with SQLSTATE 08006, so its
client connects again. Nothing committed is lost. The lease is not
stretched to fit slow links, as it is what keeps a primary cut off from
its group from serving reads of a state another primary has changed.

Each node measures the round trip of a link as it makes it, from its
offer to the other node's answer, and smooths what it measures as TCP
does its own. A step of making a link is given twice what the measure
allows, never less than three ticks, and an attempt that ran out gives
the next twice as long, up to a view timeout. A link may stay silent
for as long as its measure allows too, never less than four ticks. So a
link whose handshake outlasts three ticks is still made, and a group
whose round trips fit within the lease serves, each commit waiting the
longer round trip.

A node tells `slow_link` once a link's round trip or handshake takes
past half of three ticks, or an attempt to make it runs out unfinished,
naming the member, what was measured, the milliseconds it took and
REPLICATION.TICK_MS. It tells it once each time the link turns slow by a
new measure ([Diagnostics](08-diagnostics.md)). REPLICAS shows each
member's round trip as ROUND_TRIP_MS ([Serving](#serving)). A primary
that refuses a statement unconfirmed while a link is slow names the
slow links in the refusal, as in `its links are slower than
REPLICATION.TICK_MS 100 allows, member 2's round trip taking 410 ms`.
So the cause is seen before writes stop, and in each refusal after.

To size REPLICATION.TICK_MS, take the longest round trip from each
member to the nearest majority of the others, under load, as
ROUND_TRIP_MS shows it, and set the tick to half of it or more. A
heartbeat's answer then returns within two ticks, so each heartbeat
renews the lease before the one before lapses. Members in one data
centre, a millisecond apart, and members in regions of one continent,
up to about 80 ms apart, run well at the default of 100. Members on
different continents, 150 to 300 ms apart, want 150 or more. A longer
tick gives a lost primary up later, after ten ticks, so a group spread
wide trades a slower failover for staying up. Give every member of a
group the same tick.

### What the links hold

A frame waiting to be written to a member waits in that member's link,
and a frame sent to several members, or sent again, is held once. Of the
frames a newer one of the same kind makes useless, a link holds the
newest only. These are the messages of a view change, of a recovery and
of a state transfer, the primary's commit-number and a member's room.
Each newer one is put at the end, after the frames sent before it. The
records a primary sends, and a backup's acknowledgements, are never
replaced, and each link holds REPLICATION.LINK_BYTES of them, by
default what a gigabit link carries between two heartbeats, 25,000,000
bytes at the default REPLICATION.TICK_MS. A link on a faster network
that still falls behind is given more. A link at its bound drops the
next, and tells `sends_dropped` naming the member, its bound in bytes
and the frames dropped since it last told, at
most once a minute, so a slow link tells few events. A link
holding none takes one of any size ([Diagnostics](08-diagnostics.md)). The primary sends
again, at its next heartbeat, the records past each backup's last
acknowledgement, so a record dropped costs only time.

A message longer than 256 MiB, as a view change carrying a long log, is
written in pieces of that size and read whole, over a link both of whose
nodes have fragments. A link to a node of a release without them holds
such a message back. The bytes read of a message not yet whole count in
the memory budget, and a message past 4 GiB drops the link.

Frames read wait in the node's inbox until its replica takes them, at
its next turn. Past REPLICATION.LINK_BYTES for each other member, a frame that
arrives replaces the older ones of its kind from the same member, as a
link does, and records are kept all the same, since the replica takes
them at once. INFORMATION_SCHEMA.MEMORY_RESERVATIONS lists what the
links hold as `replication sends`, what is read of messages not yet
whole as `replication frames taken`, and the inbox as `replication
inbox` ([Settings](04-settings.md#following-a-memory-limit)). A message
longer than a frame, as a long transaction's Append to a log node or an
object's bytes from it, crosses a service link or a part's link in
pieces too, and a node counts what it holds of a request not yet whole
as `replication service pieces`.

## Serving

Clients connect to any node. The primary takes changes. A backup replica
serves reads of what it holds, and refuses a change with SQLCODE -917,
SQLSTATE 25000, the class of the transaction's state. A read left open on
a backup replica holds its snapshot, and its checkpoints wait for it. A client
whose statement is refused so connects to the primary, which
INFORMATION_SCHEMA.REPLICAS names.

```sql
SELECT MEMBER, IS_SELF, ROLE, EPOCH, VIEW_NUMBER, IS_CONNECTED
    FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER;
```

```
               MEMBER | IS_SELF | ROLE    |                EPOCH |          VIEW_NUMBER | IS_CONNECTED
----------------------+---------+---------+----------------------+----------------------+--------------
                    1 | YES     | PRIMARY |                    0 |                    0 | YES
                    2 | NO      | BACKUP  |                    0 |                    0 | YES
                    3 | NO      | BACKUP  |                    0 |                    0 | YES
(3 rows)
```

EPOCH and VIEW_NUMBER name the view this node knows. A view's number
starts again at 0 in each epoch, so views are ordered by EPOCH, then
VIEW_NUMBER, and a view of a later epoch is the newer whatever its
number.

REPLICAS shows each member's ADDRESS too, as `db2.example.com:7423`,
and LAST_HEARD_MS, how long ago this node last heard from it, which is
null of the node itself. ROUND_TRIP_MS is the round trip of this node's
links to the member, smoothed over those measured as each link was
made, and null of the node itself and of a member no link has reached
([When the links are slower than the ticks](#when-the-links-are-slower-than-the-ticks)). A holder of MONITOR or OPERATOR sees every row
and column of REPLICAS, but ADDRESS, which is NULL to it
([Monitoring](11-monitoring.md#who-sees-what)). A holder of
REPLICATION_ADMIN sees all of it, ADDRESS too, as the owner does
([Who changes the group](#who-changes-the-group)).

On the primary REPLICAS shows how far each member lags it. LAG_LSN is
the positions of the log the member lacks of those the primary holds, as
the member's acknowledgements tell, and LAG_MS how long ago the primary
had appended a record the member still lacks, measured at the
primary's ticks. Of a member that keeps up LAG_MS is at most about twice
its true lag, and of one that falls behind it grows. Both are 0 of a
member that lacks nothing and of the primary itself. On any other node,
and of a consensus plug-in that does not tell them, they are null.

Every node shows on its own row where it stands. APPLIED_LSN is the
position of the group's log its database applied, the end of the log on
the primary, and COMMITTED_LSN the position it knows the log committed
through. Read
on each node, they tell how far each has come, a backup as the primary.
The rows of the other members show them null, as a node knows another's
position only as the lag the primary measures.

It is the owner's to read, and a holder's of REPLICATION_ADMIN. A commit
on the primary returns once a majority holds the change, so while fewer
nodes are up, commits wait.

The primary serves a statement only while a majority has lately
confirmed that it follows the primary's view. Each heartbeat the backup
replicas answer confirms it for half a view timeout, 5 ticks, so a
primary cut off from the others stops serving within that, before they
can choose another. A statement that finds the lease lapsed waits for
the majority to confirm it again, up to a view timeout, as a slow machine
can take longer than the lease to answer though every node is alive.
Only then does it fail with SQLSTATE 08006, a lost connection, so the
client connects again, and REPLICAS shows the node's own ROLE as
UNKNOWN. Every statement checks the lease, at every
isolation level, and time a paused process spent stopped counts against
it. REPLICAS
shows a node PRIMARY only while it serves within the lease, so a node
restarted in a view it last knew as primary shows UNKNOWN until it
serves again. A backup replica that still hears its primary takes no
part in choosing another, and a primary a majority answers is willing to
give way to none, so one node cut off alone does not move the group. It
asks again at each heartbeat it misses, and goes on once its links are
made again. A primary that no majority has answered for two view
timeouts falls silent, the first as long as a link may stay silent and
the second for the link to be made again. It sends the others nothing until a majority answers it
again or the group has chosen another. Members that join it, as a node
started for a member just added does, count as answering it once with
it they are a majority, so a group grown from one keeps its primary
however late its new node starts. So a backup
replica that still reaches it, but is cut off from the rest, stops
hearing it and takes part in choosing another, and a group in which
some member reaches a majority chooses a primary within a few view
timeouts, even when the links are cut in part and no side holds a
majority whole. The old primary serves nothing meanwhile, and
follows the new primary as a backup replica once its links are made
again. A node left asking for a later view than the group's, as one
restarted during a view change that never formed, is heard by the
primary once its links are made, and the group moves to its view, so it
rejoins.

A backup replica applies the log a little after the primary commits, so
a client that wrote on the primary and reads on a backup replica may not see its
write yet. A commit's completion carries the log position of its commit
record, to a client that asks for it ([The Native
Protocol](../client/05-protocol.md)). A session on the backup replica set
to read after it, by SET REPLICATION.READ_AFTER to that position, waits
before each statement until the replica has applied the log that far. It
waits at most STATEMENT.TIMEOUT_MS, or 30 seconds if that is 0. Past it
the statement fails with SQLSTATE TBR01, and runs nothing. A SET never
waits, so the setting can always be cleared to 0.

A node whose database is opened again, as it starts after a stop or a
crash, or as it stops serving as primary, holds what it held. The
records its group had committed that it had applied are applied again
as it opens, before it takes a login. A login made while it is being
opened, or one during which it was opened again, is refused with
SQLSTATE 08T02, never as a wrong password. The refusal passes once the
database is open. The client library and `turborel` connect again on
their own within their connect timeout, each wait twice the one before,
and one given several hosts tries the others in each round. A session
begun before it was
opened again fails its next request with SQLSTATE 08006, a connection
lost, so its client connects again. So does a statement it had begun
that changes the database outside a transaction, as CREATE USER, SET
DATABASE or CREATE INDEX does, if the change is not yet made as the
node begins to open the database again. The change is then made nowhere,
and the client finds on the primary whether to run it again.

The replica's life is told in the event log as `replica` events
([Diagnostics](08-diagnostics.md)). They tell the view entered and its
primary, the epoch entered and its members, this node serving, stopped
or removed, links to the other members up and down, and frames or
connections refused. Three jobs run the replica
([Background work](03-databases.md#background-work)). `turborel-replica`
hears the other members and keeps time, `turborel-replica-apply`
gives the database what the group committed, promotes it or opens it
again, and `turborel-replica-sync` makes the replica's log durable on
its disk. While the database is opened again, or the disk is slow to
make the log durable, the replica goes on hearing its primary and, as
primary, sending its heartbeats, so that work, however long, starts no
view change.

A member promoted serves at once, however large its indexes. A crash or
a view change can leave it holding part of an HNSW or DiskANN index's
graph, as the old primary was sending it the whole graph when it
stopped. That index is built again of its rows by the job
`turborel-index-rebuild` while the database serves, as ALTER INDEX
REBUILD builds one beside its writers, and every member following
receives the graph it builds. Until then INFORMATION_SCHEMA.INDEXES
shows the index with IS_READY NO and NOT_READY_REASON telling why, and
its approximate searches read the table, or fail as
VECTOR.APPROX_FALLBACK OFF asks. A build that fails is told there and
in the job's last error, and is tried again a second later. A database
recovered after a crash builds such an index the same way. The job
gives way to its table's definitions. A DROP INDEX, DROP TABLE, DROP
SCHEMA, ALTER TABLE or TRUNCATE TABLE meanwhile stops the build, waits
for it to let go, and succeeds, and the job builds the index again
afterwards if it is still there.

A replica whose log cannot be written, as when its disk is full,
stops taking part, and `turborel-replica`, or
`turborel-replica-sync` when making the log durable failed, tells the
failure (SQLCODE -915) as the job's. It then starts the replica again in place,
as starting the node would. Its log is opened again from its files,
the replica rejoins the group, and the database is opened again holding
what the group committed. While the disk stays full each try fails, the
journal's or the database's, and the next waits twice as long, up to 64
ticks of REPLICATION.TICK_MS. Meanwhile a login is refused with SQLSTATE
08T02, as the database is being opened again. Once the disk has room the
replica serves again and catches up with what the group committed, with
no restart of the server. A commit whose journal write failed is told
in doubt, SQLSTATE 08007, never rolled back, as the write may have
reached the disk before it failed and the group may still commit it.
The database takes no change from then until it is opened again. The
member steps down, and whether the commit holds is known from the
group's log once another member serves or this one serves again. A
client that sees 08007 reads on the primary of the view after whether
the transaction's changes are there before it runs it again.

A replica whose STORAGE.MAX_BYTES refuses a spill file as its database
applies what the group committed, or as it is opened again, stops
taking part in the same way. The refusal, SQLSTATE 53100, is told as a
`storage_refused` event and as the job's failure. The replica is started
again in place as after a full disk, each try waiting twice as long, up
to 64 ticks, and at once as its STORAGE.MAX_BYTES is raised, which it
looks at every tick while it waits. Once its database's opening again
has been refused so, a login there is refused with
SQLSTATE 53100, not 08T02, as the wait lasts until an operator acts. The
message says the database could not be opened again for want of room
under STORAGE.MAX_BYTES, and to raise the limit or free files, and the
job's failure says the same, so the operator sees that the opening
waits and not only that a spill was refused. A client passes to its
next host on 53100 and does not wait for this one. Once a try opens the
database, logins are taken as before. So a group whose backups met their limits loses its
quorum only until enough of them are given room, with no restart of a
server. A backup spills as it applies only what passes
MEMORY.WORK_BYTES, the records of a transaction its group has not yet
ended and the row changes it replays at once, or reads again from the
log since its last checkpoint as it is opened again. The checkpoints
keep that log within the room the limit leaves free.

## Commands on a replicated database

A replicated database is managed through its primary, in SQL.

- Users and the owner are managed by
  [CREATE USER](../sql/statements/create-user.md),
  [ALTER USER](../sql/statements/alter-user.md),
  [DROP USER](../sql/statements/drop-user.md) and
  [ALTER DATABASE](../sql/statements/alter-database.md) OWNER TO
  ([Users and Authentication](05-users.md)). A user's limits are logged
  with it, so every member holds them, and the member that serves
  enforces them ([Limits of a user](05-users.md#limits-of-a-user)).
- A group needs no session of the owner's beyond one that grants the
  roles. MONITOR and BACKUP are roles of every database, so a holder of
  USER_ADMIN makes a monitoring user and a backup user and grants them,
  and a holder of OPERATOR sets the operator's settings, holds the
  group read only and moves the primary ([Running the database without the owner](05-users.md#running-the-database-without-the-owner)).
  `turboreld user grant` works on a database no server holds, so not on
  a replicated one.
- Its files' formats are set by
  [SET DATABASE](../sql/statements/set-database.md)
  ([Encryption](07-encryption.md)).
- The group's members are changed by ALTER DATABASE REPLICATION MEMBERS,
  and its primary moved by ALTER DATABASE REPLICATION PRIMARY TO, below,
  by the owner or a holder of REPLICATION_ADMIN.
- The group is made read only by SET DATABASE DATABASE.READ_ONLY = 'ON'
  at the primary, by the owner or a holder of OPERATOR. It is logged, so
  every member holds it, and a backup promoted still refuses changes
  until it is turned off
  ([A read-only database](03-databases.md#a-read-only-database)).
- STORAGE.MAX_BYTES is each node's own, set by each member from its
  own `--set` or configuration file as it starts. Each member tells the others
  the room its limit leaves over the group's own links, again every
  heartbeat and at once as it changes. The primary refuses a change with
  SQLSTATE 53100 while any member has no room for it, so a backup's disk
  does not fill. A member that stops reporting, stopped or cut off, is
  judged by the last room it told, and one whose limit is raised has the
  primary take changes again within a tick. A member that takes no part,
  its replica stopped by a failure and waiting to start again, still
  tells its room, so its limit raised counts at once there too. A backup applies every change its group commits
  whatever its own limit, as the members must hold the same rows
  ([A storage limit](03-databases.md#a-storage-limit)).

The commands on a database's directory, `user`, `reseal` and `rekey`,
refuse one that is replicated, but two that work on a member stopped.
`user recover` gives the owner a new password through the group's log
([Recovering the owner's password](#recovering-the-owners-password)),
and `alone` takes a member out as a group of one
([Taking a member out as a group of one](#taking-a-member-out-as-a-group-of-one)).

A replicated database holds only tables whose state is in its directory
and its log, which is what a node fetching the primary's database
receives. A table of a plug-in's storage engine keeps its rows in the
plug-in's program, outside the directory, where no transfer reaches.
So a replicated database refuses to make one (SQLCODE -900, SQLSTATE
TBR02), and a database holding one does not start as a replica, is not
promoted and serves no transfer, each refused the same way, until the
table is dropped. The built-in engines' tables are all carried.

## Changing the members

The group's members are changed while it runs, by the owner or a holder
of REPLICATION_ADMIN ([Who changes the group](#who-changes-the-group)),
on the primary ([ALTER DATABASE](../sql/statements/alter-database.md)),
outside a transaction.

```sql
COMMIT;
ALTER DATABASE REPLICATION MEMBERS '1=db1.example.com:7423,2=db2.example.com:7423,4=db4.example.com:7423';
```

```
OK
OK
```

The literal names every member from then on, as REPLICATION.MEMBERS
does. Here `db3` leaves and `db4` joins. The statement returns once the
group has committed the change, which ends the group's *epoch*. The next
epoch's primary is the first of the new members by number, so a change
that drops the primary, or adds a lower number, moves the primary.

The node's REPLICATION.MEMBERS setting is its starting point only. The
log carries each epoch's members, and a node adopts the members the log
names over its setting. It tells the epoch it is in as an
`epoch_entered` event. INFORMATION_SCHEMA.REPLICAS shows the members of
the epoch the node is in, and its EPOCH.

A node is added by starting its server once the statement has returned,
with settings naming the new members and its own number among them. It learns
the group's state from the members as a new node does, and fetches the
primary's database. A member's number names it for the life of the group
and is never given again, so the next node added takes the next number.
The statement refuses a new member numbered no higher than
every number the group has given (SQLCODE -910), even one given to a
member since removed.

The statement returns once the group has committed the change. Its
session may instead fail with SQLSTATE 08006, a lost connection, as the
primary's epoch ends or its replica is started again before it learns
the commit. The change may then have been made or not. Connect again
and ask it again. A statement naming exactly the members the group has
is done at once and changes nothing, so asking again is safe whether or
not the first was made. While the first is still being entered the
statement is refused as a change pending, so ask once more after. INFORMATION_SCHEMA.REPLICAS shows the members
the group has. The statement never fails as if the change was not made
once the group was asked it.

Whatever the change, a group grown, shrunk or with a member replaced,
the primary's database is opened again in place as it enters the epoch
the change begins, as at any change of primary. Every session of it
ends, and its client fails its next request with SQLSTATE 08006 and
connects again to the same address. A login meanwhile is refused with
SQLSTATE 08T02 until the database is open, and the client library and
`turborel` connect again on their own within their connect timeout
([Several servers](../client/04-library-connections.md#several-servers)).

A member that leaves stops serving as soon as it learns it is no longer
in the group, told as a `removed` event. It learns this from the epoch
it enters, whose members do not name it, or from the members it can
reach, whose answers tell it of that epoch. This holds however few of
the new members are up, and for a member just started again at a new
address. Its database serves nothing from then on, neither a change nor
a read, and every statement is refused with SQLCODE -917 and SQLSTATE
TBR04, until its server is stopped. A backup refuses a change with
SQLSTATE 25000 instead, so a client tells a member removed from one not
serving as primary. The member still answers the new members' requests
for the state, out of its log and its retired database, until a
majority of them are in the new epoch, or one it reaches has seen a
change of the new epoch committed, and then answers nothing more. Its
directory is of no use to the group after that. Stopping its server
sooner is safe while the members the change kept are up, as they
finish the change without it.

Add or remove one member at a time, to a group whose members are all up
and caught up. A group with a member recovering and another joining at
once may not go on until one of them has caught up. A failed member is
replaced in two changes, one that removes it and one that adds the new
node under the next number. A new member joins by the answers of half
the members it is told of, rounded up, and one still joining answers
none, so the statement refuses a change that keeps fewer of the group's
members than that (SQLCODE -910). A group of one or two so grows by one
member at a time.

Each change is told to the event log as `reconfigured`, with the
members and `by`, the user who ran it
([Diagnostics](08-diagnostics.md)).

## Who changes the group

The owner changes the members and moves the primary, and so does each
user the owner grants the role REPLICATION_ADMIN, which every database
has. An operator who runs the group for its owner, or whose owner's
password changed, so replaces a failed member, grows the group or
shrinks it, and moves the primary, signing in as itself. The owner
holds the power with no grant.

The role is granted and revoked as any role, by
[GRANT](../sql/statements/grant.md) and
[REVOKE](../sql/statements/revoke.md), by the owner alone, to users
alone and without the admin option. The grant is logged, so every
member holds it, and a holder is let run the statements on whichever
member serves. A holder's power is read from the grants as each
statement begins, so once a revoke has reached a member, the holder's
next statement there is refused, though its session set the role. The
role permits ALTER DATABASE REPLICATION MEMBERS and PRIMARY TO and
nothing else of the owner's. A user without it, a holder of USER_ADMIN
among them, is refused with SQLCODE -104, SQLSTATE 42000
([Users and Authentication](05-users.md#managing-replication-without-the-owner)).

A holder can remove members until the group loses its majority, or move
the primary to a member far from its clients, as the owner can. Grant
the role as you would the owner's power over the group.

## Making a running database a group

A database a server serves alone from its directory is made a group of
replicas in place, with no backup, no restore and no new address. Its
owner, or a holder of REPLICATION_ADMIN ([Who changes the
group](#who-changes-the-group)), runs ALTER DATABASE REPLICATION MEMBERS
on it, outside a transaction, naming the node's own member and one member more
([ALTER DATABASE](../sql/statements/alter-database.md)). The node takes
the member of the lower number, at the host and port named for it. It
keeps its data, its directory and the address its clients connect to,
and becomes the one member and primary of a group of one. The other
member named is then added, as the statement adds members to any group,
so it takes a number above the node's own.

The node is first given the settings its links to the other members
need, as any member is, but REPLICATION.REPLICA and REPLICATION.MEMBERS,
which the statement gives it. These are REPLICATION.CA and the member's
certificate and key, or REPLICATION.TLS set to OFF on one machine, and
REPLICATION.LISTEN if it is to listen elsewhere than at the address named
for it. They are given as the server starts, as here, or set by SET
DATABASE while it runs.

```
$ turboreld --dir /var/db --keys keys \
    --set REPLICATION.CA=/etc/turborel/replicas-ca.pem \
    --set REPLICATION.TLS_CERTIFICATE=/etc/turborel/db1-member.pem \
    --set REPLICATION.TLS_KEY=/etc/turborel/db1-member.key \
    --set SERVER.TLS=ON --set SERVER.TLS_CERTIFICATE=/etc/turborel/db1.pem --set SERVER.TLS_KEY=/etc/turborel/db1.key
```

Then the owner, connected to it, names the first two members.

```
ALTER DATABASE REPLICATION MEMBERS '1=db1.example.com:7423,2=db2.example.com:7423';
```

The statement ends every session of the database, as the database is
opened again in place. The statement's own session ends once it
returns. A client whose session ended fails its next request with
SQLSTATE 08006, a lost connection, and connects again to the same
address. A login meanwhile is refused with SQLSTATE 08T02, as the
database is being opened again, and the client library and `turborel`
connect again on their own within their connect timeout ([Several
servers](../client/04-library-connections.md#several-servers)). The database
is recovered and closed cleanly, so its files hold every change, a
transaction left open undone. Its log is then replaced by the group's,
which goes on from the position the log ended at, so the positions of its
archive and its backups go on rising. Opened over the group's log, it
serves as primary once its replica has changed its view alone, a view
timeout later. The statement then adds the second member, and returns
once the group of one has committed that, told as `reconfigured`.

Member 2 is started as any new member is, over an empty directory, with
settings naming the two members and its own number ([Changing the
members](#changing-the-members)). It joins by recovery and fetches the
primary's database. Until it has, the group of two serves nothing, as
both its members make its majority, so reads and commits wait, and a
change made meanwhile is committed once member 2 has caught up. None is
lost.

A third member is added once member 2 has joined, by the same statement
on the primary naming all three, and started with settings naming the
three. It joins as member 2 did, and the group serves on meanwhile, as
members 1 and 2 make its majority. A member that fails as it joins holds
nothing back then, and started again over what it left, it joins. A
group adds members one at a time this way while it has fewer than three,
because a new member recovers from the answers of a majority of the
members it is told of, less one, and a member still recovering answers
none ([Changing the members](#changing-the-members)).

The node's directory names the member it took, in its file `member`,
written by one rename over the record of a database kept alone, so
the node started again is that member though its settings name no
replica. REPLICATION.REPLICA, if given, is taken over the file. A crash
while the statement runs leaves the database alone as it was, or a group
of one, never a state between, and the node starting settles which. The
commands on a stopped member's directory take the file's member too, so
`turboreld alone` and `user recover` run with the node's own command
line, which names no replica ([Taking a member out](#taking-a-member-out-as-a-group-of-one)).

Nothing changes if the statement is refused before the database is made
a group (SQLCODE -910), as when it names more than two members, the
node's links' TLS is not named, or its address is taken by another
program, or if the database could not be closed cleanly. A group of one
that does not serve within two view timeouts fails the statement,
saying so, and the statement is run again once it serves, to add the
other member. A database served beside the default is made a group the
same way, its node's settings given in the configuration file of its
directory. A node whose replication plug-ins serve it becomes a member
only as it starts, by its settings, and a program that embeds the
database has no server to make it a group, so the statement is refused
there as of a database kept by no group.

## Shrinking a group to one

A group is shrunk to one member by ALTER DATABASE REPLICATION MEMBERS
naming that member alone, on the primary. Name the primary itself, so
no other member takes over. The member kept is the next epoch's
primary, as the first of its members, and goes on taking changes. As
at any change of members, its database is opened again in place as it
enters the epoch, so its sessions end with SQLSTATE 08006, a login
meanwhile is refused with SQLSTATE 08T02, and clients connect again to
the same address
([Several servers](../client/04-library-connections.md#several-servers)). Every other member is
told `removed`, serves nothing from then on, and is stopped. Its
directory is of no further use.

The member kept stays a group of one, not a database alone. Its own log
makes its quorum, so it commits each change once its journal holds it
durably, as a database alone commits once its log does, and
INFORMATION_SCHEMA.REPLICAS shows it alone. Started again, it serves
alone from its log, whatever members its settings name. Members are
added to it again by the same statement, its directory unchanged, as to
any group. A group of one bears the loss of nothing, so take its backups
as of a database alone.

## Recovering the owner's password

The owner manages the group's members and its users, so a group whose
owner's password is lost cannot be changed in SQL. `turboreld user
recover` gives the owner a new password through the group's log, so
every member agrees and no row is lost.

1. Stop the group, or at least the member to run the command on. The
   primary is best, as it holds every change committed. A member stopped
   before the owner's password last changed holds an older one, and its
   recovery is superseded.
2. Run `user recover` on that member's directory, with the settings it
   is started with, the new password typed or read from standard input
   or `--password-file`. It is refused while a server holds the
   directory, and for a directory holding no journal of the group, as of
   a member that never ran. It writes the request into the directory and
   changes nothing else there.

   ```
   $ turboreld --dir /var/db --config /etc/turborel/db1.toml --password-file /run/secrets/owner user recover
   the owner's new password is staged: the group's primary logs it once this member runs again
   ```

3. Start the members again. Once the group serves, the member that holds
   the request asks its primary to log the new password, or logs it
   itself as primary. Every member applies it from the log, and a member
   down meanwhile applies it as it catches up. The member tells
   `owner_recovered` and removes the request, and the owner signs in by
   the new password at every member.

The member notes, as it starts and before it catches up from the
group's log, the password its own database held for the owner as it
stopped, the one lost. The primary takes the new one only in its place,
so a password the owner was given while the member was stopped
supersedes the recovery, and so does any given before it stopped that
the member had not yet applied. So a request asked again, as after a crash of the member, never
undoes a password the owner set since. If the member finds the owner's
password changed past the one it noted, it drops the request, telling
`owner_recovery_superseded`, and the command is run again.

A member may be stopped and started again while it asks, and asks again
until its own database holds the new password. The request is the
member's own, so a member started again from another directory knows
nothing of it.

### Where a recovery stands

The member keeps the outcome of its latest recovery after it removes the
request, in the file `owner-recovery-outcome` of its directory, and
shows it in INFORMATION_SCHEMA.OWNER_RECOVERY. It survives a restart of
the member, and the next `user recover` replaces it. STATE is STAGED as
the command writes it, ASKED once the member noted the owner's password
and asks, RECOVERED once its database holds the new one, and SUPERSEDED
if the owner's password changed first. STAGED_AT is when the command
staged it, and ENDED_AT when it was recovered or superseded.
RECOVERED_LSN is the position of the group's log the member had applied
as it first held the new password, the record that set it at or before.
No password or verifier is shown.

Only the member that staged the recovery decides it, so only it shows a
row. Every other member, and a member that staged none, shows none, as
here.

```sql
SELECT STATE, STAGED_AT, ENDED_AT, RECOVERED_LSN FROM INFORMATION_SCHEMA.OWNER_RECOVERY;
```

```
 STATE      | STAGED_AT                        | ENDED_AT                         |        RECOVERED_LSN
------------+----------------------------------+----------------------------------+----------------------
(0 rows)
```

A superseded recovery's password does not sign in, so the owner may not
be able to read the view. A holder of MONITOR or of REPLICATION_ADMIN
reads it as the owner does, and any other user sees no row
([Monitoring](11-monitoring.md#who-sees-what)).

The recovery material is the member's directory, which the command takes
only while no server holds it and only if it holds the member's journal,
and the member's own place in the group, as its node presents its
certificate to the other members. Whoever holds both holds every row of
the group, and could serve as its primary, so nothing more is asked.

## Taking a member out as a group of one

A group may be rebuilt from one member, its others lost or retired.
`turboreld alone` takes a member, stopped, out of its group, as a new
group of one that keeps its data, with no owner's session.

```
$ turboreld --dir /var/db --config /etc/turborel/db1.toml alone
the member starts as a new group of one as it next runs, REPLICATION.MEMBERS naming it alone
```

The member is then started with REPLICATION.MEMBERS naming it alone,
under its number. As it starts, its log enters the epoch after its own,
of it alone, and every change its log holds is committed. It serves as
primary once it has held a view change of one, tells `taken_out` with
the epoch, and removes the request. A member of a group of one already
is kept as it is, and only its request removed. It is refused for a
directory holding no journal of the group, and for a node whose
replication plug-ins serve.

The group of one takes changes, and grows again as any group does, by
ALTER DATABASE REPLICATION MEMBERS and new members joining
([Changing the members](#changing-the-members)). It keeps the highest
number its old group gave, so the members it grows to take numbers no
old member had.

The other members are of the old group still. One started again over
its directory links no member of the new group, which does not link it,
and serves nothing unless a majority of the old group runs. Run so, the
old group goes on apart, as another database. Retire their directories
once the group is rebuilt.

## Moving the primary

The primary is moved to a member of the operator's choice, before its
machine is taken down or to put it near its clients, by the owner or a
holder of REPLICATION_ADMIN or OPERATOR, on the primary
([ALTER DATABASE](../sql/statements/alter-database.md)), outside a
transaction. The member is named by its number. It is told to the event
log as `handed_over`, with the member and the user who ran it. A holder
of OPERATOR moves it with no password of the owner's, and sees the
members in REPLICAS, each address the null value, though it changes no
member
([Running the database without the owner](05-users.md#running-the-database-without-the-owner)).

```sql
ALTER DATABASE REPLICATION PRIMARY TO 2;
```

```
OK
```

The primary takes no change more, and waits until the member holds
every change it took, all committed. Then it stops serving and starts a
view change whose primary is the member, which every backup replica
joins at once. The statement returns as the primary stops serving, so
the old primary has stopped before the member serves, a few ticks
later, and no two serve at once. Sessions of the old primary fail with
SQLSTATE 08006, a lost connection, as at any view change, and a change
asked while the primary waits fails the same way. A client that
connects again finds the member serving.

A member is refused, the primary serving on, if it is no member, is the
primary itself, has not been heard from within the last lease, lacks a
change committed, or does not come to hold every change within a view
timeout (SQLCODE -910, SQLSTATE TBR03). The statement may be run again
once the member has caught up. A transaction whose commit was refused
while the primary waited may leave its database taking no change, each
change failing with SQLSTATE 08006. If the hand-over then fails, the
node starts its replica again in place, with no restart, as it does
after a full disk. A node whose replication plug-ins serve cannot do
that. Its server process exits instead, as when a plug-in fails, so run
such a node under a service supervisor that starts it again. Started
again, it recovers from its files and joins its group as a backup. Its backups change the view meanwhile, and a client
that connects again finds the primary of the new view. If the member is
lost after the primary has stopped, the view change goes on as any whose
primary is lost does, and after a view timeout the next member by view
serves. REPLICAS shows which, and the statement may be run again there.

## The log kept

Each node keeps the group's log only as far back as its own database
needs it. A checkpoint lets the records it holds go, except for
REPLICATION.RETAIN_BYTES of them, so a backup replica down for a while catches
up from the log of the others as it comes back. The log's segments in
`log/` are dropped as records go. Whatever goes, the node keeps the
group's view in what remains, so it never needs the others to tell it
where it stood when every node starts again at once, and every record
its database lacks, so a node killed with its group under load gives its
database the changes committed past its last checkpoint as it starts.
A node killed in a checkpoint starts too, whatever its role was, as its
tables become that checkpoint's only once the catalog records it, and
stay as the checkpoint before left them otherwise. Under the node's STORAGE.MAX_BYTES it
keeps at most an eighth of the limit so, whatever REPLICATION.RETAIN_BYTES
asks, and tells a `storage_retained` event as that bound begins to hold,
so a member further behind fetches the state instead
([A storage limit](03-databases.md#a-storage-limit)). Each node syncs a record to `log/`
before it acknowledges it to the group, whatever LOG.DURABILITY says,
since that setting bears on a database alone.

A node so far behind that the primary's log does not reach back to what
it holds fetches the primary's database instead. It fetches the files as
the primary's last checkpoint left them, with the log's records that
checkpoint is recovered with, over the same link, into `transfer/` in its
directory. It takes only the pages that differ from its own files and
copies the rest. Then it installs them in place of its own, told as a
`state_installed` event, and follows the log from there. A node whose
own log begins after the first record the transfer carries, as a
primary chosen while its database is behind, gives its database the
records its log let go as it installs, and keeps all of its own log. A
primary chosen so serves once its database holds the whole log it took
over, and tells a `serve_waits` event, a warning, with the view, where
its database holds the log and where the log ends, while it waits.

The primary serves the transfer out of its files, which no checkpoint
changes meanwhile, and a checkpoint due waits until the transfer is
done. Nothing stops on either node. The primary serves clients, and the
node fetching serves reads of what it held until the install. Started
again with a database far behind, a node fetches the state the same way.

What a node fetches counts against its own STORAGE.MAX_BYTES as it is
written, with room for the install's copy of it. A write that would pass
the limit is refused and told as a `storage_refused` event. The node
then lets what it fetched go, waits forty ticks, twice what the primary
keeps a transfer no one asks of, and begins the fetch again, so it waits
for room, as an operator raises the limit or frees files, rather than
stopping. Its STORAGE.MAX_BYTES raised or lifted meanwhile, it begins
again at once, with no restart. A `transfer_refused` event says which
member it fetches from, the bytes of the transfer, and `needs`, a limit
that would admit it, which counts the node's files with the room their
checkpoints keep and the transfer twice, as it is fetched and as the
install copies it into place. It is the least limit that admits the
transfer, as it leaves out what the refused fetch had staged. It is told as a fetch is first refused,
and at most once a minute after, but at once when the limit was raised
since. Raising the limit to `needs` lets the node catch up. The member
it fetches from takes a fresh transfer while the node waits, so a group
that wrote meanwhile may serve a larger one. The node is then refused
again at the limit raised, and a new `transfer_refused` event gives the
`needs` of the larger transfer at once. A transfer of a plug-in is counted and waits the same
way.
Whatever a killed node left in
`transfer/` is removed as it starts.

A node installs a transfer only once every file it fetched holds its
whole length, and only then replaces its own files. A transfer that is
not whole is let go and fetched again after forty ticks. A view change
during an install begins no other fetch until the install ends. A node
stopped part way through an install, by a crash or a failure, keeps a
file named `remade` in its directory. As it starts again, or as its
replica starts again in place, it makes its database anew there,
holding nothing, and fetches the state again. The file `remade` stays
beside the new catalog until the database holds a record of its group's
log, so a node stopped and started again meanwhile knows its database
was made anew. Until the state is installed, or the group's log from
its first record replayed, the node refuses every login with SQLSTATE 08T02, saying it awaits its group's
state, never as a wrong password, and counts no failed login. A client
connects again on its own within its connect timeout, as it does while
a database is opened again, and tries its other hosts meanwhile.

A node never makes its database anew over its files otherwise. Where
its log was lost and holds less than the last checkpoint of its files
needs, as when `log/` was removed by hand, its files cannot be opened.
It keeps them as they are, opens none of them, and tells a replica
event, `log_lost`, an error, with where its log ends and what the
checkpoint needs.
It then serves nothing, not even reads, refuses every login with
SQLSTATE 08T02 as a node made anew does, and fetches the group's state,
which it installs whole as a new member does. Given the group's whole
log from its first record instead, it makes its database anew then and
takes the log. If no member holds the state, as when every member lost
its log or the group has one member, the node waits so and never serves
an empty database. Its files are then restored from a backup, or its
directory removed so it joins again as a new member does. A
directory that holds the log in `log/` but no `catalog.0` or
`catalog.1`, as when they were removed by hand, is refused with SQLCODE
-910, as the node starts and as its database is opened again in place,
so the node stops rather than serve or hand out an empty database. Its
files are then restored from a backup, or its directory removed so it
joins again as a new member does. A node also never serves the state of
a database that holds less than its log let go, as a node installing it
could take nothing after it, and never installs one whose records end
before its own log begins, as its database would lack the records
between.

Each refusal is told as a `state_refused` event, a warning, with the
member asked or asking and why. The reason begins `behind` on the node
asked, which tells where its state's records end and where its log
begins, once until they change. It begins `not whole` on the node
fetching, which tells what it found, or `before`, which tells where the
state's records end and where its log begins. Either way the node
fetches again after forty ticks. A node that refused a state as
`before` asks the member for a checkpoint, which the member takes
before its next transfer, so the node is served the next time, even in
a group that writes nothing and takes no checkpoint of its own. A
member of a release without asked checkpoints is not asked, and serves
the node once a checkpoint of its own comes due.

## Seeding a new member

A new member fetches the primary's whole database as it joins, which for
a large database is long and loads the primary. It may instead be
seeded from a backup of the group and the archive of its log
([Backups and Recovery](10-backups.md)). Its server is started, as any
new member's is, with two settings more. REPLICATION.SEED_BACKUP names
the target of the backup, whose newest backup is taken, and
REPLICATION.SEED_ARCHIVE the archive, as ARCHIVE.TARGET names it on the
members. A backup and the archive taken on any member serve, as every
member's log is the group's. They are read only if the node's directory
is not there yet, so a node started again is not seeded again, and are
refused for a node started with `--owner`.

The newest backup's files are made in a staging directory beside the
node's, which first records a member in its file `member`, its log's
records then the archive's past it are written to the node's `log/`,
and the directory is renamed into place. A crash
meanwhile leaves the staging directory, which the next start removes.
This is told as a `seeded` event, with the backup and the last log
position the database holds. The archive is read until its first gap.
The node then joins as a new member does, and its records are checked
against the primary's log. It takes the changes after them from the
primary's log. If that no longer reaches back to what the node holds,
as when the archive left a gap, it fetches the primary's database after
all, taking only the pages that differ from its own.

A node seeded from another group's backup holds changes the group's log
holds otherwise, or changes past the end of the group's log. It is
refused as it recovers, told as a `foreign`
event, and serves nothing until its server is stopped. Its directory is
then removed and the node started again with the right backup.

## See also

- [ALTER DATABASE](../sql/statements/alter-database.md)
- [Replication and Archive Plug-ins](../client/13-plugins-replication.md)
- [Backups and Recovery](10-backups.md)
- [Spreading Queries](13-spreading.md)
- [Appendix C: Settings](../appendix/c-settings.md)
