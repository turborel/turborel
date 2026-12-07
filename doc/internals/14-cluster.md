# 14. The Cluster

A Turborel cluster splits a database's work over three kinds of node.
Log nodes keep the log, page nodes keep the pages, and compute nodes run
the statements and keep nothing of their own. A database written this
way is a range, and a cluster holds many ranges, each with one writer,
so writes to different ranges commit on different nodes. This chapter
says what each kind of node holds, how a writer is fenced and its
commits kept honest, how a compute node starts with no data moved, how
a transaction over several ranges stays serializable, and how the whole
is tested.

## 14.1 Three kinds of node

The split gives each kind of node one job, so the log, the pages and
the statements grow apart (D3100). Each node is a `turboreld` whose node settings name its part (D3104).
CLUSTER.ROLE is LOG, PAGES or COMPUTE, and NONE, the default, leaves a
database as chapter 12 describes it. The settings are node settings,
taken as the database opens and never kept, so a node is what its
command line says and two nodes never disagree about a kept value.

A log node holds one VR group (12.3) for each range, its members the
log nodes CLUSTER.LOG_NODES names. A member holds the log and nothing
else. A page node follows ranges and keeps each in a store (9.9). A
compute node writes the ranges it is given, each a database of its own
opened from the page nodes and the log nodes, its own files in memory
(14.13).

The nodes speak the replication protocol (D1621), secured as a replica
group's members are, and no format or protocol version changes. What is
new is frames on a service link and three kinds of record a VR log
carries as it carries any bytes (12.1).

## 14.2 The log service

A member of a range's group is the replica driver (12.2) over a relay,
its standby (D3101). The relay holds no database. Each record of the
group's log is tagged. A client's record is a compute node's log record,
opaque here as everywhere. A claim names a writer's nonce and the
address clients find it at. A floor is a position below which a page
node holds the range in a checkpoint. The claim's position is its epoch,
so epochs are ordered as the log is and no counter is kept beside it.

The relay appends a writer's records only under the epoch in force and
refuses the others as fenced. Since the claim and the append are ordered
by the one log, a writer once claimed past appends nothing more, which
is the fencing a range needs and the reason the claim is a record and
not a message. An append names the writer's nonce beside its epoch, and
the relay refuses it as unsettled while the claim is not committed,
whatever the client does. A position names one record only once it is
committed, and a claim a later view replaced leaves its position to
another writer's. The relay keeps the claim in force, the floor and the
position it holds the log through in a file of its own, so a member
opened again knows them without reading its journal through. As a
backup it is given the committed records and takes the claims and floors
among them.

A log node takes every link at one listener (D3103). A member's link is
handed to its group's transport by the group its offer names, and a
service link carries requests and answers, each handled on a blocking
thread, so a sync that waits holds no I/O thread. A group is made only
when every log node answers that it holds none, so two nodes that
disagree never make it twice.

The listener knows the certificates at both ends of a link secured by
mutual TLS, and a certificate's subject alternative names may bind its
holder to ranges as URIs `turborel:range:N` (D3590). One naming none
binds to nothing in particular. A request, and a member's link, of a
group either certificate does not bind is refused as UNBOUND before the
node sees it, so the check is the listener's alone and the relay and
the page service need not know of it. The asker's certificate names its
roles as URIs `turborel:role:NAME` too (D3761), and the listener takes
each request only of a role the table in `cluster/roles.rs` names for
it, a member's link of a log node's alone, before it looks at ranges.
Unless CLUSTER.CERTIFICATES is OPEN the listener takes no certificate
naming no role, nor one of a compute node or follower naming no range,
and is made over TLS alone (D3760). Each node checks its own certificate
the same way once as it starts. STATUS alone is taken whatever ranges the
asker's certificate binds, and of a log node too, as it tells only who
writes a range and every node asks it to send a client on to the writer
(D3880). The node's own certificate binds it still.

A page node's seed claims its range, appends and syncs, which are a
compute node's requests. The listener takes them of a page node's
certificate binding the range only as a seed's (`cluster/roles/seeds.rs`,
D3881). The claim is taken only of a group whose status shows no claim
in force, so no writer is fenced, and the listener keeps in memory the
epoch and nonce of each claim a seed took through it. An append is
taken only under such a claim, and a sync only of a group so claimed.
The relay takes appends only under the claim in force, so a writer's
later claim fences the seed as any. What the listener keeps is lost as
it starts again or the primary moves, which refuses the seed's next
append, and the page node undoes the seed and begins it again, so a
loss refuses and never widens. The one claim of a page node's that
fences a writer is ORDERED, of a restore in place, taken only by the
writer's own order and kept as a seed's is (14.12).

A group's files lie in the directory the log node's own database opens
from, and are kept through that database's file system made only to
count, so its STORAGE.MAX_BYTES bounds them (D3425). A journal write is
never refused, as a member holds what its group commits. The serving
member's node admits a client's append against its limit first and
refuses one with no room as FULL, before the group takes any of it. A
group's transfer stages through the staging file system and waits for
room as a replica's does. A member whose journal write fails all the
same, of a full disk, halts, and its node's job starts it again in place
from its files as a replica's does, its relay opening again as it stands
(D3642).

## 14.3 Writers, syncs and doubt

A compute node's database writes to a log over the service
(`cluster/service_log.rs`), the core's log contract (8.1), so the core
neither knows nor cares where its log is (D3105). It appends to the
primary and is told the positions and the view. It then asks for the
records to be committed.

A position alone does not say whose record is there. A primary of a
later view may have replaced records the old primary appended and never
committed. So a sync names its view, and only the primary of that view
answers it (D3102). Any other refuses it as in doubt. Nor does the
group's committed position say a record is the writer's, as a later view
may have reached it with another record in its place. The log keeps each
record's view and bytes until it is known committed (`Unsynced`), and a
sync through a position asks each view whose records it covers. A sync
refused as its view ended is settled from the log, as a lost append is
(below). The log before a committed claim is fixed, as a committed
record survives every view change, so each record of the view that
ended is committed if it stands at its position there with its bytes
(`ServiceLog::view_settled`). A view change that kept the record, as one
with no fault does, so leaves no commit in doubt. If one does not stand
there, or the log cannot be read through the fence within the wait, the
database holds the commit in doubt as a replica holds one (D25),
refusing changes until its node resolves it by claiming again and
reading the log. A group's creation is asked again of a node whose link
failed, as a node holding the group answers it done.
An append is asked once, since asked again it could be appended twice.
Status, reads and syncs are asked again within the writer's wait,
CLUSTER.LOG_WAIT_MS, of each node in turn. A member holds a sync half that wait at most
(`LogMember::waiting`) and then answers with the log as it is
(`Driver::synced_within`), so a group that cannot commit holds no thread
of its node and the node stops at once. The writer asks again while it
is told a position short of its record, and short when its wait ends,
the record is in doubt, never committed.

An append whose answer is lost may have been taken, and the database
told it failed would roll back a transaction the log commits. So the
writer settles it before it answers (`service_log/settle.rs`, D3115).
It fences the append by its claim taken again, or by another writer's
later claim, reads the log through that claim, and tells the append
done where its records stand, or failed.

A client finds a range's writer by the claim. A log node's status of a
group names the address of the claim in force, so a writer started
elsewhere is found once it claims.

## 14.4 The page service

A page node opens each of its ranges as a following database (12.4) on
a store file system whose objects are in its store (D3106). Its local
files are in memory, so it keeps nothing the store does not. Each
range reads its store through a cache of its own, and the ranges share
the node's STORAGE.CACHE_BYTES evenly, each share reserved of its
memory budget and moved within a tick as ranges come and go (D3920). It
reads each range's log CLUSTER.REQUEST_BYTES at a time, a size the
catch-up benchmark chose (D3922), and replays
each range's committed records through the core's standby contract, the
one replay of chapter 8, and checkpoints as any following database
does. A following database on a store keeps its checkpoints as a primary
keeps them (9.9), for CLUSTER.KEEP_SECONDS, and lets go of its log only
before the oldest one kept. The page node tells the log service the
floor, the start of that oldest checkpoint, so the logs keep every record
a kept checkpoint needs and no more.

It serves the store's objects of each range and pins the newest kept
checkpoint for a compute node, answering its manifest. The store may be
several, each set of ranges CLUSTER.RANGE_STORES names in a target of
its own, behind one target that sends each object to the store of the
range whose space holds it (D3762), so the page service sees one store
and ranges of different owners share no credential. A range is placed
in the store the setting names as its first object is named, and stays
there while the node runs. The node takes the setting again at each
tick, so a range opened later goes where the setting says as it opens,
and a change that would move a range placed is refused and told
(D3763). Killed and started again, it opens each range from its store
and follows from there. A range's pages are durable in its store, and every change after
the newest checkpoint is durable in the log, so neither needs the other
to be replicated twice.

## 14.5 Stateless compute

A compute node claims its range, which fences the writer before it, and
pins the newest checkpoint a page node keeps (D3107). It opens the
database to follow from a store over the page nodes
(`cluster/pages_target.rs`), which reads each object of the pinned
manifest from a page node as the database first needs it, and keeps
every object it writes in memory. A list leaves out every manifest after
the pinned one, so the node's own claim of the space (9.9) begins past
it, and no object of the page node's is changed or removed. It replays
the log through its claim and is promoted, its log the service's. A read
answered by a log node behind the group tells the log committed short of
the claim, and is asked again a tick later rather than taken for the end
of the log, so the node holds every record the writer before it
committed (`cluster/follow.rs`, D3114). A node whose try to serve again
fails, with its database reopened and so reporting no failed log, notes
that it does not write and tries again at its next watch (D3116).

So a compute node starts, serves and stops with no local state, and one
is added, removed or replaced with nothing moved but the pages it reads.
A sync that fails leaves the database refusing changes. If the claim in
force is still the node's, it claims again, reopens in place, replays
and serves. If another writer claimed since, the range is that writer's
and the node stops.

The objects a compute node reads are kept by its page node for
CLUSTER.KEEP_SECONDS after a newer checkpoint, so a writer that lives
longer than that reads pages that may be gone. Its node is started again
within that time.

## 14.6 Ranges and transactions over them

A range is a database of its own, written by one compute node (D3108).
Nothing on a single range's path differs from a database alone, so a
transaction within one range commits as chapter 7 describes.

A connection reaches its range's writer through any compute node
(D3610). A Hello that asks for the capability `range` names the range in
its attribute `range`. Whether the node writes that range is asked of
its writer as it stands, not of the role its settings started it in
(D4100). A compute node and a standby that took its range each have a
writer, whose restorer the database holds, and the restorer tells the
range the writer writes as it stands (`Database::written_range`), none while it
restores the range or once another writer fenced it. A node whose
writer writes the range serves the connection, entering it into the
range's database `RANGE_n` (D4122). Any other asks the
log nodes for the range's claim, by STATUS, which any node's certificate
may ask of any range (D3880), and refuses the connection with SQLSTATE
08T03 before sign-in, the claim's leader, the writer's CLUSTER.ADDRESS,
its detail (D3611), or with 08004 if the claim names no address, as a
range restored in place is claimed. The client connects there. The node never carries
the session on, since the range's users and the channel binding of its
sign-in are the writer's.

A compute node or a follower whose range keeps a row in a table BOUNDS
of any schema refuses, before sign-in, a Hello that does not ask for
`range` and enters the range's database, with SQLSTATE 08T04 (D3619).
The check is of the database the Hello enters, so one naming no
database is checked in the node's default range, which it enters
(D4260), and one naming the node's own database is not, as it keeps no
range. Such a client reads no bounds and would write keys the range
gave away. The node reads its catalog and
the table's count of rows, so no format changes for it.

A key reaches its range by the ranges' bounds (D3612, D3613). A range
of a spanning database keeps its own bounds (`span/bounds.rs`), its
state, its keys from its least up to the one past its last, its
neighbours below and above, the peer of a hand-off and the keys it is
handing. Each change of them is a log record of no transaction, synced
before it is made (`log/record/ranged.rs`, D4190), which recovery and a
replica make again, and a checkpoint's image keeps them. A write of a
key the range does not hold answers the range toward it, and the node
learns.

Keys move by hand-offs (D3789, `db/rollback/branch/handing.rs`), run by
the writer of the range giving them after Albatross's live migration.
The writer notes where the oldest open transaction first wrote, copies
the rows of the keys in a transaction of its own whose branch on the
target writes them (`handing/moved.rs`), then reads its log on from the
place noted, sending again each row a record changed, until a reading
sends less than a batch. Each reading goes on from where the oldest
transaction open as the one before began wrote first, so a change still
uncommitted as its row is read is sent again. A branch over ranges
writes its records with its prepare record and notes no first, so the
place is taken only at a moment none is prepared, and a reading while
one is goes on from where the one before did. A transaction writes its
records with its commit record and notes no first either, so the rows of
each reading are read once every commit given a timestamp before its
place is durable. The cutover closes the target's bounds lock and
then its own (`span/gate.rs`), each once no transaction holds it and no
branch is prepared there. A transaction enters its range's lock as it
begins (`Bounded`, `txn/reuse.rs`) and leaves as it ends, and a branch
another range opens while the lock is closed is refused with SQLCODE
-911. Under both locks the source sends the last changes, logs its
bounds handing the keys, deletes their rows and commits over both
ranges, so a key is served by one range at every moment. The target then
takes the keys, and the source forgets them. A cut short hand-off is
ended by the next one (`handing/resumed.rs`), by whether the target
holds the keys or the source still holds their rows. A split, a merge
and a move of a boundary are each one hand-off of the keys at one end of
a range (D3790, `handing/statements.rs`). A range made new takes its
source's catalog first (D3791, `db/rollback/branch/ranged.rs`). The
source closes its own bounds lock for that moment, so no definition is
open on it, and logs its bounds naming the new range its peer before it
sends the catalog, so every definition after reaches the new range too
(D4240, `handing/joined.rs`). At the cutover the two ranges' catalogs
are compared by a fingerprint of what every range holds alike, and a
target holding another undoes the hand-off. A range told to take a
catalog it holds already takes it as done (D4241,
`db/snapshot/fingerprint.rs`). A range merged away is forwarded, never
given keys again (D3617). The messages between the writers are HAND and
HANDED on a range link of their own (`span/wire/hand.rs`,
`handing/control.rs`, `handing/served.rs`).

A transaction over several ranges is run by its client, by timestamps,
intents and one range's record of its outcome (D3109). It takes a timestamp from the client's hybrid
clock, past every timestamp the client has seen. A key holds its value,
the timestamps of its last write and its latest read, and at most one
intent. A read below the key's write is refused, and a read raises the
key's read timestamp. The commit records the transaction PENDING at its
anchor, the first range written, then prepares each range written,
whose intents are written only at a timestamp past each key's write and
read. A range that read a key later pushes the transaction, which reads
every key again at a later timestamp and prepares again if each holds
what it read, and else is refused. The anchor then records it COMMITTED
and the client is answered. Intents are resolved after, and by any
reader that meets one, by the anchor's record. A record left PENDING
past its deadline is aborted by the first reader that meets it, so a
coordinator that dies blocks no one for longer, and only the anchor
decides.

Each step on a range is one SERIALIZABLE transaction of its database, so
two steps on one key are ordered by the certification of 7.8. A
conflict on a key orders two transactions as their timestamps do, or one
of them is refused, so the transactions committed are serializable in
the order of their timestamps. A range never
validates a write below a timestamp it has already read at, and the push
is how a transaction meets that rule without being refused.

## 14.7 Failures

A log node lost leaves its groups serving while a quorum stands, as
chapter 12 says. A page node lost leaves compute nodes serving the pages
they hold in their caches, and reads of others fail until it is back.
A compute node lost leaves its range unwritten until another claims it.
Its commits answered as synced are in the log, and those in
flight are in doubt to their clients. A transaction whose coordinator
died after its anchor recorded it holds its intents until a reader
aborts it past its deadline, or finds it committed and applies them.

## 14.8 How it is tested

The log service runs in the simulator of 12.9, each replica the real
driver over the real relay, writers speaking through the real wire and
the real handler with requests and answers lost. Every record told
synced must be committed once, none twice, each after its writer's claim
with no other between (`simulate_service`). The nodes run in one process
over loopback, and as processes killed outright and started again while
clients run transactions over ranges, whose histories the checker of
12.9 reads for every anomaly SERIALIZABLE excludes.

A page node and compute nodes run over the simulator's log group too,
all on one thread. The nodes wait by the simulator's clock
(`cluster/clock.rs`), whose waits move the world on, and run no thread of
their own. Their steps and their databases' jobs run at each turn in an
order the seed draws (D3113). So a seed runs alike each time, a failure
names its seed, and a sweep of seeds covers what one run misses. Every
row whose commit is answered must be held by the compute node, by the
page node that follows it, and by a compute node started in its place.

## 14.9 Ranges changed, seeded and followed

A page node keeps a map of its ranges, each with a thread of its own,
and changes it while it runs (`cluster/pages/live.rs`, D3602). A range
taken on is made and opened as one named at the start is. A range let
go has its thread joined and its database closed, and keeps its pages
and log, so letting go and taking on again is how a range moves between
page nodes. A drop lets go, removes the range's space from the store,
and asks every log node to drop the group (service request DROP, D3603),
each member stopped and its journal removed. A drop not answered by
every log node is asked again, and every step of it is harmless twice.
The node's watch reconciles the map with CLUSTER.RANGES and
CLUSTER.DROP_RANGES when either changes, and the same holds across a
start, so a range a start leaves out is let go and only a drop
named removes one (D3744). A drop is recorded in the node's directory
before it begins and once it is whole, as the seed is below, and the
watch then empties CLUSTER.DROP_RANGES, so a start or a reload giving
the setting again does not drop a range made since under the same
number (`cluster/pages/drops.rs`, D3981). A start under a drop done
empties the setting before the node's settings are taken, and a crash
mid-drop leaves the record saying it began, so the next start finishes
the drop whatever the setting says. A compute node and a follower
ask every log node, every few seconds and whenever their log fails,
whether one holds their range, and stop once each answers that none
does (D3605).

A range made new may be seeded from a backup and an archive
(`cluster/pages/seeded.rs`, D3600). The records of a backup and its
archive cannot become the range's log, as a log's positions are its
group's and a file log's are not one by one. So the page node restores
the backup through the archive into the store, as a restore into a store
does, its space marked until it is whole (D3591),
keeping in memory the records the restore writes of its own, those its
recovery and its last checkpoint log, numbered one by one past the
archive's last (`Database::restore_kept`). The database recovers from
that checkpoint through them alone. The group is made with its log
beginning at a base just before them (service request CREATEAT, D3601),
each member's consensus, journal and relay begun there as though the
records before are delivered and let go. The page node claims the
group, the claim taking the position after the base, and appends the
records at their own positions, so the range's log and its checkpoint
agree. Its certificate is taken for the claim and the appends only as a
seed's (D3881). A restore records its directory standalone (D3670), but one
whose records are kept for a range's log records it a member's, as the
range follows its log. The restore's space is renamed to the range's
only then, so a seed cut short leaves no range to open, and is undone and seeded anew.
A compute node pins a checkpoint before it claims (D3604), so no writer
claims a range while it is seeded. The seed recovers to the archive's
end or to the target the seed settings name, read as a restore reads
its own (`cluster/seeding.rs`, D3608), and settings that break its rules
are refused before the node changes anything. Once the range
is in place the page node tells what the restore did through its sink,
as a restore by the server program reports it (D3609).
The seed settings apply to every range made new while they are set, so
the page node empties them once every range it took on under them is
open, through the path a statement giving each its default takes, and
tells it (`cluster/pages/emptied.rs`, D3980). They are the node's and
kept nowhere, so a record in the node's directory says whether a seed
of them began or is done. It is written before each seed begins and
after the emptying, staged and renamed so a crash leaves one whole. A
start under the settings of a seed done empties them before it takes
on any range, and a crash during a seed leaves the record saying the
seed began, so the next start seeds the range anew and empties the
settings only after. The configuration file sets a seed setting, or
CLUSTER.DROP_RANGES, again only as its line changes, so a seed or drop
done is not set again by a reload.

A follower opens its range as a compute node does, from a pinned
checkpoint over the page nodes, its log the service's, and never claims
(`cluster/follower.rs`, D3606). Its database stays following, so the
core refuses every change on it. It replays through the group's commit
before it serves and then each tick, by the same read a compute node
catches up with. A page node reports each range it keeps as OPENING,
SEEDING or KEPT, and CLUSTER_RANGES shows SEEDING beside the states
D3552 gives it (D3607). It shows no log primary or view there, as it
reads the log from any log node (D3745).

## 14.10 Followers beside the writer

A follower stands beside the writer in two ways, both carried by the
group's primary on the log nodes, which is where every node of a range
already meets (`cluster/logs/followed.rs`). Neither is written to the
group's log. Each tick a follower that takes parts or stands by sends
FOLLOW, naming a number of its own and the address of its hub, and the
writer sends FOLLOWERS, naming its nonce (D3740, D3741). The primary
keeps each follower for a lease of the view timeout and answers the
writer with the addresses heard within it. It notes when it last heard
the writer of the claim in force, and answers a follower's FOLLOW with
HEARD, the milliseconds since (D3742). A claim it has not heard its
writer under counts as heard when it first sees it, so a new primary
never makes a writer look silent.

The writer registers a spreader over the followers so learned
(`replication/ranged.rs`), and the core spreads a query's parts as it
does over a replica group's members (chapter 12). A part's link is a
connection to the follower's hub, the same hub type log and page nodes
use (`replication/net/hub.rs`), which routes the parts' hello to the
follower's database, taking it only of a compute node's certificate
binding the range, as it takes FOLLOWERS of the writer's and FOLLOW of
a follower's (D3761). A follower replays the same log at the same
positions as the writer, so a part's snapshot and position mean on it
what they mean on the writer, and the core's wait for the position
decides whether it serves or declines.

A standby is a follower that takes the range once HEARD reaches twice
the view timeout (D3743). Its database is following, its log a
`ServiceLog` that has never claimed, and its store the one it pinned, so
taking the range is a compute node's start with the opening left out.
It claims through that log, replays from what it replayed through the
claim and is promoted (`Writer::take_over` in `cluster/compute.rs`).
Its restorer is given its database once the claim stands, so from then
on the standby serves a connection naming its range (D4100).
From then on the follower's watch runs the writer's watch, so a failed
log, a fence or a drop is handled as on any compute node. The claim is
what makes the change safe. The writer before is fenced at the log
nodes, so nothing it commits after the claim is taken, and the standby
replays everything committed before it. As it claims and appends as a
compute node does, a standby starts only if its own certificate names
the role compute beside follower (D3761).

The database settings given a follower or a standby at its start are
its own database's and its default range's, never another range's
(D4070, narrowed by D4125 and D4262). Each range's database is given the
node's settings and the member TLS's, and holds the values its log
holds. The default range takes before it opens those read as a database
opens, and what waits until the node writes it, by the wait a replica's
program runs until it serves as primary, is the rest of them, logged,
and then the range's owner `--owner` names. A standby writes once it
takes the range, and a follower that only reads never does. A reload
takes the node's settings alone, so it leaves a database's as its log
holds them (D4103).

## 14.11 Copies of a range and each range's keep

A copy of a range is a range of its own (D3730). The compute node's
store cannot make it, since what the node writes lasts only in its
memory, so its store target hands a copy whose directory is a range's
to the page node by the service request COPY, naming the range, the
copy's number and its point (`cluster/pages_target.rs`), and refuses
any other as before, as it would be lost with the node. The hub checks the certificate's binding of
both ranges, and on a closed node the range copied alone, since the
copy derives the new range from authority the writer holds and gives it
no right over the new one (`Admission::derives`, D4080). The page node
takes the copy only as a range it neither keeps, names nor drops,
checked under the lock each copy holds until it names the range. The page node makes the copy in its store as a store copy
is made, a descriptor and a first manifest that share the range's
checkpoint, pinned by the range's manifest (`cluster/pages/copied.rs`).
It first learns the range's commit from the log nodes, so the log the
copy reads through reaches it, and a copy as of the end holds every
commit answered before the copy is asked.

The copy's log is a group of its own, as a seed's is. The page node
settles the copy, recovering it through the parent's records kept
in its branch-log object, beginning its timeline and taking its first
checkpoint, while it keeps the records the opening wrote in memory
(`Database::settle_copy_kept`, D3731). The copy's first manifest names
none of the parent's member file, which is the node's own, so the copy
is opened alone though its parent follows a group. The group is made just before
them, only if no log node holds it, and the page node claims it and
appends them at their own positions, as for a seed (D3601). The claim
must be the group's first, which the log nodes order, so a copy that
fails drops the group only if it took that claim and otherwise leaves
it to the copy that made it (D4081). The copy's space is marked from the
first step to the last, as a restore's is (D3591), so a copy cut short
is opened by no node, and the next asking for it drops its group and
removes its space, through the parent's file system so the pin goes
with it, before making it anew. Last, the page node takes the copy on
and names it in its own CLUSTER.RANGES. Page nodes may share a store,
and a mark cannot tell a copy cut short from one another node is making,
so a copy is made only while its node owns it, by an object naming the
node that the store makes only where none of its name is (`owned.rs`,
D4082). A node undoes only a copy it owns, knowing its own by a name kept
in its records, and a copy made or given up lets its ownership go. No
lease is taken, since the store checks no fencing token that would stop
a node held past one, so a copy left by a node gone for good waits for a
drop of the range, which removes its ownership with its space.

A copy reads its parent's objects, as a store copy does, so the page
node serves a range the objects of each space it descends from as well
as its own (D3732). The chain is read from the copies' descriptors as
the range opens. A range is not dropped while it has copies, and a copy
dropped unpins its parent's checkpoint through the parent's file system
(D3737). A restore point is found by name in the log from the oldest
checkpoint kept, when no kept checkpoint names it, since a compute node
takes no checkpoint of its own to note it in (D3738). A copy is made
only as a range CLUSTER.RANGE_STORES keeps in its parent's store, since
its files are the parent's objects and a store apart would read another
owner's (D3739).

Each range has its own keep, CLUSTER.RANGE_KEEP_SECONDS's entry for it
or else CLUSTER.KEEP_SECONDS, given its database as the default of
STORAGE.RETAIN_SECONDS, unlogged, so a following database takes it and
the sweep of its store keeps its checkpoints that long (D3733). The
floor a page node tells the log nodes is the start of the oldest
checkpoint taken within the keep of the newest, so a checkpoint kept
only for a copy past the keep holds back no record of the range's log
(D3734). CLUSTER_RANGES on a page node shows each range's keep, the
bytes its newest manifest names, and its history's bytes as its sweep
counted them (D3735). A compute node's store target keeps no history,
so RETAINED_HISTORY counts none there rather than the zero of a store
it does not have (D3736).

## 14.12 A range restored in place

ALTER RANGE restores a range in place as of a point (D3750). The compute
node's restorer, a `RangeRestorer` it gives its database, makes an
order, 32 random bytes, claims the log with no address and a nonce made
of the order, which fences the node itself, and asks the page node by
the service request RESTORE with the order (`cluster/compute/restore.rs`).
The page node does the work (`cluster/pages/restored.rs`). The range's
log only grows, and the group's positions are never taken back, so the
history undone stays in the log and a mark says it is undone. The mark,
record kind 36, names the branch, the position restored to, and the
records from just past the branch to the mark are of a history no
reader follows (D3751). A read that crosses a mark is refused, so a copy
or a later restore never mixes the two histories.

The page node claims the log by the request ORDERED, carrying the
order. A log node takes it as a claim only while the claim in force has
no address and the nonce the order makes, a SHA-256 of the range and
the order of which STATUS tells nothing that makes the order
(`cluster/roles/ordered.rs`, D3750). So a page node's certificate
fences a writer only by the writer's own order. The page node replays
through the claim. It decides
the restore in its store (`Database::begin_restore_in_place`). It takes
the kept checkpoint at or before the point, puts the records from it to
the point as the object `-j`, pins the checkpoint at the directory's
`-i`, and puts the intent, the object `-i`, last, the order kept in it.
The intent is the one write that decides, as a shadow page table's
switch is (D3752). Before it the range stands unchanged. It also
compares the rows of each BOUNDS table at the branch with those at the
claim, by the records between, and refuses a restore across a split or
a merge (D3754).

The rest is redone by the range's opening (`finish_restore` of
`cluster/pages/restored.rs`), whether the node runs on or started again
after a crash. It claims the log again by the order, appends the mark at its claim's
first position, puts the space's manifest back to the checkpoint's files (`Versions::rewind`), and
recovers a database of its own through the records, its log in memory
after the mark (`Database::finish_restore_in_place`). That database
begins the timeline and checkpoints, and its records past the mark are
appended at their positions, as a seed's are. Its log in memory keeps
every one, the checkpoint letting none go (`MemoryLog::whole_after`), so
the range's log reaches the position before which the checkpoint holds
every record and the writer's next commits land past it. The intent goes last, and
the pin and `-j` are let go once the range is open. A crash between any
two steps leaves the intent, and the next opening does every step again
under a claim of its own, its mark undoing whatever a cut short opening
appended. While an intent stands the page node answers no PIN of the
range, so no node opens a checkpoint of the history being undone.

The page node shows the range RESTORING from the start of the decision
until the range is open again (D4101). A decision refused clears the
mark. Once decided, the range is taken on again by a new one that
stands in the old one's place under the lock of the ranges kept, marked
RESTORING, so the view never shows it waiting or without its row, and
the mark is cleared only after the range is shown open
(`PageNode::renew` in `cluster/pages/live.rs`). A range opened with an
intent standing is marked from its finish until it opens.

A follower's replay stops at a mark (`standby/marked.rs`). The compute
node joins the range again once its page node answers, unless the page
node refused before deciding, when it claims the range again and serves
on. Each pins the newest
checkpoint, which the page node gives once the range is open, and opens
its database again in place over a store of it
(`Database::reopen_over`), ending the old service, so every session is
refused with SQLSTATE 08006 and its transaction rolled back (D3753). The
compute node opens it to write (`Database::reopen_over_to_write`), and
it stays being opened until its promotion, so no statement meets it
following the log it is about to write (D4210). ALTER RANGE joins it
as the database's own work, which the call's ended service does not
refuse (D4211). A
compute node whose claim is taken by one of no address joins the range
so rather than stopping, and a standby takes no range whose writer has
no address. A statement on the compute node meanwhile is answered from
what the node holds until it opens the restored range, refused while it
does, and never held, since its session ends with the restore and what
it reads is of the history undone (D4102).

## 14.13 Several ranges on one node

A compute node or a follower writes or serves each range CLUSTER.RANGES
names, each a database of its own (D4120). The node's own database, the
server's default, holds none. It is in memory and holds the node's
settings, its owner and the views of every range (D4128). A range is the
database `RANGE_n`, served beside it as any database is (D1551), so its
users, catalog, budget, workers and CPU limit are its own and its share
of the memory limit equal (D2965). The node is a `RangesNode`
(`cluster/ranged.rs`), holding each range's database and its own
writer or follower (`RangeNode`), whose claim, log links and watch are
that range's alone. A writer is opened over links made from the node's
settings (`cluster/links.rs`), and a follower takes its ranges' parts at
one hub of the node's, routed by group to the range's database (D4127).

The library cannot make a database as the program does, its plug-ins,
keys and sink the program's, so it takes a maker (`RangeMaker`, D4121).
The maker makes the range's database, gives it the node's settings
(`given`, D4125), which the watch gives again each tick as the program
sets its own after the ranges open and SIGHUP sets them anew, and its
authenticators, and is told once the range's
node writes and once the range is let go. `turboreld`'s maker
(`turboreld/src/ranges.rs`) makes it as a database served beside its
default, and makes the `--owner` owner once the range's node writes.

A watch thread brings the ranges to the setting each tick (D4124,
`cluster/ranged/watch.rs`), one reconciling at a time under a lock. A
range named and not taken is made, checked against the node's own
certificate (D4126), opened and served. One held and not named is let
go.
One whose database the server dropped, as its node stopped once fenced
or dropped, is reaped and kept out while it is named, since claiming it
back would fence the writer that took it (D4123). The serving is the
server's databases registry (`databases::Databases::serve`), whose
halting of a database stopped fails it alone, its connections ended.

A Hello naming a range is entered into the range's database while that
database's restorer says it writes the range (`Database::written_range`,
D4100). One naming both a range and a database is refused (D4122,
`native/routed.rs`). One naming no range enters the database the
server's registry tells (`Databases::entering`), which is what it names
on a server of no ranges (D1550). A node of ranges sets what tells it as
it serves them (`cluster/ranged/homed.rs`). A Hello naming no database
enters the default range, the one CLUSTER.DEFAULT_RANGE names or else
the only one CLUSTER.RANGES names (D4260), refused while the node does not
serve it. A node of several ranges and no default refuses it with
its own SQLSTATE, its message naming the ranges, so that no client signs
in unseen to the node's own database, and that database is entered by
the name `NODE` (D4261). The program's maker gives the default range
the database settings given the node at start, as the range is made and
once its node writes it (D4262, `turboreld/src/ranges.rs`).

## 14.14 Range links

The writers of a spanning database link to each other (D3788). A
compute node whose CLUSTER.LISTEN names an address listens there before
it claims, and its claim names that address beside CLUSTER.ADDRESS, so
the relay of every log node keeps both and a status tells both. The
listener is a hub as a log or page node has, which holds no group and
takes links whose hello is TBSPAN (`replication/spans.rs`). A link asks
one range, which must be the writer's own and bound by the certificates
at both ends (D3590), and the asker's certificate must name the compute
role (D3761, `Admission::span`). A node of several ranges takes the
links of each range it writes at one hub, which finds the range's own by
the range a link asks (`Hub::take_spans`), a compute node's listening
before any of its ranges claims and a follower's the hub it takes parts
at (`cluster/ranged.rs`). A standby follower that takes its range
takes its range links before it claims, at the hub where it took a
part's links (`cluster/follower.rs`, `Links::on_hub`), and its claim
names that address.

A link carries one branch. The node running the transaction is the
database's `Ranger` (`span/link.rs`), which keeps the node's hybrid clock
and opens a link by asking the range's log nodes where its writer
listens. The link's frames are a part's link's, kept
alive by heartbeats and given up after a view timeout, long messages in
pieces, and the messages are the core's (`span/wire.rs`), carried
undecoded. The writer serves the branch on a blocking thread
(`Database::serve_branch`, `db/rollback/branch/served.rs`) in a session
of its own as the asking session's user and role, at its isolation
level. A write changes rows found by primary key and their index entries
alone (`served/keyed.rs`), undone whole if any change fails, since checks
and triggers run where the statement runs. A mark begins a statement and
an undo cancels what it did since. A branch whose link is lost before it
prepared is rolled back, and one prepared answers with its writer's
clock reading and waits for its decision (D3776). One whose link is lost
after it prepared asks its anchor range for the decision over a link
that opens with an outcome asked (`branch/outcome.rs`, D3777).

The node a session reached coordinates the session's transactions
(D3773). A transaction keeps its branches in its bookkeeping
(`span/branches.rs`), each opened at its first message
(`Session::ask_branch`). Its commit (`txn/spanned.rs`) prepares every
branch and then the transaction itself as a branch of its anchor range,
and commits each at the greatest prepare time, the anchor's first
(`txn/spanned/commit.rs`). The anchor's commit record is the decision,
which it keeps for the branches not yet known to have learned it, and an
end record lets it go once all have (`txn/branches/decided.rs`). This
is the presumed abort of two-phase commit (D3777). A refusal or a lost link
before every branch prepared rolls them all back.

A row whose key another range holds is written there (D3775). The
database is told its own range's bounds (`Database::set_span_bounds`,
`span/bounds.rs`) and keeps them beside its ranger with the map of the
other ranges' bounds it learns (D3772). The coordinator's row writes
(`txn/write/routed.rs`) route each row of a spanning table by its key
(`span/keys.rs`). A row of another range is queued for its branch and
sent in writes bounded by CLUSTER.BATCH_BYTES and
CLUSTER.BATCH_CHANGES (`settings/cluster.rs`), before anything reads
the branch and as the statement ends (`span/queued.rs`), and a bulk insert splits
each batch so (`db/write/bulk/spanning.rs`). The statement is given an
id for the row that names its branch and the row there
(`span/remote.rs`), the coordinator naming a row it inserts as it sends
it, so a later change and a check's read go to that branch. A range
sent a key it does not hold refuses the write with away, and the
coordinator learns its bounds and sends each change on. A statement
marks each branch it reaches, and one that fails is undone on each. A
savepoint is told to each branch before its next work and taken there,
and ROLLBACK TO undoes it on each branch that knows it
(`span/saved.rs`).

A scan of a spanning table reads the rows of every range its keys reach
(D3774). The executor's scan (`exec/spanned.rs`) reads its own range's
rows, and sends the same scan as a fragment to each other range holding
part of its keys (`span/pieces.rs`), which runs it if it holds all of
the piece's keys and answers away otherwise. Every range is sent its
piece before any answer is read. The rows come in the order of the
ranges' keys, so a scan in primary key order keeps it, and the planner
sorts any other order asked of such a scan.

Whether a read reaches other ranges is judged of its table and its keys
(`exec/reach.rs`), so a table that spans nothing, and a probe of keys
the node's own range holds, keep every fast path. A read that does
reach them takes range-aware paths. A point read asks the owning range
for a key it does not find here. An index join reads its outer rows
ahead and sends the remote keys as one GET per range
(`exec/join/indexed/spanned.rs`, `span/got.rs`). A filter goes whole
with its piece, and runtime filters travel serialized
(`exec/table/runtime/shipped.rs`) for each range to judge its rows
before sending them (`exec/batch/spanned.rs`). A parallel part reads
the other ranges' rows as more morsels (`exec/parallel/spanned.rs`).

Constraints and sequence generators hold over the ranges. A UNIQUE
constraint whose columns leave out the primary key's is held by its
entries, a hidden table of DEFINITION_SCHEMA spanning the ranges, keyed
by the constraint's columns and naming each row's primary key
(`db/alter/entries.rs`, D3784). A statement's check enters each row it
wrote there and takes away the entries its rows left
(`db/integrity/keys/entries.rs`), so the one range holding a key refuses
a second row of it. A referential check reads its parent, and a
parent's action its children, on every range holding the keys it reads
(`db/integrity/references/spanned.rs`, D3785), each branch reading by a
MATCH message with its reads checked at commit, and deferred checks run
before any branch prepares. A sequence generator's counter lives on the
range holding its tag's key, and another range asks it for blocks of
values by a NEXT message on a link of its own and keeps them
(`db/sequences/ranged.rs`, D3787).
Every range holds the whole catalog, so a definition run on one node
runs on every range (D3786). Once it ran here, the session sends its
text with its default schema and the span tags its tables drew as a
define to its transaction's branch on each other range
(`branch/defining.rs`). It finds them from its own bounds and the
neighbours and peer each range answers with, so it walks the whole
chain even where its map is thin, and reaches a range made new while
keys move to it (D4242). A range named a peer that has taken no
catalog yet runs nothing, as the catalog it takes holds the
definition. The branch runs it as the session ran it
(`served/defined.rs`) and keeps the definitions staged while it is
prepared, publishing them as it commits (D3780). A branch changes
definitions or rows, not both, so one kept again after a crash makes no
row its definitions would have to precede.

## 14.14 Fellows and what a range shows of its transactions

Every branch learns the transaction's other ranges as it is told to
prepare, and its prepare record keeps them, so a branch kept again after
a crash knows them too (D4250). A branch prepared asks its anchor for the
decision, and while the anchor cannot be reached it asks each fellow
instead, over a link that opens with PREPARED? (`branch/cooperative.rs`,
D4251). This is the cooperative termination protocol of two-phase commit.
The asked range answers from what it holds (`txn/branches/fellows.rs`).
A branch prepared there answers with its prepare time and decides
nothing. One that learned the decision tells it. One served there and
not yet preparing is marked refused, so its own prepare fails and the
anchor, whose branch prepares only after every other, never commits,
and the asker rolls back. A refusal needs no record, as a branch not
prepared never outlasts its writer. A branch whose fellows are all
prepared learns nothing and waits for its anchor, whose range fails over
as any range does, and an anchor that answers not yet decided is asked
again and its fellows are not.

A range remembers the last transactions whose part on it ended, in
memory alone (`txn/branches/shown.rs`, D4252), to answer a fellow and to
show them. A database given its ranges has RANGES.TXNS and
INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS (`system/spanned.rs`, D4253,
D4254). The first shows the records the range keeps, a branch prepared,
a decision kept as the anchor and a branch refused, made from the
prepare, commit and end records and the refusals as it is read, so it
is no second record. The second shows each transaction in flight on the
range or remembered, its anchor, its ranges, how it stands, and its
prepare time and global timestamp with the wall clock time of each
reading. Both are seen as the cluster's views are (D3553).

## See also

- Decisions D25, D1621, D3100 to D3116, D3590, D3600 to D3609, D3642,
  D3670, D3730 to D3739, D3740 to D3745, D3750 to D3755, D3760 to D3763,
  D3772 to D3775, D3777, D3780, D3784 to D3788, D3880, D3881, D4070,
  D4100 to D4102, D4120 to D4128, D4240 to D4242, D4250 to D4254 and
  D4260 to D4262 in RULES.md.
- The contracts `Standby` and `Log`.
- The modules `replication/src/service` for the member, its relay and
  its wire, `server/src/cluster` for the nodes, `src/db/backup/restore.rs`
  for the restore a seed runs, `src/db/backup/copies.rs` for the
  copy a page node makes, `src/db/backup/in_place.rs` for a range
  restored in place, `client/src/ranges` for
  transactions over ranges, and `support/` for the simulator.
- The Cluster in the Operator's Guide, for the topology, the settings
  and the failures as an operator meets them.
- Chapter 8 for the log contract, 9.9 for stores, chapter 12 for the
  groups and the following database.

Previous, [Plug-ins](13-plugins.md).
