# 11. The Server

A Turborel database can be served to clients over a network, embedded in
a program, or both at once. This chapter says how the server is built
around the database without the database knowing it, how its threads
divide network work from statement work, what a connection holds and
how its session lives and ends, and how the protocol grows while its
version stays 1. The frames themselves are in The Native Protocol, in the
Client Reference.

## 11.1 Three modes over one core

The core library runs a database for any program that links it. The
server crate serves that same database to clients, and the program
`turboreld` runs one server. A program that embeds Turborel may serve
its database too, beside its own sessions. There is one core, so the
embedded database and the served database are the same database (D42).

Each crate depends only on those below it, as 1.2 draws them. The
server crate depends on the core, the protocol crate and the
replication crate. The protocol crate holds the native messages and
their encoding with no I/O, so the server and the client share one codec
and tests check it byte by byte. The server never depends on the client,
nor the client on the server. The core depends on nothing (D3).
Cryptography comes from vetted crates in the server, in the client and
the protocol crate under their features, in the program for the
certificates its `tls init` makes, and in plug-ins, and never in the
core (D26, D3215).

The core knows nothing of a server. It has one contract a server fills,
`ServedConnections`, which lets an owner end or cancel a connection by
its id in SQL. With none registered, no connection is served (D42). It
also tells whose a connection is, so a holder of the role USER_ADMIN
ends only the connections of the users it manages, and one whose user
it does not tell is ended by the owner alone (D2746). The
server adds what it shows, the tables of connections, their attributes
and its counts, and the function that reads a request's attributes,
through the same extension points a plug-in uses. Its settings are
declared on the database, as a plug-in's are (D36). So the server is a
guest of the database, and a program that wants a different server can
build one on the same points.

The server has extension points of its own (D39). An `Authenticator` is
how a client proves who it is. A `Listener` is where connections come
from, and TCP, local sockets and named pipes are built in. Each
connection a listener accepts is a `Transport`, a stream read and
written, which may say how a thread reads it directly. A `Protocol`
is how a connection is spoken to, and the native protocol is the one
built in. A program that wants another protocol serves it through a
host plug-in's listener, which takes connections however it likes and
relays their bytes to the native protocol (D254, D255).

## 11.2 Statements never run on network threads

Network I/O runs on asynchronous tasks, and those tasks never run a
statement. A statement may wait for a lock, a page or a sync, and a
thread doing I/O that waited so would stall every connection it serves.
Statements run on blocking workers instead, and a setting bounds how
many run at once. The checks of a sign-in, slow on purpose because a
password is hashed slowly, run on threads of their own under a bound of
their own. Clients that never finish signing in cannot keep the
statements of those who did waiting (D42).

The core never sees the asynchronous runtime. It is standard library
only and blocking, so it can be embedded anywhere. This rules out
statements written as asynchronous code, and it rules out a statement
holding a thread that other connections need. Every thread the server
makes is made in one place and named as the server's, so an operator's
tools tell them from the database's own (D55).

The runtime cannot add or drop I/O threads once made, and a connection
stays with the reactor that took it. So the I/O threads are made for
the processors the process may run on as it starts, its affinity within
its quota, since threads past a quota spend it early in each period and
leave every thread throttled for the rest. An allowance that grows later
gives its processors to the workers, as the I/O threads only move
requests. The blocking workers are made as statements need them and let
go when idle, and SERVER.WORKERS, whose default follows the processors
counted, bounds them, so they grow and shrink with the allowance (D1453,
D2520, D3702). Where the system lets a look at a client return at once,
nothing the server does each moment wakes an idle thread of the pool, so an idle one reaches the pool's keep alive and goes, and
the threads a busy moment made do not stay with what their statements
left in them (D3704).

## 11.3 A connection's session and its home

Each connection has one session, and each statement it runs is a direct
SQL statement in the standard's sense. A session ended by its client
ends as SESSION.COMMIT_AT_END says. A session lost, by a dropped
connection, a timeout or the server stopping, rolls back, as the
standard has a session that ends unexpectedly do (D42). A transaction
with a statement that failed by a conflict, or by a state of the
transaction rollback class, is rolled back at the end whatever the
setting says, since its client may take it for failed (D1415).

A connection runs one request at a time, in order. A client may send
requests before the last is answered, and each is answered in turn. The
replies of requests that came together leave together, never held for a
request not yet sent (D231). Requests never run side by side on one
connection, because a statement's replies must not interleave with
another's.

A request runs on a worker that is lent the session, its prepared
statements and their cursors, and the connection's stream. The worker
writes the replies itself, a batch at a time, each batch bounded in time
(D42). So a client reading slowly holds a worker and one batch of
memory, and a client gone fails a write, so the worker stops fetching.
The core allows this because a session is used by one thread at a time
and may move between threads between calls (D27).

A connection that keeps sending requests gets a home, one thread that
runs each of its requests while they keep coming (D767). Memory a
statement takes is then freed on the thread that took it, and what the
session keeps between statements stays warm in that processor's caches.
The deeper reason is locks. A statement may wait for a row lock another
connection holds. If many connections shared a few threads, the holder's
commit could queue behind its own waiter on the same thread. With a
thread for each busy connection, no session waits behind another's
statement. An idle home gives its thread back, and the homes never hold
the threads the bounded workers need (D768).

A commit waiting for the log's sync runs nothing and holds no lock, so
its worker gives its permit up for the wait and takes it again after
(D3830). A statement waiting for a lock gives it up too, as does one
waiting for the sync of a commit it read while not yet durable
(D3832). The engine tells the thread as such a wait begins and ends,
the outermost of waits within each other alone, and the thread keeps
the request's hold where those calls reach it. Without this the
commits that wait for one sync could be no more than the workers, and
waiters as many as the workers would leave the transaction they wait for
no worker to end with. No thread that waits on another transaction holds
a permit, so the bounded workers never deadlock against the locks.

The worker also reads its client's next request itself when it comes
soon. The stream is handed to the thread, the runtime letting it go, so
an answered request wakes only the thread that runs it (D42). Over TLS
the worker drives the encrypted session over the socket itself, and the
runtime takes the same session back when no worker has it (D230). A
request that comes later is read by the connection's task through the
runtime and handed to the home again. A connection attached as a
debugger is never read so. A thread blocked in a read hears nothing but
its client, so the connection's task waits for the request and for the
debugged session's next event at once, and sends the event as it comes
(D1476).

```text
client -> connection task (runtime)    first request, or a slow client's
            |  hands the request, the session and the stream
            v
          home thread    runs it, writes the replies in batches
            |  next request comes soon  -> read here, run here
            |  none comes soon          -> stream back to the task
```

This design rules out a fixed pool multiplexing sessions, and with it
the stealing of work that would move a session between threads. Its
cost is a parked thread for each busy connection, which the bound on
places keeps in check. A stream that cannot be handed to a thread, such
as a named pipe, keeps the runtime's slower path.

The core offers one more choice the server takes. A served session's
transactions leave their garbage collection until the reply is sent, so
a client waits for its commit and not for the cleanup after it (D450).

## 11.4 The services a server shares

Every connection of one database a server serves shares the same
services. These are the database, the authenticators, the bound on
workers, the rows it shows of each connection, and the checks of
sign-ins, the database's own share (11.9). Beside them are the server's
own, which every connection of every database shares, the places of
waiting threads, how far the server has come to stopping, and the keys
that cancel statements. A `Protocol` is given a connection with its stream, its peer
and these services. Its contract is to authenticate within the sign-in
time limit, to run each statement on a worker through the services, and
to end its session on a worker.

The rows shown of a connection hold its counts of bytes received and
sent, a block of its own that only the thread holding its wire writes.
As a connection's row goes, its bytes are added to the sum of those
closed. The database's own counts, of rows, pages and the log, are kept
where their work is, and are summed through a handle that keeps the
database alive only through a read. So no statement and no reply takes a
lock to be counted, and the sums are made as the server's table of
counts is read. The bytes on disk it shows are the file manager's own
count, the one the storage limit admits a change against (D1487), so
what the operator watches is what the limit sees. The table shows when
the database's counts began, kept as it is opened again in place, and
when the server's own did, as it started, so a reader tells a restart
from a quiet spell (D2551). A worker's permit times its own wait, and
the connection tells the session before it runs the request, so the
statement counts its wait for a worker (D2543).

The server's limits are the database's settings, read as they are
needed, so a change takes effect without a restart (D36). The program's
command line says where the database, the log and the keys are, never
how the database behaves. A configuration file is only another source of
settings, with no meanings of its own (D42). This rules out a server
configuration that disagrees with what SQL shows.

Authentication is an extension point of the server. The database keeps
users with an opaque verifier, so the mechanisms that make and check it
can change without the core knowing (D43). The server has mechanisms
that send a password over a secure channel, prove one without sending
it, bind that proof to the TLS connection so a relay in the middle is
refused, accept a verified certificate, or trust a local client when the
operator allows it. The common name that maps a certificate to its user
is read by the protocol crate, which a client reads the certificate it
presents by too, so both ends read one name one way (D2561). An
extension may bring another mechanism, which
clients may ask for by name (D169). An unknown user is refused exactly
as a wrong password is. Each user takes passwords, certificates or both,
and the core answers the mechanisms through two questions, which
verifier a password is checked against and whether a certificate may
name the user, so a user a mechanism may not sign in looks to it like a
user not there and is refused the same way (D2730, D2732, D2733). A
user may keep a certificate cutoff. The TLS handshake hands the
mechanism the certificate's notBefore with its common name, and once
the certificate is found the user's, one issued before the cutoff is
refused with a code of its own, so its holder knows to get a new one
(D3021, D3023). Failed sign-ins slow the address they came from
and never the user, because locking a user out would let anyone lock out
anyone (D43).

TLS and cleartext share one port, and the first byte tells them apart,
since a TLS handshake begins with a byte no native message begins with
(D42). Certificates are taken again without a restart. The members of
a replica group link on a listener of their own and show each other a
certificate of their own, so the one clients are shown need serve only a
server, while each member's serves both ends of a link and is refused at
once when it cannot (D1625, D1626). It is taken again as the server's is
(D1627).

What TLS offers is the database's to set, as its files are. A client's
connection takes TLS 1.3 alone unless the operator lets an older client
take TLS 1.2 too (D2756). The links between members take TLS 1.3 alone
whatever that says, since both ends are always Turborel (D2755). Keys
are agreed by the groups the operator names, in order, a hybrid of a
curve and ML-KEM first by default, and ML-KEM-1024 alone where CNSA 2.0
is asked for (D2757). The names live below the server and the client,
so both ends spell them alike, and the client offers the same defaults
unless told otherwise (D2758). A certificate of ML-DSA needs no code of
the server's own, as rustls loads its key and verifies its chain, and
it is carried by TLS 1.3 alone (D2759). Each is read with the files, so
a change is taken by the next connection or link, never by one already
up.

## 11.5 Every connection is bounded

A server must survive slow clients, hostile ones and clients that
pipeline faster than they read. Every client is bounded in time, by
limits on signing in, on idling and on idling inside a transaction.
Every client is bounded in memory too (D233). What a client sends is
taken as its bytes arrive, never reserved whole as a header declares, so
a client that declares a long message and sends little holds little. A
connection whose replies are still queued is read no further. This
rules out a server that a client can make allocate by lying.

A client may vanish while its statement runs, its locks still held. A
watch looks at a copy of the connection's socket while a worker has the
stream, and a client gone has its statement canceled and its session
rolled back (D335). The look returns at once whatever the socket's mode
where the system allows, so the connection's task makes it itself
(D3704).

The process's soft limit of descriptors bounds its files and its
connections together. The server raises it as it starts, by default to
the hard limit, or to what a setting asks, and what the system refuses is
told and never stops it (D3708). Each database's default bound on its open files is
a share of what the connections and threads leave, and a connection past
what the files and threads leave room for is refused as one past the
limit of connections is, so no descriptor runs out as a client arrives.
A flush of the pool writes each file's pages together, so a bound below
the files a flush writes opens each of them once (D3703). Memory bounds
the connections too. A login is charged its connection's floor of the
budget of the database it enters, and is refused only if the floor does
not fit once the threads' copies of pages and the pool have given way
(D3910). TCP keepalive finds a machine that is gone without
closing anything (D42). A client that closes its side after its requests
still hears every reply (D234). The server ends its own side the same
way. Every connection it closes is shut down first and then read a
bounded while, until its client closes, so the close resets nothing and
the client reads the last reply, a refusal among them, on every platform
(D3090).

An operator ends or cancels a connection by its id (D42). A cancel from
the client comes on a second connection that carries only the key Ready
gave its session (D45). A TLS stream cannot have a second writer, so a
cancel cannot share the stream, and a key per session means a cancel
never stops another session's statement. Each statement also runs in a
window of its own, so a cancel that arrives as a statement ends never
stops the next one (D44, 10.7).

A server told to stop takes no new connection, lets each finish the
statement it runs, sends the replies in flight whole, and closes. Past
its time limit, or told again, it hurries and cancels what runs (D42,
D235).

## 11.6 Sessions, services and replicas

The server tells a client its session's settings as the session begins,
and each one a statement changes, so the client reads a setting with no
round trip (D190). One of them says whether the database takes changes,
so a client of a replica group tells a primary from a replica without a
query.

A session begins with its user's default role where that role is still
granted, and a role the connection names in its Hello is set over it
before Ready, refused with the standard's 0P000 (D2603, D2605). The role
rides in the Hello, not in a SET ROLE after it, so no statement of the
session runs without it and a pool gets it in the login's round trip. A
default role granted no more is passed over, never refusing the login,
and told as a warning before Ready, its diagnostics sent as any later
Notice's are (D2604).

A user the owner grants USER_ADMIN manages the other users but the
holders, itself, the users the owner protects and those that hold more
than it does, and sees their connections (D3060 to D3062). Its power is
read from the grants as each statement runs, never from the role a
session set, so a revoke takes it at the holder's next statement on
every member (D2742). OPERATOR, MONITOR and BACKUP are read the same
way, so the owner's revoke of OPERATOR refuses the holder's next SET
DATABASE or move of the primary on whichever member serves it (D3006).
The node's operator also changes the storage limit and the client
authorities with no session, as SIGHUP takes them again from the
configuration file beside the hold (D3007).

A commit's completion carries the log position of its commit record.
A session on a replica may name that position and have each statement
wait until the replica has applied the log that far, so it reads what
the commit made (D194). The position is the same one that orders commits
in the log (8.1).

A replica's database may be opened again in place, the same database
handle recovered from its files, when its group changes view. Each such
opening begins another service of the database. A session of an earlier
service is refused as a connection lost, which clients and pools take as
a reason to connect again (D1413). A sign-in is refused while the
database is being opened again, and a sign-in whose check began before
an opening and ended after it is rejected as a connection, never refused
as a wrong password. The users it read may have been the empty set an
opening begins from, so its refusal would say nothing of the password,
and it is not counted against the client's address (D1427). The server
asks a session for its service before it looks its user up, so no
session is told its user is dropped when only its database is opened
again. A sign-in whose session is made just before an opening is
rejected as a connection too, with the code that tells a client to wait
the opening out, and not refused as a connection lost, which a client
would take as a failure of its own.

A database its node's operator holds REFUSED turns its sessions away by
a check of the same kind, at sign-in and before each request, with a
state of its own, 08T01, which a client never retries (D2486). The
sign-in is refused only once its proof is checked, so the operator's
message is told to no one who has not proved who it is, and a user
granted the owner's BACKUP is left be, so backups go on under the hold.
The links of a replica group are no sign-in, and the hold leaves them be.

A statement is checked as it begins, and what it changes outside a
transaction is made later. So its call keeps the service it began in. A
change of the definitions it makes outside a transaction, a restore
point and a reconfiguration of the group are refused as a connection
lost unless the database is in that service still and is not being
opened again (D1413). The check is made under the turn that orders
changes of the definitions (5.3), which an opening holds as it begins
its service. So no such change is made on the state an opening begins
from, which has no log, nor logged by a later service.

A primary confirms that its group still follows it before each statement
runs, and a statement it cannot confirm within a view timeout fails as a
connection lost too (D1417, D1623). The server does nothing special for either case. The class of
the error tells the client to reconnect, and the settings it is told
lead it to the primary. Sections 12.4 and 12.6 say why these states
arise.

## 11.7 A protocol that grows by capabilities

The native protocol is version 1, and it stays 1 for as long as no
change needs another (D45, 2.13). It grows by
capabilities instead. A client names what it asks for in Hello, and
Ready grants the part of that the server serves (D185). A name the
server does not know is ignored, so a client and a server of different
releases agree on what both know. Each behavior added after the first
form has a capability, and a peer never sends what it is not granted. So
a client that asks for nothing speaks the first form byte for byte. A
request of a capability not granted is a failure of the connection.

A message gains fields as its tail, each field a tag of its own, the
tags in increasing order and never reused. A field is written only where
its capability is granted and it has something to say, so a message
whose tail is empty is its first form (D185). Compression is such a
capability (D196).

A capability may give meaning to what a peer of an earlier release
sends already. The capability `range` says the Hello attribute of that
name names a cluster's range, and a node that does not write the range
refuses the connection before sign-in with SQLSTATE 08T03, the writer's
address its detail (D3610, D3611). The attribute is read only when the
capability is asked, so a client of an earlier release that sends one
is served as before. A client of this release asks for `range` whether
or not it names a range, since asking says it reads the bounds a range
keeps, and a range that keeps them refuses a client that does not ask
with SQLSTATE 08T04 (D3619).

The protocol separates two kinds of fault. A frame that is itself
malformed loses the connection, because the stream cannot be
trusted to be in step. A value inside a well formed reply that the client
cannot take fails that request alone, and the client reads past the
rest of its replies, because the stream is still in step (D393). This
rules out losing a whole session for one bad value, and it rules out
going on after a frame that does not parse.

The rule that versions do not change rules out negotiating versions at
all. What would have been version 2 is a set of capabilities a peer may
or may not ask for.

## 11.8 Loads by column

A bulk copy is all or nothing, under a savepoint of its own while its
transaction goes on (D195). It may send its rows as rows of values, or by
column. By column, each column's cells travel as text end to end, with
their nulls and their ends alongside, and the server parses each column
straight into its type (D1148). A load into a column table that
qualifies then writes its frozen groups from those columns, and no row
of values is ever made (D533, D1147). A keyed and indexed table takes
its groups' entries as they are written (D1235).

This is the one place the wire knows about column storage. The client
does not need to know which tables are columnar. It asks for the
capability, sends columns, and the server takes the column path where
the table allows it and the row path where it does not. A design that
always sent rows would make and free a value for every cell only to take
the rows apart again by column.

## 11.9 Several databases in one process

A server may serve several databases at once (D1551). The one it is
made with is its default, of no name. Each other is a database of its
own, made as an embedded program makes one, so its catalog, users,
settings, memory budget, threads and sink of events are its own and no
state crosses between them. The server gives each its own share of
services, its workers, its connections shown, its sign-ins checked and
its authenticators over its own users. A connection is the default's
until its Hello names a database (D1550), and is then moved, its row of
CONNECTIONS with it, to that database's share, which serves it from
then on. What a connection meets before its Hello stays the server's,
and so the default's settings say it. That is where it listens, how many
connections it takes, how long a sign-in may take, the runtime and its
blocking pool, and the keys that cancel statements, as a Cancel names no
database.

The registry of databases is the server's (`databases.rs`). The
default's setting SERVER.DATABASES lists the others by name and
directory, and the registry follows it, opening what it adds and closing
what it takes out, each on a blocking thread. What opens a directory is
the program's (`Opener`), so `turboreld` opens each as it opens its own,
with its own plug-ins, keys, host plug-ins and replica, and the server
knows nothing of files. The core knows nothing of a server either. OPEN
DATABASE and CLOSE DATABASE reach the registry through an extension
point the server registers with its default alone (D1552), so a database
served beside the default names no other.

The program's work on a database it opened begins only once the server
has made its share and tells it so (D1619). A replica's owner and the
settings of its file are logged, and each holds the turn to change the
definitions until its group commits it. Begun as the database opened,
that work could take the turn before the server's own changes, and the
server would then wait for members not yet started and take no
connection. Begun after, it waits alone, and a close ends it by stopping
the node. Nothing a replica's commit waits on takes that turn, neither
the driver's stepping job nor the links, so no other change holding it
can close such a circle, and one waiting behind it ends as it does.
The default's work begins later still, once the server follows the
memory limit, as following sets the defaults the limit gives and is the
last change of the definitions it makes before it takes connections
(D3450). Begun before, the first member of a new group, which serves at
once and alone, would hold the turn and the server would never become
ready.

Closing one sets it closing before it ends its connections, and a
connection that enters a database looks whether it is closing only once
its row is shown there. So each connection is either ended by the close
or turns itself away, and none slips in between. The close waits for
every row to go before the program closes the database. A database whose
node a host plug-in's failure stops is closed in the same way, the
registry watching that database's own stop and failing it on a thread
that may wait, so the process and the others go on. A design that
shared one database's services among all would let one database's busy
workers, failed sign-ins or exhausted budget hold up the others, and a
design of one process for each database would give up the one port and
the shared listener for nothing a database needs.

## See also

- Decisions D3, D26, D27, D36, D39, D42, D43, D44, D45, D55, D169, D185,
  D190, D194, D195, D196, D230, D231, D233, D234, D235, D254, D255,
  D335, D393, D450, D533, D767, D768, D1147, D1148, D1235, D1413,
  D1415, D1417, D1427, D1550, D1551, D1552, D1619, D2755 to D2759,
  D3021, D3023, D3215, D3450, D3702, D3703, D3704, D3708, D3830, D3832
  and D3910 in RULES.md.
- The contracts `ServedConnections`, `ServedDatabases`, `Opener`,
  `Protocol`, `Listener` and `Authenticator`.
- The modules `server/`, `protocol/`, `turboreld/`, `client/` as the
  other end, and `src/db`.
- Running the Server, Users and Authentication, and Connections in the
  Operator's Guide, for the server as an operator sees it.
- The Native Protocol in the Client Reference, for the frames.
- Chapter 2 for the rules of bounded memory and versions, 1.2 for the
  crates, chapter 7 for transactions, 8.1 for the log position, chapter
  12 for replicas, chapter 13 for plug-ins, chapter 14 for the nodes of
  a cluster, which the server crate runs beside its listener.

Previous, [Threads, Memory and Time](10-runtime.md). Next, [Replication](12-replication.md).
