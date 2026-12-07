# Replication and Archive Plug-ins

[Contents](README.md)

A node's replication ([Replication](../operator/09-replication.md)) is
made of four parts. They are the transport that carries its group's
frames, the log that keeps its records durable, the state transfer that
brings a replica far behind up to date, and the consensus, the protocol
itself. Each may be served by a host plug-in in
place of the built-in one, and so may a backup's archive. The built-in
parts stay. TCP, the log in the database's files, the differences of
pages, and Viewstamped Replication serve wherever no plug-in is
declared.

These are host plug-ins ([Host Plug-ins](12-plugins-host.md)), not
extensions. They are declared by the host,
started before any database opens, and never installed by SQL, because
a replica's parts and a restore's archive are needed before there is a
catalog to install anything in.

## Declaring them

A host plug-in's manifest names each object it serves with HOST and the
words of its kind.

```
HOST REPLICA TRANSPORT <identifier>
HOST JOURNAL <identifier>
HOST STATE TRANSFER <identifier>
HOST CONSENSUS <identifier>
HOST ARCHIVE <identifier>
```

The example plug-in's manifest, as the tests write it, serves a
transport, a log and a state transfer.

```
NAME REPL; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE 'plugin_example';
HOST REPLICA TRANSPORT LOOP;
HOST JOURNAL KEPT;
HOST STATE TRANSFER SHIPPED;
```

The host declares the plug-in in PLUGINS.HOST, as `NAME=directory`, the
directory under one of PLUGINS.DIRECTORIES. A node takes at most one
object of each replication kind, and each object keeps a process of its
own for as long as the replica runs, so PLUGINS.PROCESSES must be at
least the number of objects the plug-in serves. An archive's name is
the scheme of the locations it serves, case aside, so `HOST ARCHIVE
vault` serves `vault:...`. As every host plug-in, they are started by
the host before it opens a database (`Database::start_host_plugins`),
and a restore starts them itself.

## Failing stop

Every replication plug-in is fail-stop. Any failure of a call stops the
part, the replica's driver halts, and the node stops. Every statement
after fails with SQLSTATE 38T11, and the database recovers from its
files and log as it next starts. A failure is an ERROR answered, a
process that ended, a call that timed out, or an answer too long or not
of the protocol. A replica that went on after a part that may have half
acted could diverge from its group, and one stopped cannot. The
deterministic simulator kills each kind of plug-in at moments its seed
chooses, before and after the call was carried out, and checks that no
replica diverges or acknowledges a record that was not durable.

The driver calls its parts under its own lock, as it calls the built-in
ones. A host call runs no SQL, so it cannot re-enter the database, and
PLUGINS.CALL_TIMEOUT_MS bounds how long the lock is held.

The archive is the exception. A program's own ERROR fails only the call,
so a backup, an archive round or a restore fails as it would with a
built-in target out of reach. A process that fails still stops the node.

## Replica transports

A transport links a replica to its group's members and carries frames
between them.

```text
TRANSPORT    1 open         me u32 | configuration              -> members
             2 send         to u32 | frame bytes                -> sent u8 (0 to no member)
             3 receive      (nothing)                           -> count u32 | (from u32 | frame bytes)...
             4 reconfigure  configuration                       -> members
configuration: count u32 | (id u32 | address str)...
members: count u32 | u32...
```

A frame sent costs one call. The frames arrived are taken by one
RECEIVE at the start of each turn of the driver, so a transport that
receives nothing still costs a call a turn. The members are kept as
OPEN and RECONFIGURE answered them, and asking for them costs nothing.
A frame is a field of a whole message of the protocol, which the host
reads whole or refuses, so a program that ends while writing one gives
no part of a frame. A frame the program loses is as one the network
loses, which the consensus recovers.

A plug-in's transport offers no capabilities, as the server's links do
in the offer after their hellos, so its consensus is told nothing of what the members'
links speak, and every frame it is given it carries (RULES.md D1680).

## Logs

A log, an object of the kind JOURNAL, keeps a replica's records, the
marks of its reconfigurations and the consensus's own state.

```text
JOURNAL      1 open         (nothing)                           -> held
             2 persist      at u64 | record bytes               -> (nothing)
             3 truncate     after u64                           -> (nothing)
             4 retain       through u64                         -> (nothing)
             5 mark         at u64 | mark                       -> (nothing)
             6 state        state bytes                         -> (nothing), durable with every write before
             7 sync         (nothing)                           -> positions
             8 flush        (nothing)                           -> positions, every write durable
             9 delivered    through u64                         -> (nothing), durable with the next sync, flush or state
mark: epoch u64 | configuration
held: durable u8 | state (u8 0, or 1 and bytes) | first u64 | count u32 | record bytes... | count u32 | (at u64 | mark)... | delivered u64
positions: count u32 | u64...
```

Each write costs one call. A record is acknowledged only once SYNC or
FLUSH names it. They answer the positions made durable since either last
answered, each once, in the order persisted, those truncated since among
them. The host keeps the positions persisted and not yet named, and a
position named out of that order, or never given, stops the node. A
program that ends while appending acknowledges nothing more, and the
log opened again must hold only what it named.

DELIVERED tells through where the replica's database may be given the
records committed. The log keeps the last one told, and it is durable
once a SYNC, FLUSH or STATE after it has answered. OPEN answers the last
made durable as `delivered`, or 0 if none was. The host gives its
database the records through a position only once that holds, so a
database opened again after a crash recovers through it and serves no
less than it served. A log that answers OPEN with a position no
SYNC, FLUSH or STATE made durable can open a database through records a
crash took, and one that keeps no position opens it from its last
checkpoint alone (RULES.md D4146).

SYNC is called under the driver's lock, as every call of a part is, so
the replica takes no tick and sends no heartbeat until it answers. The
built-in log waits on its disk with no lock held, on a job of its own,
`turborel-replica-sync`, so a slow disk holds no heartbeat (RULES.md
D1635). A plug-in log whose SYNC waits on a slow disk holds them all
the same, and a primary whose SYNC takes longer than a view timeout
([Replication](../operator/09-replication.md)) is given up by its
backups as if it had stopped. So a log should make its writes durable on
a thread of its own, as they come or at once in groups, and answer SYNC
at once with the positions durable so far, waiting on nothing. Positions
made durable after one SYNC answered are named by the next, which the
driver asks for at each turn. A log that answers so is as safe, as a
record is acknowledged only once named, and holds no heartbeat.

## State transfers

A state transfer's program makes and reads the transfer's frames, and
the host keeps what is served and what is fetched.

```text
TRANSFER     1 begin        from u32                            -> fetch u64 | request
             2 take         fetch u64 | frame bytes             -> done u8 | request
             3 fetched      fetch u64                           -> manifest
             4 chunk        fetch u64 | file u32 | at u64 | max u32   -> bytes | digest u64
             5 serve        to u32 | export u64 | frame bytes | given -> served
             6 export       export u64 | manifest               -> (nothing)
request: u8 0, or 1 and frame bytes
manifest: image bytes | count u32 | (within str | length u64 | owner str)...
given: u8 0, or 1 and file u32 | at u64 | bytes
served: u8 0 (no answer), 1 and answer bytes, or 2 and file u32 | at u64 | length u32 (a piece wanted)
```

Serving, the database's export is told once (EXPORT), and each request
answered by SERVE, which may ask for a piece of one of the export's
files, given back with the request again, at most 64 pieces an answer.
A request served costs one call and one more a piece. Fetching, the
requests BEGIN and TAKE give are sent, and the answers taken, until TAKE
says the fetch is done. Its files are then copied out by CHUNK, one call
a chunk. Each chunk carries a digest, XXH3-64 of its bytes, which the
host checks before it writes the chunk to the database's `transfer/`
directory. Nothing is installed until every
file is staged and made durable, and a program that ends mid-chunk stops
the node. The replica started again clears `transfer/` and fetches
anew, so nothing half fetched is ever installed.

A manifest's owner says whose each file is. It is empty for the
database's own, `log`, `spill`, `server` or `unknown` for those kinds,
and `plugins/` and the name for a plug-in's, as its directory is named.
A program passes the manifest back as it was told, and an owner of none
of these is refused as malformed.

The example's SHIPPED keeps each fetch in a directory of its own,
`shipped/` of its working directory, cleared as the fetch begins. Its
request names a file and an offset, or asks for the manifest, and its
answer carries the manifest or the piece, which it appends to its file.
CHUNK reads the files back, 64 KiB at most a call, so a file of 200,000
bytes is staged in four chunks. The tests kill it after the first chunk
of a file and check that the node stopped, and that the node started
again clears what was staged and fetches every file whole.

## Consensus

A consensus is a deterministic machine of inputs and outputs, so it can
cross a pipe. One STEP gives every output of an input in one answer, and
the driver never acts on part of a step.

```text
CONSENSUS    1 open         me u32 | configuration | held (u8 0, or 1 and held) | nonce u64   -> (nothing)
             2 step         input                               -> count u32 | output...
             3 describe     (nothing)                           -> str
input:  1 append record | 2 received from u32, frame | 3 tick | 4 persisted u64 | 5 applied u64
        | 6 installed holds u64, records | 7 retain u64 | 8 reconfigure record, configuration | 9 opened u64
        | 10 hand over to u32
output: 1 assigned u64 | 2 persist at u64, record | 3 truncate u64 | 4 retain u64 | 5 state bytes
        | 6 send to u32, frame | 7 committed u64 | 8 deliver u64 | 9 outcome at u64, kept u8 (0 no, 1 yes, 2 unknown)
        | 10 role u8 (0 backup, 1 primary) and a primary's view u64 | 11 fetch from u32 | 12 mark at u64, mark
        | 13 reach configuration | 14 epoch u64, configuration | 15 retire | 16 event | 17 lease u64
        | 18 handed u8 (0 begun, 1 not serving, 2 no member, 3 primary, 4 behind) and a begun's view u64
        | 19 rejoining | 20 rejoined through u64
event:  1 view changed view u64, primary u32 | 2 frame refused from u32, why str | 3 append refused
        | 4 recovering | 5 recovered view u64, from u32 | 6 reconfigured epoch u64, configuration | 7 removed
        | 8 foreign at u64
```

Each tag stands for one of the replication crate's `Input`, `Output` or
`ReplicaEvent` variants, but for a tick the driver took late, at once
with others as it did not run while they came due (`Input::LateTick`),
which crosses as tag 3, a tick. The built-in consensus counts no silence
of its primary in a late tick, so a stalled replica counts its stall as
one tick (RULES.md D1624). A plug-in's consensus counts each tick it is
given. OPEN gives a replica made again what its log
held and its recovery's nonce. Each input costs one call. A step that fails gives no
outputs and the node stops before it acts on anything. The consensus
made again is opened from the log, which holds everything it made
durable, so one killed while it changes views recovers as a replica
that crashed does.

A consensus made again answers REJOINING as it is opened, and its
replica then takes no login and serves no read (SQLSTATE 08T02). It
answers REJOINED once it takes part in its group again, with the
position the group's log reached in the view it rejoined, and the
replica serves once its database holds the log through it. Each later
view it enters may answer REJOINED again, and the latest is waited for.
A consensus that answers neither has its replica serve at once, as
before it rejoined, which may serve a state older than one it served
before a crash (RULES.md D4144, D4145).

A plug-in's consensus is not told what each member's link speaks
(`Consensus::spoken`), which the built-in consensus is told so that it
asks no member a question that member's release cannot answer (RULES.md
D1682). Its frames never begin with a first byte the registry of the
links' frames gives the driver, 0xF0 up, the offer 0xF3 among them, and
need no capability
(D1680, D1681).

The example plug-in serves no consensus, as one would need a whole
protocol of its own. The simulator's stand-ins serve one through the
real bridges, killed at moments each seed chooses and in the middle of
view changes, and the group stays safe and converges.

## Archives

An archive serves the backup targets of one scheme, with the calls a
target of an installed extension has ([Plug-ins](07-plugins.md#the-plug-in-protocol)),
its kind's code 36 in place of 8. An archive is an object of its own,
apart from a kind 8 target of the same name that the same program
serves, and each keeps its own stores and uploads ([Backups and
Recovery](../operator/10-backups.md)). A restore starts the host
plug-ins before it does anything, so a location of an archive's scheme is reached with no
database open. A target the host registered serves its scheme first,
then a host plug-in's archive, then an extension's target.

## Serving them from the SDK

The SDK gives a trait for each kind, `ReplicaTransport`, `Journal`,
`StateTransfer` and `Consensus`, and an archive is a `Target`. Each is
registered by a method of `Plugin` naming it. The SDK computes each
chunk's digest itself.

```rust
use turborel_plugin::{Answer, Member, Plugin, ReplicaTransport, serve};

#[derive(Default)]
struct Loop(Vec<u32>, Vec<(u32, Vec<u8>)>);

impl ReplicaTransport for Loop {
    fn open(&mut self, _me: u32, configuration: &[Member]) -> Answer<Vec<u32>> {
        self.0 = configuration.iter().map(|m| m.0).collect();
        Ok(self.0.clone())
    }
    fn send(&mut self, to: u32, frame: &[u8]) -> Answer<bool> {
        self.1.push((to, frame.to_vec()));
        Ok(self.0.contains(&to))
    }
    fn receive(&mut self) -> Answer<Vec<(u32, Vec<u8>)>> {
        Ok(std::mem::take(&mut self.1))
    }
    fn reconfigure(&mut self, configuration: &[Member]) -> Answer<Vec<u32>> {
        self.open(0, configuration)
    }
}

fn main() {
    let _ = serve(Plugin::new("1.0.0").replica_transport("LOOP", Loop::default()));
}
```

## See also

[Replication](../operator/09-replication.md) tells how a replica group
is run, and [Host Plug-ins](12-plugins-host.md) how a host plug-in is
declared and how it fails. [Plug-ins](07-plugins.md) gives the plug-in
protocol and the SDK.
