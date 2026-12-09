# 12. Replication

A Turborel database can be kept on a group of replicas, one of them the
primary that takes changes and the others backup replicas that follow
it. This chapter says what is replicated, the contracts replication is
built from, the consensus protocol and where Turborel departs from it,
how a database follows a log another replica writes, how a replica far
behind catches up, how reads are kept honest, and why the whole can be
tested by simulation.

## 12.1 What is replicated

All durable state of a database is in three places. These are the log,
the catalog store, and the files the file manager knows as durable
(D57, D56). Replication orders, stores and moves these and nothing
else, and it never decodes them. What a record means, and how it is
applied, is decided only by the core's one replay, the same replay
recovery runs (8.9).

The reason is that the language keeps growing. A new statement, type or
record kind should need no change to replication, and with opaque bytes
it needs none. The checks hold the line. Replay matches on a record's
kind with no catch-all arm, so a new kind does not compile until it is
replayed, and every durable file is either in the export's manifest or
carried by the log or the catalog (D57). Every file in a database's
directory is of a kind the file manager knows, or is its node's own, as
the node's certificates are, which no copy of the database takes. So
nothing of the state is left behind when a replica takes the primary's
state, and nothing of the primary's node comes with it.

A member's directory and a lone database's both keep their log in
`log/`, and nothing in the log itself tells the group's journal from a
database's own. So the directory's member file, one of the node's own,
records which it holds, written before anything else as the directory
is made and renamed over whole, never written in part (D3670). A
database's first opening from a directory checks it before anything
there is read. A member's start over a lone database is refused before
it could take the database's files for a member's that lost its
journal and clear them, and a member's directory is never opened alone.
A directory holding a database and no member file opens as it is asked
to and is recorded then, and a member's start over one meets the
journal's own check, which refuses a log no journal wrote (D3671,
D3511). A restore records a lone database and a seed a member, as no
copy of the database carries the file, and an install keeps the
member's own (D3672).

A table whose engine keeps state outside the database's directory and
log says so through its storage contract (`TableStorage::kept_elsewhere`).
No engine can give such state to an export, and the contract has no hook
through which one could. So a database a group keeps refuses to make
such a table, and a database that holds one is refused as it would be
exported, opened to follow, given a group's records or promoted (D57).
An export also refuses a file of no kind the file manager knows.

This rules out replication that understands rows, and it rules out a
second path that applies records. A replica holds exactly what recovery
of the same log would hold.

## 12.2 The contracts and the driver

Replication lives in a crate of its own, which depends on the core and
on nothing else. The core never depends on it (D57). The crate is built
from four contracts, each with contract tests every implementation runs.

- `Consensus` orders records. It is a deterministic state machine that
  does no I/O, reads no clock and starts no thread. It is given inputs,
  such as a record appended, a frame arrived, a tick or a write made
  durable, and it answers outputs for its driver to carry out in order.
  A driver may also ask it, as a primary, how far each member has
  acknowledged the log, and measures each member's lag from that at its
  ticks. A consensus that does not say shows no lag.
- `Journal` keeps what the consensus has it persist, the records of its
  log and the protocol's own state. A crash keeps a prefix of its
  writes, and its state is durable before the next output is carried out.
- `Transport` moves frames between replicas. A frame may be lost,
  delayed, duplicated or reordered, and the consensus sends again what
  it needs. The server's transport carries them over mutual TLS of
  version 1.3 alone at both ends, since every member is Turborel and
  none needs an older version to fall back to, and agrees its keys by
  the database's groups, a hybrid with ML-KEM first by default, so a
  record overheard today cannot be read by a quantum computer later
  (D2755, D2757).
- `StateTransfer` moves a copy of a database's state to a replica the
  log alone cannot bring up to date (12.5).

The core's side is one more contract, `Standby`, which is what
replication may ask of a database. It may give it records to replay,
promote it to serve, depose it, open it again in place, export its
state, import another's, and retire it (D57).

A driver joins these. It knows nothing of what records say. It takes
the frames arrived, the ticks due and the journal writes made durable,
steps the consensus with each, and carries out what the consensus asks.
Three jobs of the thread manager run it. One moves the inputs on,
another carries out what the database is asked (D1425, D55), and the
third makes the journal durable (D1635). A replay, a promotion, an
opening again or a sync on a slow disk can take longer than the
consensus may go quiet, and the consensus must still hear its primary
and, as primary, send its heartbeats meanwhile. So a sync is begun under
the driver's lock, waited for with no lock held, and ended under it
again, the records it made durable then told to the consensus in order.
A record is told durable only once its own sync returns, and the
primary counts itself toward a commit only then, so the order a commit
rests on is kept. The journal's writes are still given under the lock,
to the file system's cache. A record whose position is written again
while its sync flies waits for the next sync, since the record written
again may not be durable yet (D1636). A retention is made durable by the
next sync, which then cuts the log, so no sync waits under the lock for
it (D1637). The cut never takes the journal's last state, which is
written again past it when it would, nor the mark of the first record
kept, so a member made again after its whole group stopped at once
knows its view without asking the others (D3500). The retentions written
after that record and before the last stay past the cut, so a journal
opened again reads them behind where it then knows it begins. Each
tells nothing, as nothing begins the log again before where it lets it
go, and the journal holds every record its last retention kept (D3800).
The segment the cut keeps may begin with records a view change truncated
and wrote again after. Opened again, the journal takes itself to begin
before the first record it reads, so a truncation before that moves the
beginning back to it, and the retention read later lets go what it let go
(D4312).
A retention that lets every record go keeps the log from its own entry,
so a member at its storage limit, whose checkpoint keeps no bytes of the
log, still cuts it. A truncation read below a retention is refused as
malformed, as what a retention lets go is committed (D4315).

A driver also tells the other members the room its database's files
leave under STORAGE.MAX_BYTES, in a frame of its own beside the state
transfer's, and gives its database the least room they told. A backup
applies what its group commits whatever its own limit, so it is the
primary that refuses a change a member has no room for, and a member
gone silent is judged by the last room it told (D1483).

```text
database --append, sync--> replicated Log --+
    ^   Standby: replay, promote, depose    |
    |                                       v
 apply job  <----------  driver  ------>  Consensus
 sync job   <----------    |  ---------->  Journal
                           |  ---------->  Transport
                           +------------>  StateTransfer
```

The database writes to its log as it always does. On a replica that log
is the driver's. An append hands the record to the consensus, whose
position for it is the log's position, and a sync returns once the
consensus has committed that position (D25, D57). Commit, and the rule
that the log reaches disk before the data, stay the core's exactly as
8.1 and 8.8 tell them. A record appended in a service of the database
that ends before it is committed is a commit in doubt, which the
consensus resolves or the node is deposed (D57). The work the driver
asks of the database runs with no lock of the driver's held, since the
database calls back through its log (R-ERR-4).

This rules out a replication layer that decides commits apart from the
log. It also lets one database code path serve a single node and a
group.

## 12.3 Viewstamped Replication, and where Turborel departs

The consensus built in is Viewstamped Replication, in the form of Liskov
and Cowling, "Viewstamped Replication Revisited" (2012), after Oki and
Liskov (1988). A primary orders requests, and the backup replicas accept
its order. Here the one client is the primary's database, its requests
are log records, and a record's position is its op-number. When the
primary fails, a view change chooses the next one, and every committed
record survives into the new view in its order.

A group's op-numbers begin at one, or past a base it is made at
(`Vr::new_at`), its log, commit and delivery then standing at the base
as though every record through it is delivered and let go. A
cluster's range seeded from a backup begins so, its log taking the
restore's own records at their positions (14.9, D3601).

Turborel departs from the paper in four places, each for durability
(D57).

- A backup replica acknowledges a record only once it is durable in its
  journal, and a primary counts itself toward a quorum only once its own
  copy is. The paper needs no disk writes. With this rule a commit means
  a quorum holds the record durably, and the group survives losing power
  on every member at once.
- The view number is written before a replica acts on a view, as the
  original protocol had it.
- A replica that is made again from its journal after serving as primary
  does not serve in its old view, since its backup replicas may have
  committed records its own copy lost. One whose journal holds no state
  recovers from the group first.
- A new primary serves only once the log it took over is committed and
  delivered, so its database has replayed every record before it writes
  its own.

The cost is a sync on every member for every acknowledgement. What it
rules out is a group that loses committed records to a power failure
across the site.

The members change by SQL on the primary (D57). The primary appends the
database's own record of the change as the last record of its epoch,
marked with the next epoch's members, and takes no record after it. Once
the mark is committed, the members of the new epoch begin it, newcomers
join by the recovery protocol, and a member leaving serves no client
from the moment it learns it leaves, though it answers the new members
until they are normal in the epoch (D1421, D1431, D3330). A state
transfer it fetched before installs then and delivers its database
nothing (D3332). A member's
number is never given again, so a number names one member for the
group's whole life (D1421). The owner changes the members and moves
the primary, and so does a user the owner grants REPLICATION_ADMIN. The
power is read from the grants as each statement begins, on whichever
member it runs, so a revoke refuses the holder's next statement once
its record reaches that member (D2952).

The primary moves to a member the operator names by a view change it
starts itself (D1490). Views go round the members by number, so it
gives its view up for the first later view whose primary is that
member, and its backup replicas join at once, as they join any view
change their own primary starts. Before it does, it takes no record
more and waits until the member holds every record it appended, all
committed, so no commit is in doubt and the member's log is one the view
change may choose. It stops confirming reads and is deposed in the step
that sends its first message of the view change, so it serves nothing
once a later view can (D1491). A record asked of it meanwhile is refused
as a connection lost, as are the sessions of its service as it ends,
and the statement that asked for the hand-over is told complete
(D1491). A hand-over whose member is lost midway
ends as any view change whose primary is lost does. It adds no message
or role to the protocol. A transaction whose records reached the log
before the hand-over has its commit and its abort record refused, which
stops the database's changes, each refused after as a connection lost
(D1618). A sync of a record its service left in doubt is a connection
lost too, even once the member rejoined and the log of a later view no
longer reaches the record (D2792).

A replica that serves again does so in a new service, and its start
counts the log it took over committed. A commit of the earlier service
still waiting on its sync is not answered by that count, as the later
view may hold another's record at that position. The driver numbers its
services as they begin and keeps, in memory alone, the position committed
at the end of each. A promoted database writes through a log of
its own service, so a sync through it is answered by what that service
committed once it ended, and the log takes no record once a later
service began (`driver/services.rs`, D3112). A record committed just
before the service ended, as a reconfiguration's is, is still answered
committed.

An append whose journal write failed once the consensus gave the record
its position may still stand in the journal, and the view after may
commit it. So the driver answers that append in doubt, never failed,
and the database takes the answer as it takes a failed sync. It refuses
every change from then on and tells the commit in doubt, writing no
abort record after it, so the log alone decides the transaction (D3401).
The driver halts as on any failure of its journal, its backups change
the view, and it is started again from its journal. Its database,
opened again to follow, learns the record's fate from the log, so no
fence is kept while the record's fate is unknown (D3402).

## 12.4 A database that follows

A replica's database stands as its replica stands (D57).

- Serving, it takes changes and writes them to its log.
- Following, it takes no change and serves reads.
- Deposed, it takes no change until it is opened again in place, and
  then it follows.

The changes a database that follows refuses are those it would log, as
a failed sync refuses them (8.7). Reads and rollbacks go on. A
session's change is refused as its statement begins, before it touches
storage, and so is a sequence's next value. Written first and undone
after, a row stood meanwhile at the row id its primary gave a row of
its own, and a replay then met a version of a transaction that could
never commit (D2940).

A group commits its log a record at a time, so the records a following
database is given may end in the middle of a transaction. The database
holds each open transaction's records, in memory up to MEMORY.WORK_BYTES
and then in a spill area, and replays them with the record that ends the
transaction (D57, D38). Other records, such as a setting or a user,
replay at once. So after each delivery the database holds what recovery
of the whole log so far would make of it, with the open transactions
undone. Which records wait is decided by a match on the kind with no
catch-all arm, as replay is.

```text
log      T1 insert | T2 insert | T1 commit | T2 insert ...
held     T2's records, in memory, then spilled
at T1's commit   T1's records replayed, in position order
promoted         T2 rolled back, its abort appended and synced
```

A view change may keep records that never committed, the first records
of a transaction whose commit the deposed primary never appended. So a
database promoted ends every transaction it holds open, appending and
syncing an abort record for each before it serves, and every replica
following the new log ends them too (D57). A branch over ranges
prepared is kept again instead, but for an anchor's, which is ended
with the rest, so no replica holds it open for good. The database
promoted serves no statement until the branches it keeps hold their
locks again (D4304).

A graph index whose run of its whole graph a crash cut, its first
records replayed and its last not, is built of its rows once the
database is promoted, and its whole graph logged, since no log it serves
will bring the rest. The database serves at once. The index keeps its
run begun, so its approximate searches decline and INDEXES tells it not
ready, and the job `turborel-index-rebuild` builds it beside the
writers, as ALTER INDEX REBUILD does, then puts it in place and logs its
whole graph (D4288). Its build yields to a definition of the table,
which stops it as a cancel does and waits for it to let go, and the job
builds the index again after. A recovery to serve finds such an index
the same way. A replica following a log that goes on past a gap after
such a run builds the index of its rows too and asks the primary for a
run of the whole (D1584). A replica that replayed such an index's
definition and not yet the run after it holds the run begun alike, so
promoted it builds that index of its rows too. The job fills it as
CREATE INDEX fills one, by its inserts, the build its primary made
(D4287).
An index whose structure the log holds that a change of definitions
makes anew, as an ALTER TABLE or TRUNCATE TABLE writing its table's
storage again makes each of the table's indexes, is logged whole after
the commit, and a replica replaying the definition holds that run begun
alike until it comes. A primary that crashed before the run logs it once
recovered (D4317).
Until the run ends no
approximate search reads its graph. A member asked a part waits a bounded time to have applied the
log through the part's position, then declines, and the node that
asked reads the part itself (D1512).

A database opened to follow, or opened again in place, recovers from its
last checkpoint alone, because the records after it in its own log may
not be committed and a view change may replace them. Its tables hold
that checkpoint and no more, as a later checkpoint's capture is the
files' only once its image is recorded, whatever definitions came
between (D4040). It then follows at
once the records its journal says are committed and given to it, since
no view change replaces a committed record (D1413). A backup's database
is given records only through where that entry is durable, the entry
riding the journal's next sync, so a crash that loses unsynced writes
leaves it the records it served (D4140, D4141). So a replica opened
again holds what it held before, not an older state. A primary serves
its commits before its entry is durable, so one that crashes is given
the rest by its group, and one deposed makes its journal durable before
it is opened again in place (D4142). A replica made again after a
crash takes no login and serves no read until its consensus tells it
rejoined its group and its database holds the log through the position
told (D4144, D4145). A view it entered while its database opened counts
as one entered by its group's word, though it is that view's primary
(D4314). One that stopped cleanly, its journal durable
through all it served, is not held. A plug-in's journal keeps the same entry (D4146).
A checkpoint waits for a definition logged and not yet published, so
an image never passes a record its catalog lacks and a replica killed
opened again holds every user its group committed (D4147).
A log service backup tells as
committed no less than its journal holds durably (D4143). Its sessions of
the earlier service are refused as connections lost, and so is a change
a statement of that service makes outside a transaction once the
opening has begun its service (11.6). The state the opening begins from
has no log, so a change made there would be logged nowhere. A follower
of a cluster's range stops its replay at the mark of a restore in place
and is opened again in place over the restored range's checkpoint, its
sessions refused so too (D3753).

A following database's checkpoint logs nothing, since the log is its
replica's and not its own. It collects every table's garbage first, so no
stale index entry needs logging, and it is refused while a reader still
holds a version waiting to be collected (D57). As it replays, it mends
the stale entries its image's checkpoint logged, and it collects what
its replays leave as a primary collects what its commits leave (D926).

If a replica's log lacks any record before its checkpoint's
position, its files are of no use, since the transactions open at that
checkpoint cannot be undone. The database is then made again from
nothing and takes the group's state (D57).

## 12.5 Catching up

A replica keeps a window of the group's log, bounded by a setting, and
lets go of records its database already holds in its files (D57). A
backup replica behind by less than the window catches up from the log. A
backup replica behind by more takes the primary's state, by state
transfer. Under its database's limit on bytes the window is held to the
room that limit leaves free, read from the room its driver shares, and
the database is told once as that bound begins to bind (D3421, D3926),
so the log kept never takes more of the limit than it leaves for new
data.

The window is held in memory, and counted against the database's memory
budget as one reservation, `replication log`, with the logs of other
members a view change holds (D3300, D3308). Each record is held once, an
`Arc<[u8]>` the consensus, the driver, its outputs and the frames share,
and a reader copies a record only as it reads it, so a member started
again holds its window once as it catches up (D3301, D3307). A message
that carries a log is encoded once and its frame shared, a DOVIEWCHANGE
sent again at each heartbeat is the same bytes, and the next primary
lets go every log it gathers but the best (D3302). A link's queue holds
its frames shared, the newest only of a kind a newer one makes useless,
and drops a PREPARE past REPLICATION.LINK_BYTES, what a gigabit link
drains between two heartbeats by default (D3921), its bytes and the
cost of holding it counted (D3928), told and counted, as
the primary sends again what a backup has not acknowledged (D3303). A
message longer than a frame crosses in pieces between nodes that offer
them, so a view change ends at any window (D3304). The inbox keeps every
frame, past the link bytes of every other member only the newest of a
replaceable kind (D3305). The window is held to
an eighth of the budget, a checkpoint asked once the records since the
last take a sixteenth and retention keeping no more than another before
it. A view change holds at most three more copies beside it, so the log
peaks at half the budget and leaves the rest to the pools and work
areas (D3306). A backup counts the records since the last checkpoint
only to the last it replayed, as its checkpoint holds no more, so one
behind takes a checkpoint for each share it replays, not one after each
replay. A member behind by more than that takes the state, as past the
window.

The state is an export of the primary's database. It holds the last
checkpoint's image, its durable files as that checkpoint left them, and
the log records recovery from that checkpoint reads. The records are
needed because the checkpoint may hold changes of transactions open at
it, and their older versions live in an undo store no export carries.
With the records, the replica recovers from the checkpoint as the
primary would. The checkpoints' turn is held shared while an export
lives, so several replicas may fetch at once and no checkpoint changes
the files meanwhile (D57).

The replica stages what it fetches in a directory of its own and
installs it only once all of it is there. Every staged file is checked
whole before anything of its own goes, and an export that is not is let
go and fetched again (D3622). Its old files are replaced, the directory
marked made again before the first goes, and the catalog's image is
written last, so a crash midway leaves no state that looks whole. Its
journal is made durable before the database installs anything. The
consensus moves on while an install runs, and a fetch it asks then
would clear the staging the install reads, so none begins until the
install ends, and the last one asked begins then (D3621). An install
that fails once begun starts the replica again, and a crash midway
leaves the same directory, so the database opened again finds the mark
and no catalog, is made anew holding nothing, and fetches the state
again.

A database opened again in place, as its replica is deposed, started
again or installs, is otherwise never made anew over its log (D3620).
Its log is the group's journal, which may have let go records only its
files held, and an empty database there would serve, or hand out, a
state that lost them. So a directory holding a log and no catalog is
refused unless it is marked. A replica never serves an export whose
records end before its journal begins, as the replica installing it
could take nothing after it (D3623). An install lets no record of the
log go, and cuts none but one differing from the exporter's records,
which are committed (D3801). A replica whose journal begins after the
first record an export carries, as a primary elected with its database
behind, gives its database the records before itself, once it took the
export, and tells the consensus the state from where its journal begins,
so its log is kept whole. An export whose records end before that is
refused, as its database would lack the records between (D3802). A
primary not yet promoted installs, and its promotion waits until its
database holds the log it took over, then is asked again (D3804). Each
refusal, of a request, of an export not whole or of one before the
journal, is told as an event with its reason (D3624). A fetcher that
refuses an export as before its journal asks the member for a
checkpoint, a frame of its own over links that speak asked checkpoints,
and the member's database takes one before the next export, so the
fetcher is served the next time though the group writes nothing
(D3805).

A database whose journal lacks records its last checkpoint needs, as
when `log/` is removed, keeps its files and opens none of them. It
holds the log through 0, serves nothing, and its driver never promotes
it, so its replica fetches the state and installs it whole as a new
member does. Given the group's whole log instead, it is made anew in
its directory then. Until one comes its files stay as found, and a
group with no member to give the state serves no empty database
(D3806).

A database made anew to follow, in a directory marked made again, holds
none of its group's users, and neither does one awaiting the state
with its log lost. A login checked against it would refuse a valid user
as a wrong password, which a client takes as final, so each login is
refused as one to make again while it holds no record of the group's
log (SQLSTATE 08T02, D4200), as while a database is opened again in
place. Whether its files are made so is kept with how it is first
opened, and on disk by the mark, which stays beside the catalog made
anew while the database opened there to follow holds no record, so a
node started again before the state arrives finds it made anew still
(D4201). Any other opening takes the mark out, and so does the replay
that gives it a first record. The refusal
ends as the database holds a record of the group's log, given by the
install or by a replay, or as it is promoted. A database made new in an
empty directory, as a new group's member, is not refused.

The built-in transfers stage through a file system the database gives,
which counts each staged byte as it is written and admits each write
with the install's copy of all staged (D3423). A refusal returned
would halt the driver, so the fetch lets its staging go and
waits, longer than the primary keeps an export no one asks of, before
it begins again from the manifest. A plug-in's transfer stages through
the same file system, its export copied out of its program as the fetch
is done rather than at the install, so a refusal meets a fetch that can
still wait, and it asks its last request again once it has (D3426). A
fetch waiting for room asks again at once as its database's limit is
raised or lifted, which the replica's job finds as it looks at the limit
each run, so a member catches up as soon as an operator gives it room
(D3660). As a fetch is first refused, and at most once a minute after,
the driver tells the operator the member it fetches from, the bytes of
the export and a limit that would admit it, its files with their reserve
and the export twice, staged and copied (D3661). A refusal after a raise
of the limit is told at once, as the member served a fresh export
meanwhile, which a group that wrote may have grown past the limit told
(D4270). The files counted leave out what the refused fetch had
staged, which the database's count keeps apart, so the limit told is
the least that admits the export as the files then stood (D4271). A
staging a killed process left is removed as the database first opens
(D3424).

The built-in transfer takes the export's files in pieces, a request at a
time. The node's transfer goes further. It hashes the export's files in
blocks and fetches only the blocks that differ from the replica's own,
after the paper's suggestion of a Merkle tree. It works in blocks, not
the database's pages, because the page size is the database's to choose
and replication must not know it.

A new member may instead be seeded from a backup and the archive before
it first starts (D1492). The backup's files are assembled as a restore
assembles them, and its records and the archive's are written to the
member's journal as records given its database, with no state. A
group's records are numbered by the group's log, so a backup of any
member holds positions the group knows. The member then recovers as one
whose journal holds no state, and recovery checks what it holds. The records
its database holds are committed, so they must be the primary's at the
same positions, and the primary of the latest view holds every record
committed. A member holding another group's records, or records past the
end of the primary's log, is retired,
and one whose records the primary's log does not reach, or reaches only
at the last, takes the state (D1493).

A database served alone is made a group's first member in place, with
no state taken at all (D2930, D2931). ALTER DATABASE REPLICATION MEMBERS
on it asks the grouping its server set, and the database is recovered
and closed cleanly in place, its handle kept and its sessions ended. A
login meanwhile is told to connect again (SQLSTATE 08T02, D2918). Its
files then hold every record of its log, so the group's journal starts
with none. The journal is begun with every position before the clean
image's let go and a state of view 0 naming the node alone, so the
group's log goes on where the database's ended and its positions keep
rising (D2932). The directory is changed by renames, the journal staged
beside the log, the log set aside and the journal put in its place, and
the member file, which recorded a database kept alone, renamed over last
to name the member. That rename is the commit point, and the node
starting settles a directory a crash left between. The database is
opened over the group's log as a follower, and its replica, the only
member, serves after one view change alone. The node takes the member of
the lower number named, the next epoch's primary, and the other is
added by the change of members any group makes, so it joins as above
(D2933). A new member's recovery waits for the answers of f + 1 of the
members it is told of, and one recovering answers none, so every change
keeps f + 1 of the members it names and a group of one grows by one
member at a time (D2935). A group shrunk to one member stays a group of
one, its journal kept, as undoing it would be the same change run
backwards with nothing gained (D2934). Its primary is deposed as it
enters the epoch and opened again in place, as at any change of members. The commands on a stopped member's directory read the
member file without settling the directory, which they hold only after,
so a group made in place is taken out or has its owner's password
recovered as any member (D2937). A change of members whose sync fails
once the group is asked it is answered as a connection lost, its
outcome unknown, and an abort of a transaction with no record that the
log refuses as the epoch ends stops nothing, as it leaves nothing open
there (D2938). A change naming exactly the members of the epoch the
log's replica is in is done at once with no record, so a client asks
again safely after an outcome unknown (D2939).

## 12.6 Reads

A backup replica serves stale reads. Its snapshot is of what it has
applied, which may lag the primary. A session that must read its own
write names its commit's log position and waits until the backup replica
has applied that far (D194, 11.6).

A backup reads at the primary's own commit timestamps. Each commit
record carries its floor, the primary's stable timestamp as the record
is appended, and each abort record the timestamp its transaction took and
committed nothing at (D1500, D1501). The backup's covered timestamp is
the highest floor applied, moved on over each later timestamp a record
names, one after another, and its readers read there (D1503). Its replay
keeps the version a change replaces for older snapshots, collected as a
primary collects its own (D1502). It takes back no index entry of such a
version as it replays, and mends each row's entry under its present key, so
collection takes the old entries back once no snapshot reads them.
Opened again, it keeps the versions from the first commit past what its
files held, as its store's new life begins there (D1607). Its position
applied stops before a commit not yet covered, so a read that waits for
a position reads every commit at or before it, whole (D1504).

A primary must not serve reads of a state a newer view has already
changed. A primary cut off from every other member would otherwise go
on calling itself primary while another took over. So a primary serves
reads only within a lease (D1417). Each heartbeat carries the tick of its
sending, each backup replica following the view echoes it, and the latest
tick a quorum has echoed is a moment at which a quorum follows the
view. Reads stay confirmed for a lease from that moment.

The lease holds because a backup replica that heard from its primary
within a view timeout takes no part in a view change another member
starts. A later view needs a quorum, that quorum shares a member with
the one that echoed the tick, and that member joins only a view timeout
after it heard the tick. The lease is at most half the view timeout, and
the consensus refuses options that give a longer one, so the lease
lapses first even when the primary's clock runs at half the rate of its
backup replicas' (D1417). Every statement asks before it begins, the
asking takes no lock, and ticks that fall due while the process stands
paused count, so a primary resumed past its lease serves nothing until a
quorum answers it again. A statement that finds the lease lapsed waits
for a quorum to confirm the view again, up to a view timeout counted in
its own ticks, as a confirmation runs late on a slow machine though every
member is alive (D1623). The confirmation is a fresh echo, so the
argument above is unchanged. A statement still unconfirmed then fails as
a connection lost, so its client reconnects and finds the new primary.

The lease follows Gray and Cheriton, "Leases" (1989), and the quorum
check of Ongaro's thesis (2014). The other way, asking the group before
each read, costs a round trip on every read, and the lease costs none.

## 12.7 Failures

Each part either works or stops the replica, so nothing half done is
taken as done.

A write or sync of the journal that fails, as a full disk makes it,
halts the driver, since the consensus counted on what failed. For a
failure of I/O, the replica's job starts it again in place from its
files, the journal opened as a crash would leave it and the consensus
made again from that, waiting longer between tries while the disk still
fails (D1429). A driver failed of a limit on resources starts again the
same way, as when STORAGE.MAX_BYTES refuses a spill file the database
writes to apply what the group committed or to open again. While it
waits the job looks at the limit each tick and tries at once as it is
raised, so a backup that met its limit resumes as soon as it has room
(D3640). Meanwhile a login there meets the limit's refusal, which names
the remedy, rather than the transient refusal of a reopen, as the wait
lasts until an operator acts (D3641). A member of the log service on a
cluster's log node is started again the same way from its files, its
relay opening again as it is (D3642). Each try deposes the database and opens it again, so a
replica that fails again before it moves on serves nothing meanwhile.
A failed driver takes no ticks, but its job still looks at its room each
run and tells it the group when due, before it tries to start again, so
the primary judges a member that takes no part by the limit it has,
raised or lowered while it waits (D3662).
The job halts a primary whose database stopped taking changes, as a
hand-over that failed leaves it, and starts it the same way, so its
group has a writer again. A node of host plug-ins is stopped then, as a
plug-in's failure stops it (D1618). One that appended a change of
members is not halted so, as the epoch the change begins, or a view
change, opens its database again (D2941). A defect stays a halt. A node being stopped first lets the
driver's turn in flight end, so nothing the driver does changes the
database after the stop (D1225).

Each of the four parts, and the archive, may be served by a host plug-in
in a process of its own (D270, 13.6). Such a part is fail-stop. Its
first failure halts the driver and stops the node, which recovers from
its files and journal at the next start (D270). A replica that went on
over a part that may have half acted could diverge, and one stopped
cannot. A consensus can cross the process boundary because it is
deterministic. One call gives every output of an input, so the driver
carries out all of a step or none of it (D273). The driver calls these
parts under its lock, as it calls the built-in ones. A host plug-in's
call runs no SQL, so it cannot call back into the driver, and its time
limit bounds how long the lock is held (D270).

A replica must count its primary's silence from the last frame it heard,
not from a stall of its own thread. So a turn steps the ticks due before
each frame arrived, then the frame (D1423). A replica that did not run
for a while, but heard its primary throughout, does not start a view
change. When the whole process stalls, its transport stalls too and no
frame arrives, so the ticks a turn takes at once are late but the last,
and a backup counts no silence in a late tick (D1624). A stall counts as
one tick, and a group frozen past a view timeout keeps its view. Time
passes by a late tick as by any other, so the lease still lapses in real
time, and a backup only waits longer, which the lease's argument allows.

Nor does one that alone hears no primary. A replica whose timer runs
out first asks the other members whether they would change views, and
starts the change only once a quorum, itself counted, is willing
(D1620). A backup replica that hears its primary is not willing, and
neither is a primary a quorum answers. So a member cut off on its own
links, slow to run, or restarted before its links are made deposes no
primary the rest follow, and the views do not churn while it lags. A
member asked that is normal in a later view says so, and the asker
joins that view and fetches what it lacks, which is how a member
restarted while the group moved on finds the group's view. The asking
changes no replica's view or status, so the view change after it is
the paper's, and the lease's argument above is unchanged.

The asking alone leaves one stall. A primary that reaches too few
members to keep its lease would still keep a backup it reaches from
being willing, and then a member that reaches a quorum may find too few
willing members to form a view. So a primary that no quorum has
answered for two view timeouts of its own ticks taken in time falls
silent, one as long as a link may stay silent before it is made again
(D4060) and one for it to be made. It sends no heartbeat and no record until a quorum's echo comes
again or it leaves its view, as a leader steps down in Ongaro's
thesis when a majority has not answered within an election timeout
(D4182). The backup replica that heard only it then stops hearing it and
becomes willing. Silence only withholds frames, so the lease's argument
is unchanged, and a primary a quorum answers never falls silent, so one
member cut off alone still moves nothing. Howard and Abraham (2020) show
that asking first without such a step down leaves exactly this stall.
Once the members whose RECOVERY a primary answered make a quorum with
itself, its count starts again, and a silent primary beats again
(D4280). Such a member reached it and holds its view, but heard no beat
to echo while it recovered. Without this, the second
member of a group of one grown to two, started after the primary fell
silent, timed it out and took the next view itself, moving the service
off the node its clients used.

A replica sends its DOVIEWCHANGE once f others have started the view
change, f being the threshold of the paper's quorums, the group's size
less a quorum (D4183). In a group of an even size that is one fewer than
a quorum's other members, so a member that reaches only one other still
takes part, and a view forms wherever a new primary reaches a quorum
that each reach f others. The new primary still takes a view only from
a quorum's DOVIEWCHANGEs, which is what carries every committed record
into it.

A member may be left in a view later than the group's, its change never
formed, as when its STARTVIEWCHANGE reaches no one before the others
hear their primary again, or when it is made again in the view it
wrote first. It then asks for the view after its own, which no member of
the earlier view is willing to give. As a replica asks only for the view
after its own, an ask for a view past the next comes from a member in a
later view, and a primary normal in an earlier view gives its view up to
the asker's on it, as it does on that view's STARTVIEWCHANGE, much as a
leader learns of a later term from a server's answer in Ongaro's thesis
(D4184). Its backups join the change their primary starts, and the
member rejoins.

A link between two members is a connection one makes and the other
takes, and each end hears the other's heartbeats (D1621). Each end
drops a link it has heard nothing on for a few of its own ticks,
counted from the last byte read so that a stall of its own counts as
one, and the member that made it makes it again, resolving
the other's name at each attempt and trying every address it gives at
once, so one that refuses slowly holds back none of the others. A member restarted at a new address,
its old one silent, is so reached again within a view timeout, before
its backup replicas would give it up, and TCP keepalive watches the
link as well should the program stop and its system keep the
connection (D1622).

The round trip to each member is measured as each link is made, and
smoothed as TCP smooths its own. Each step of making a link, and the
silence a link may keep, take the time those round trips allow, never
less than the ticks give and never more than a view timeout, and an
attempt that ran out gives the next twice as long (D4060). These bounds
feed no part of the lease, as the consensus counts on no link, so they
follow the links. The lease and the view timeout stay in ticks of each
member's own clock, the only bounds the lease's argument compares. A
group whose round trips outlast its lease therefore takes no
transaction, by design. Each node tells a link slow for its ticks,
REPLICAS shows each member's round trip, and a primary's refusal names
its slow links as the cause, so the operator sees why and sizes the tick
to the links (D4061).

Each link begins with a hello and then an offer, a frame in which a
member names the capabilities of its build, its group and the threads it
gives a part (D1518), and the member that takes it answers with its own,
each side speaking the set both have (D1680). An offer cut short before
its threads states none. A member of a build before offers makes none, and is taken to
offer nothing and to be of group 0. The link then carries a frame that needs
a capability only if both its ends speak it, and a link without
heartbeats is never dropped for its silence (D1681). The first bytes of
every frame and every capability are taken in one registry, so no two
ever meet. The consensus is told what each link speaks, and asks no
member for an answer its build cannot give, counting it willing to
change views while it is heard from, since such a member changes them by
its own timer (D1682).
Safety never rests on that count, only the asking's guard against churn
does, which a group with such a member gives up until it is upgraded.
So members of two releases serve one group, and the protocols grow by
capabilities while their versions stay. A member of another group is
refused at both ends of a link (D1683), which guards the links of a
node that serves many groups.

SQL clients get no at-most-once guarantee (D57). A client that loses its
connection while committing may not know whether its commit took
effect.

## 12.8 Row and column storage on a replica

Replication is logical because the log is (8.2). Records speak of
tables, generations and row ids, never of pages, so each replica makes
its own pages.

The column store's freezing writes no record. A following database runs
the same maintenance as any database, so it freezes its trees' rows
into groups on its own schedule, and its groups need not be cut where
the primary's are. That is harmless, because a group holds only rows
every snapshot sees, and it is one more reason replication moves records
and not pages. A load written straight to groups is the one record that
carries layout. Its record holds the group's extent, the bytes its
segment holds, so a backup replica makes the group from the log alone and
places it in any segment of its table (D1146).

A plug-in engine whose tables the log and the database's files carry is
replicated as any engine is, by the same replay. An extension's engine
keeps its rows in its program's care, outside the directory, and its log
holds only what came after the program's checkpoint. So a database a
group keeps makes no table of it, as 12.1 says (D225). An extension
itself is made on a replica from its logged statement, which carries
what the replica needs to find and check it (D168).

## 12.9 Why it can be simulated

The consensus has no I/O, no clock and no thread, and the driver is
stepped without threads of its own. So a simulator can own time, the
network and the disks. From a seed, it delays, drops, duplicates and
reorders frames, partitions the group, crashes replicas and makes them
again from their journals, loses writes not yet durable, fails disks
and changes the members, while the primary's database appends records
(D57).

Every replica runs the real driver. Its database is either a model or a
real Turborel database following through `Standby` and serving SQL as
primary. A checker looks at every step. Committed records survive view
changes in order, at most one primary serves a view, no primary
confirming reads has a later view served (D1417), a replica that learns
an epoch without it is told removed and its database refuses statements
by the end of its driver's turn (D3333), and once the faults stop the
group converges. A failure names its seed, so the run can be
made again exactly. Tests in real time could not reach most of these
orders of events, and a seed reaches each of them again at will. A
reader on the primary's real database also reads spread over the
members, served over links in memory that fail as the seed draws, and
its rows must be those it reads alone in the same snapshot (D1519).

The simulator also runs many groups at once on many nodes, under one
seed (D1880). A node hosts one replica of several groups, so a node
killed crashes each of them at any step, and a partition cuts links
between nodes one way each, in any shape (D1881). A node's clock is
moved at times, within the maximum offset and past it, and its
replicas tick with it. A node that finds itself past the offset from
most of the others stops serving until the clocks are set right. A
replica made again may come back at a new address, and a group may
stall whole, as in a single group's runs. Beside
the groups run stand-ins for what is still to be built. A toy store's
transactions are the groups' records, a page service's shards follow
the logs and are lost and made again from a store that dies at its
changes, and pages pass between nodes by a post that loses, doubles and
reorders them (D1882 to D1884). Each part's generator is split from the
seed in one order and nothing runs on another thread, so such a run too
is made again exactly from its seed.

The toy store's transactions are checked as a history, by a checker of
the test support's own (D1885). It builds the graph of dependencies
between committed transactions that Adya's thesis defines, finds its
strongly connected components, and looks within them for the shortest
cycle of each class, and for reads of aborted or overwritten versions.
Each isolation level is checked only for what the standard says it
excludes (D1886). The same workloads run over a toy store with flaws
planted, where each anomaly must be found, and over a Turborel database
at every level, where none its level excludes may be (D1888, D1889).

## 12.10 Parts of a query on other members

Every member holds the whole database and reads it at the primary's
timestamps, so a query's parallel part may read some of its morsels on
the other members and give the rows it gives read alone (D1511). The
asking node sends its statement's snapshot as a value, its timestamp and
the log position through which every commit at or before it has its
record (D1506). A member reads it only once its position applied reaches
that position, waiting a heartbeat and a tick, and only if no horizon it
has given is past the snapshot, else it declines (D1505, D1512).

The part travels as a fragment, the pipeline below the operator that
ends it (D1507). The member cuts its copy where the asking node cut its
own, at row ids and index keys, which the log makes the same everywhere
(D1508). An index of any method is cut in an order every member shares
whatever shape its copy has, and a nearest read in the parts its index
gives, each morsel's best rows merged by distance and row (D1570,
D1579). A graph's nearest read is cut into shares of one whole walk,
which each member makes of its own graph, and a member walks parts
only of a graph whose sequence and fingerprint are those of the graph
that cut (D1584). An IVF index's copies probe the same lists for an
accuracy, as the counts its primary measured are logged with what it
trained, and its search of the k nearest is read in rounds of a list a
morsel, a member's morsel telling its list's tally in the message that
ends it, beside its rows, from which the asking node decides where the
serial search stops (D1580). What a member cannot evaluate alone keeps
the part home (D1509). A value of a kind built in goes, as a geometry or a vector
does, and so does a prepared call, as the function it is prepared
from. The rows a member gives back are read among the asking
database's own kinds (D1608). The probe of an index scan goes with the conjunct it decides (D1571), and
the operands a hash join builds go as the rows the asking node built,
so every member numbers its matches alike (D1510).

The morsels are dealt to members by their threads, and each member is
fed by a thread of the asking node's. A thread here takes a member's
morsel once the member gave it whole, waits for one begun, and reads one
not begun itself (D1514). A member runs as the asking session, its
SELECT checked in the member's catalog (D1516). The link is a connection
to the member's replication listener under the same mutual TLS, kept
alive by the consensus's heartbeat and given up after its view timeout,
as is a connection the member never answers. A node stopping ends its
parts' links and lets the parts it serves roll back before its database
closes (D1515). Whatever a member does, declining, failing, cut off or
stopped, its morsels not given back whole are read here, so the
statement's rows and errors are those it gives alone (D1519). The planner
spreads a part only where the rows it reads, zones passed by left out,
outweigh those sent back and each morsel's round trips, where its
threads here read more than a part costs to open, and only as far as
EXECUTOR.SPREAD_MEMBERS asks (D1517, D1518). A nearest read in rounds
is weighed by the measured work of its lists instead of its table's
rows, and spreads only where that work outweighs each round's start and
its links, so a short one stays home on one thread (D1580), and
EXPLAIN shows where its morsels ran (D1513). The count weighs each
member by the threads it gives, EXECUTOR.SPREAD_WORKERS or else those it
stated in the offer that began its link, members sharing the part's room
of threads in order, the last a share (D1518). A node of one thread counts the same with its
one thread here, and spreads a part of degree 1 that its members are
worth (D1511, D1518). A cluster range's followers take parts in the
same way, and chapter 14 tells how its writer finds them. Their log
holds the service's own records beside the database's, a claim or a
floor, which no follower's replay reaches. So a follower whose read of
the log gives no record past those it replayed has replayed through
where that read's node knows the log committed, and serves a part whose
position is such a record (D4285).

## 12.11 Work left on a stopped member

A replicated database is never opened by a command on its directory,
since its catalog changes only through the group's log and its journal
is read only as its node starts. So two commands on a stopped member
leave a request in its directory, written whole beside its name and
renamed into place, and the node takes it up as it next runs (D2910,
D2914). The command first takes the directory's lock and finds the
member's journal there. That is the recovery material, since whoever
holds a member's directory and its place in the group holds every row of
the group and could serve as its primary (D2911).

An owner recovery holds the owner's new verifier. As the node starts,
its database opened from its own files and journal and not yet joined
to the group, it notes beside the request the verifier that database
holds for the owner, the one held as it stopped (D3560). A password the
group set meanwhile is applied only as it catches up, after the note.
Then it asks the primary of the view it knows, in a frame of
its own that never reaches the consensus, as a follower asks for a whole
run, and asks again as a frame may be lost (D2913). The primary replaces
the owner's verifier only while it is the noted one, so neither an ask
made again after a crash nor a stale note undoes a later password
(D2912). The change is
logged as any change of a user is, so every member applies it, and the
node removes its request once its own database holds the new verifier,
or another.

A take-out makes the journal's state that of the next epoch, of the
member alone, begun at its last record, with every record it holds
committed, in the first view (D2914). The replica made from that state
is the primary of a view it served in, so it starts a view change of
one as it opens, which commits the log as any view change would. The
marks of earlier epochs lie before the epoch's beginning, and none is
entered again. The request is taken as the consensus is first made, and
not when the driver makes it again from its files after a failure of
the disk, and it is removed once the node serves (D2915). The highest
member number the group gave is kept, so the group grows again by the
usual reconfiguration with numbers no old member had (D2916).

The request is removed once decided, so the member keeps the
recovery's outcome apart from it, in a file of its own written whole as
the request is (D3272). The command writes it after the request, and the
node writes each step before the request's removal, so a crash between
leaves a request to decide again and never an outcome of none. The node
learns the change by its own database holding the new verifier, so the
position it keeps is the one its database had applied then, at or after
the record. Only the member that staged the recovery noted the verifier
it replaces, so only it decides and shows the outcome (D3276).

## See also

- Decisions D25, D38, D55, D56, D57, D168, D194, D225, D270, D273,
  D926, D1146, D1225, D1413, D1417, D1421, D1423, D1425, D1429, D1431,
  D1490, D1491, D1492, D1493, D1500 to D1519, D1570, D1571, D1579,
  D1580, D1618, D1680 to D1683, D1880 to D1889, D2755, D2757, D2792, D3640
  to D3642, D3660 to D3662, D4060, D4061, D4140 to D4147, D4270 and D4271 in
  RULES.md, and R-ERR-4.
- The contracts `Consensus`, `Journal`, `Transport`, `StateTransfer`,
  `Standby` and `Log`.
- The modules `replication/`, `src/db/standby`, `src/db`, `src/files`,
  `src/parts` and `src/spread` for parts on other members,
  `server/` for the node and its network, and `support/` for the
  simulator.
- Replication in the Operator's Guide, for replication as an operator
  runs it, and Replication and Archive Plug-ins in the Client Reference,
  for replication's host kinds.
- Chapter 2 for the rule of one replay, chapter 8 for the log and its
  replay, 11.6 for services and reconnects, 13.6 for host plug-ins,
  chapter 14 for groups that hold only a log, the log service of a
  cluster.

Previous, [The Server](11-server.md). Next, [Plug-ins](13-plugins.md).
