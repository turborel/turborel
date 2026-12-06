# Connections *(extension)*

[Contents](README.md)

## TCP

The server takes TCP connections at the hosts or addresses of
SERVER.HOST, by commas, 127.0.0.1 by default, on SERVER.PORT, 7422 by
default. Port 0 lets the system choose one, which the server says as it
starts.
SERVER.HOST empty takes no TCP connection. Over TCP, a password is proved
only once TLS secures the connection ([Passwords](05-users.md#passwords)),
and a client verifies the server's certificate unless it names a weaker
mode ([TLS](#tls)).

## Unix sockets and named pipes

SERVER.SOCKET names a Unix socket the server takes connections at too,
on Linux and macOS, or a named pipe on Windows. Only this machine reaches
either, so a connection over one needs no TLS, and a password may be
proved over it.

```
$ turboreld --dir db --set SERVER.SOCKET=/run/turborel/socket
$ turborel --socket /run/turborel/socket -U ann -W
```

On Windows, a pipe's name begins `\\.\pipe\`.

```
> turboreld --dir db --set SERVER.SOCKET=\\.\pipe\turborel
> turborel --socket \\.\pipe\turborel -U ann -W
```

The server makes the pipe as the first of its name. So it does not start
if another process holds the name (`cannot listen at
\\.\pipe\turborel`), and while it listens no other process can take
the name. It refuses clients of other machines.

Who of this machine may connect is as Windows secures a pipe by default.
The server's own user, the administrators and the system may connect
fully. Any other user may open the pipe to read only, so can send
nothing, and is closed once SERVER.LOGIN_TIMEOUT_MS runs out. Each such
client holds a connection until then, under SERVER.MAX_CONNECTIONS.
Where other users of the machine are not trusted, keep SERVER.TRUST_LOCAL
OFF, as it is by default, so every client proves who it is.

A client waits for a busy pipe as long as its connect timeout. Once the
pipe is open, its reads and writes are not bounded, as `--read-timeout`
does not apply to a named pipe.

## TLS

SERVER.TLS ON offers TLS on the TCP port, and REQUIRED takes TCP
connections over TLS alone. SERVER.TLS_CERTIFICATE names the PEM file of
the server's certificate chain, and SERVER.TLS_KEY that of its private
key. A client verifies the server by default, `verify-full`, unless it
names a weaker mode ([TLS by mode](../client/01-turborel.md#tls-by-mode)).
It trusts the certificates of the PEM file it is given by `--tls`, and
the platform's authorities only if asked by `--tls-system-roots`. It
checks the server's certificate against the host it names, or against
`--server-name`.

`turboreld --dir DB tls init`, on a database no server holds, makes the
database a certificate authority of its own, and a certificate it signs
for the server, of `localhost`, 127.0.0.1 and ::1 and of each `--name
NAME` given, valid two years, or the whole years from 1 that
`--valid-years N` gives. Two is the longer end of the one to two years
NIST SP 800-57 Part 1 suggests a private authentication key, such as
the server's, be used before it is replaced. Certificates past their
last day are refused by every client, so they are made new before it,
by removing DB/tls and running `tls init` again. It writes the
authority's certificate, the server's and the server's key into DB/tls,
the key readable by its owner alone on Unix, and sets SERVER.TLS ON, SERVER.TLS_CERTIFICATE and
SERVER.TLS_KEY to them. The authority's key signs once and is never
written. A client trusting DB/tls/ca.pem then verifies the server by
name or by address. Each certificate names its key by a Subject Key
Identifier, and names the authority's by an Authority Key Identifier, so
a client's TLS that checks certificates strictly, as a default context
of some languages does, finds the chain. Files already there are never
written over, so new certificates are made by removing DB/tls first.

DB/tls is the node's own, not the database's state. A backup copies
none of it and a restore makes none
([Restoring](10-backups.md#restoring)), and a member that fetches the
database of a primary holding it takes none. `tls init` over a
directory not there yet makes a database kept by no group, and its
directory records so in its file `member`, so it is not then started as
a member of a replica group. Started so, it is refused, saying so, and
is made a group in place instead
([Making a running database a group](09-replication.md#making-a-running-database-a-group)).

```
$ turboreld --dir db tls init --name db.example
SERVER.TLS is ON, by a certificate of localhost, 127.0.0.1, ::1, db.example. A client trusts the authority of /srv/db/tls/ca.pem, as by --tls /srv/db/tls/ca.pem or tls_roots.
$ turboreld --dir db
$ turborel -h db.example -U ann -W --tls /srv/db/tls/ca.pem
```

A server certified by another authority names its files itself.

```
$ turboreld --dir db --set SERVER.TLS=REQUIRED \
      --set SERVER.TLS_CERTIFICATE=/etc/turborel/cert.pem --set SERVER.TLS_KEY=/etc/turborel/key.pem
$ turborel -h localhost -U ann -W --tls /etc/turborel/ca.pem
```

A client that does not use TLS is refused, and so is one that does not
trust the certificate.

```
turborel: SQLCODE -919 (SQLSTATE 08004): this server takes TCP connections over TLS only
turborel: SQLCODE -919 (SQLSTATE 08006): the TLS handshake failed: invalid peer certificate: UnknownIssuer; the server's certificate does not verify: trust the authority that signed it by tls_roots (the turborel command's --tls FILE), or choose a weaker tls_mode knowingly (--tls-mode), as require, which encrypts without verifying
```

A client of the default mode refuses a server that offers no TLS, saying
so.

```
turborel: SQLCODE -919 (SQLSTATE 08006): the TLS handshake failed: received corrupt message of type InvalidContentType; the server offers no TLS here: offer it by the server's SERVER.TLS, or connect over plain TCP knowingly, by tls_mode disable or prefer (the turborel command's --tls-mode)
```

The server's certificate must be one a certificate authority issued,
since the client trusts authorities. A self-signed certificate used as
its own authority is refused.

Over TLS, a password proved by SCRAM is bound to the server's
certificate, so a server in the middle cannot relay it
([Passwords](05-users.md#passwords)).

SERVER.TLS_CLIENT_CA names the PEM file of the authorities whose
certificates clients may present, each then signing in as the user its
common name names ([Certificates](05-users.md#certificates)). When it is
empty, its default, no client is asked for one.

The server reads the notBefore of the certificate a client presents as
the TLS handshake ends. A user may keep a cutoff, and a certificate of
the user issued before it is refused at sign-in with SQLSTATE 28T01,
whatever its authorities, so a leaked key is shut out without revoking
an authority ([Certificates issued before a
time](05-users.md#certificates-issued-before-a-time)). A connection
already signed in by such a certificate goes on until it is ended
([Ending a connection](#ending-a-connection)).

### Versions and key exchange

The server takes TLS 1.3 alone by default. SERVER.TLS_LEAST_VERSION 1.2
takes TLS 1.2 too, for a client that has no TLS 1.3. A client of TLS 1.2
alone is otherwise refused as its handshake fails. The client takes TLS
1.3 alone too, unless told by `--tls-least-version 1.2` or the
connection setting `tls_least_version`
([Connections](../client/04-library-connections.md)). Over TLS 1.2 a
password proved by SCRAM is bound to the server's certificate, and over
TLS 1.3 to the connection's own keys
([Passwords](05-users.md#passwords)). The links between a replica
group's members take TLS 1.3 alone, whatever the setting says
([Certificates of the members](09-replication.md#certificates-of-the-members)).

SERVER.TLS_KEY_EXCHANGE names the groups TLS 1.3 agrees its keys by, by
commas, in the order the server prefers them. These are the groups.

| Group | Keys agreed by |
|---|---|
| X25519MLKEM768 | X25519 and ML-KEM-768 together, the first by default |
| SECP256R1MLKEM768 | P-256 and ML-KEM-768 together |
| MLKEM768 | ML-KEM-768 alone |
| MLKEM1024 | ML-KEM-1024 alone |
| X25519 | X25519 alone |
| SECP256R1 | P-256 alone |
| SECP384R1 | P-384 alone |

The default is X25519MLKEM768, X25519, SECP256R1 and SECP384R1, in that
order. So a client of today agrees its keys by the hybrid, which an
eavesdropper who keeps the traffic cannot break later with a quantum
computer while either half holds, and an older client by a curve alone.
A group of ML-KEM serves TLS 1.3 alone. MLKEM1024 alone, as CNSA 2.0
asks, refuses every client that does not offer ML-KEM-1024. The client
offers the default groups unless told otherwise, by `--tls-key-exchange`
or the connection setting `tls_key_exchange`. A client offering one the
server takes, though not first, is asked once for its key of it.

```
$ turboreld --dir db --set SERVER.TLS=REQUIRED --set SERVER.TLS_KEY_EXCHANGE=MLKEM1024 \
      --set SERVER.TLS_CERTIFICATE=/etc/turborel/cert.pem --set SERVER.TLS_KEY=/etc/turborel/key.pem
$ turborel -h localhost -U ann -W --tls /etc/turborel/ca.pem --tls-key-exchange MLKEM1024
```

A client that offers no group the server takes is refused as its
handshake fails.

```
turborel: SQLCODE -919 (SQLSTATE 08006): the TLS handshake failed: received fatal alert: HandshakeFailure
```

Each setting is taken from the next connection, as the files are, and
the links between members take SERVER.TLS_KEY_EXCHANGE from the next link
made or taken. A list of no group, a group the server does not know, or a
group twice is refused, and the setting keeps its value
([Settings](04-settings.md#when-a-change-takes-effect)).

The server's certificate may be signed by RSA, ECDSA, Ed25519 or ML-DSA.
One of ML-DSA-87, issued by an authority of ML-DSA-87, as CNSA 2.0 asks,
is presented and verified as any other is, its key a PKCS #8 file.
Signatures of ML-DSA are TLS 1.3's alone, so a client of TLS 1.2 fails
its handshake with such a server whatever SERVER.TLS_LEAST_VERSION says.
A certificate of ML-DSA defines no binding by its certificate, so a
password proved by SCRAM-SHA-256-PLUS is bound by the connection's own
keys, over TLS 1.3.

### Certificates renewed

The server takes its certificate, key and client authorities again
without a restart, for the connections secured after. Those secured
already go on as they are, SCRAM's binding of each by
`tls-server-end-point` to the certificate its handshake presented. The
server takes them again at these times.

- When SERVER.TLS_CERTIFICATE, SERVER.TLS_KEY, SERVER.TLS_CLIENT_CA,
  SERVER.TLS_LEAST_VERSION or SERVER.TLS_KEY_EXCHANGE is changed, as by
  the owner's SET DATABASE, as the next connection begins TLS.
- On SIGHUP, on Unix, from the same files, for a certificate renewed in
  place ([Signals](02-turboreld.md#signals)).

Files that cannot be taken, as a key that does not fit its certificate,
leave the server with those it had. It tells the event log
`tls_reload_failed` once for each change, and `tls_reloaded` once it
takes new ones ([Diagnostics](08-diagnostics.md)). So a certificate and
its key changed by two statements, one after the other, may be refused
between them, and taken after the second. SERVER.TLS itself, and so
whether TLS is offered at all, takes effect as the server starts. The
certificate a replica presents to its group's other members is taken
again in the same ways ([Certificates of the
members](09-replication.md#certificates-of-the-members)).

INFORMATION_SCHEMA.SERVER shows what the server took of
SERVER.TLS_CLIENT_CA. CLIENT_CA_DIGEST is the SHA-256 of the file as it
was read, as `sha256sum` prints it, CLIENT_CA_AUTHORITIES the
certificates it holds and CLIENT_CA_TAKEN when it was taken. Each is
NULL while no client is asked for a certificate. `tls_reloaded` tells
the same digest as `ca_digest`, so an operator who replaced the file
compares the two with the digest of the file in place
([The server's counts](11-monitoring.md#the-servers-counts)).

## Limits on connections

| Setting | Limit |
|---|---|
| SERVER.MAX_CONNECTIONS | connections at once |
| SERVER.WORKERS | statements run at once |
| SERVER.MAX_STATEMENTS | prepared statements of a connection |
| SERVER.MAX_MESSAGE_BYTES | the longest message a client sends |
| SERVER.BATCH_BYTES | about the bytes of rows in a batch sent |
| SERVER.LOB_INLINE_BYTES | the longest large object a result sends whole, a longer one sent by its locator |
| SERVER.LOGIN_TIMEOUT_MS | the milliseconds a client has to begin TLS and authenticate, the two together, from when the connection is taken |
| SERVER.MAX_LOGINS | logins checked at once, apart from SERVER.WORKERS |
| SERVER.LOGIN_DELAY_MS | the longest a login waits after failed ones from its address, or 0 for no wait |
| SERVER.IDLE_TIMEOUT_MS | the milliseconds the server waits on a client before closing it, its transaction rolled back, or 0 for no limit |
| SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS | the milliseconds the server waits for the next request of a client whose transaction is active, before closing it, its transaction rolled back, or 0 for no limit |
| SERVER.MAX_REFUSALS | refusals of connections past SERVER.MAX_CONNECTIONS made at once |

[Appendix C](../appendix/c-settings.md) gives the default of each.
SERVER.WORKERS is eight for each processor the server may run on, at
most 1,024. The processors are counted again as any setting changes,
and on SIGHUP, so its default follows a quota or affinity changed while
the server runs. A value set stands over it.

Each connection's statements run on one thread of the server's, the
connection's own while its requests keep coming, so what a statement
allocates is freed on the thread that took it. That thread reads the
client's next request itself while it comes within a second, so a client
that thinks between its requests is answered with no move between
threads. A connection idle for ten seconds gives its thread back and
takes another at its next request. SERVER.WORKERS still bounds how many statements run at once, and an idle
connection's thread runs none. Nor does a commit waiting for the log's sync, or a statement waiting for a
lock, which gives its worker up meanwhile. So more connections than SERVER.WORKERS can commit together in one
sync, and a transaction others wait for always gets a worker to end.

A connection past SERVER.MAX_CONNECTIONS is refused, and told why once
its TLS, if any, is begun.

```
turborel: SQLCODE -919 (SQLSTATE 08004): the server has as many connections as it takes
```

A connection past what the process's limit of open files leaves room
for is refused so too, whatever SERVER.MAX_CONNECTIONS allows
([Open files](03-databases.md#open-files)).

```
turborel: SQLCODE -919 (SQLSTATE 08004): the server has as many connections as its process's limit of open files leaves room for
```

A login whose connection the budget of its database cannot hold, once
the copies of pages and the buffer pool gave way, is refused so too,
after its user is authenticated
([Connections and memory](04-settings.md#connections-and-memory)).

```
turborel: SQLCODE -919 (SQLSTATE 08004): the server has as many connections as its memory holds; connection needs 524288 bytes, but 100401152 of the memory budget's 100663296 are reserved
```

A login past its user's CONNECTION LIMIT is refused so too, once the
client has proved who it is, and the connection closed ([Limits of a
user](05-users.md#limits-of-a-user)).

```
turborel: SQLCODE -919 (SQLSTATE 08004): [EXTENSION] RULES.md D1486: the user BOB holds as many connections as its CONNECTION LIMIT, 2, allows
```

At most SERVER.MAX_REFUSALS such refusals are made at once. A
connection past them too is closed at once and told nothing, so clients
that flood the server hold no more of it than that. Either way the event
log tells it, as `connections_refused`, at most once a minute
([Diagnostics](08-diagnostics.md)).

A connection, served or refused, gives back its place as the server
closes it, before its client can see it closed. So a client that ends
its connection with the server at its limit may connect again at once.
Over TLS the place is given back before the server's closing message
(close_notify) is sent. A client that does not take that message keeps
its socket open, outside the limit, for SERVER.IDLE_TIMEOUT_MS at most,
or until the server hurries to stop if that is 0.

Once it has shut down its side, the server reads what the client still
sends, until the client closes, 64 KiB are read or a second passes, and
only then closes the socket. A socket closed with bytes unread resets
the connection, and on Windows the client would lose the reply it had
not read yet, a refusal among them ([The end of a
connection](../client/05-protocol.md#the-end-of-a-connection)). A client
that sends past that or keeps its socket open longer is closed anyway,
and holds no place meanwhile.

## What a connection holds

A connection holds little memory of the server's, and none grows with
what its client sends or fails to read.

| What | Bytes |
|---|---|
| what the client has sent and the server has not taken | 8 KiB. A longer request grows it by at most 64 KiB at a time as its bytes arrive, to SERVER.MAX_MESSAGE_BYTES, and it shrinks back once the request is taken |
| replies not yet sent | about SERVER.BATCH_BYTES of rows, with the replies of the requests it answered before them while they wait for one write |
| over TLS | the session's records besides, at most 64 KiB to send and one record, 16 KiB, read |

A client that sends requests faster than it reads their replies is read
no further once its replies cannot be sent. The server waits on it,
within SERVER.IDLE_TIMEOUT_MS, and reads its next request only once those
replies are taken. A client that stops reading rows, or sends
nothing, is closed once SERVER.IDLE_TIMEOUT_MS runs out, its
transaction rolled back.

## Pipelined requests

A client may send its requests without waiting for each reply. The
server runs them one at a time, in order, and sends the replies of
those that came together in one write, up to SERVER.BATCH_BYTES at a
time, so a client that pipelines a hundred small statements reads their
replies in a few writes, not a hundred. A reply is held only while the
next request has come whole, so a request sent alone is answered at
once.

A client that closes its side of the connection after its requests,
without Terminate, still hears every reply to them. The connection is
then closed, its transaction rolled back, as a connection lost. Over TLS,
a client ends its stream with TLS's closing message, close_notify. One
whose socket closes without it is a connection lost too, never taken to
have ended cleanly. The server never renegotiates TLS, and a TLS 1.3
client may update its keys at any time.

## Logins

A client signing in holds little of the server. Until it is
authenticated, it may send no message longer than 16 KiB, or
SERVER.MAX_MESSAGE_BYTES if that is less, and a message's memory is
taken as its bytes arrive, not as its length says. Its password is
checked, a slow hash on purpose, on threads of the server's apart from
those statements run on, at most SERVER.MAX_LOGINS at once. So clients
that sign in, or try to, never keep the statements of those signed in
waiting.

After a login fails, the next from the same address waits before it is
checked. The wait is 100 ms, doubled with each failure after, up to
SERVER.LOGIN_DELAY_MS. Logins of one address waiting take turns, one a
delay, so connections in parallel guess no faster. A login accepted
forgets the address's failures, and so do ten minutes without one. An
IPv6 address counts by its /64, and the clients of a Unix socket or named
pipe count as one address. A user is never locked out, since that would
let anyone lock out anyone.

## Clients gone

A client whose machine or network fails never closes its connection,
and its session would hold its transaction's locks while the server
waited. The server turns TCP keepalive on for each connection it takes,
so the system finds such a client out, and the server rolls its
session back. The system's own times apply, on Linux two hours idle and
then nine probes 75 seconds apart, unless the server's settings say
otherwise. Each is read as a connection is taken, and 0 means the
system's own.

| Setting | What |
|---|---|
| SERVER.KEEPALIVE_IDLE_MS | how long a connection is idle before the first probe |
| SERVER.KEEPALIVE_INTERVAL_MS | how long between probes unanswered |
| SERVER.KEEPALIVE_PROBES | the probes unanswered after which the connection is closed |

A client gone is found out after about the idle time, then the interval
times the probes. The systems count these times in whole seconds, so a
time is rounded up to one. A time is at most 32767 seconds and the probes
at most 127, Linux's limits. Linux, macOS and Windows set all three, as
do the BSDs and illumos.

Windows sets the idle time and the interval together. Given one, the
other is Windows' own default, two hours idle and a second between
probes, whatever its registry says. Its probes are set from Windows 10
version 1703 only, and before that it always sends ten. On a system that
cannot set a time given, every TCP connection fails as it is taken, and
the failure is told as the event `accept_failed`
([Diagnostics](08-diagnostics.md)).

SERVER.IDLE_TIMEOUT_MS closes any client that keeps the server waiting
longer. SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS closes, sooner, one that
sends nothing while its transaction is active and its locks held.

```
turborel: SQLCODE -919 (SQLSTATE 08006): the connection went past SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS, 60000 ms, with its transaction active and nothing from the client: closed
```

## Ending a connection

The database's owner ends a connection by its ID in
INFORMATION_SCHEMA.CONNECTIONS, with
[END CONNECTION](../sql/statements/end-connection.md), or cancels the
statement it runs, with
[CANCEL CONNECTION](../sql/statements/cancel-connection.md). A program
that serves a database does so through `Server::operator`, taken before
it serves, with `Operator::end(ID)` and `Operator::cancel(ID)`. Ending a
connection cancels the statement it runs, as a client's cancel does, then
closes it, its transaction rolled back. The client is told so. A holder
of USER_ADMIN ends and cancels the connections of the users it manages,
and is refused those of the owner, of the holders and of the users
beyond its reach, SQLSTATE 42T01
([Managing users without the
owner](05-users.md#managing-users-without-the-owner)).

```
turborel: SQLCODE -919 (SQLSTATE 08006): the server's operator ended the connection
```

A connection whose user is dropped ends at its next request
([Users and Authentication](05-users.md#a-users-sessions)).

A client that closes its connection, or whose connection fails, while
its statement runs does not leave the statement running. The server
looks at the socket of a connection whose request is still running,
finds the client gone, and cancels the statement as ending the
connection does. Its transaction is rolled back and its locks let go. A
client that sent its next request ahead, or closed a TLS connection
with its closing alert, is found as the statement ends instead.

The database's owner sees the connections served, a holder of
USER_ADMIN those of the users it manages beside its own, and the owner
and a holder of MONITOR the server's counts, in
INFORMATION_SCHEMA.CONNECTIONS and INFORMATION_SCHEMA.SERVER
([The Information Schema](../sql/07-information-schema.md)), and
[Monitoring](11-monitoring.md) shows what each session does. Here the
server's one connection is the owner's own, over TCP without TLS, and
its statement is the one running.

```sql
SELECT ID, USER_NAME, SECURE, STATE FROM INFORMATION_SCHEMA.CONNECTIONS ORDER BY ID;
SELECT WORKERS_BUSY, STATEMENTS_WAITING, CONNECTIONS, REFUSED, CLOSED_UNTOLD FROM INFORMATION_SCHEMA.SERVER;
```

```
                   ID | USER_NAME                                                    | SECURE | STATE
----------------------+--------------------------------------------------------------+--------+---------
                    1 | ANN                                                          | NO     | RUNNING
(1 row)
         WORKERS_BUSY |   STATEMENTS_WAITING |          CONNECTIONS |              REFUSED |        CLOSED_UNTOLD
----------------------+----------------------+----------------------+----------------------+----------------------
                    1 |                    0 |                    1 |                    0 |                    0
(1 row)
```

SERVER counts the database's transactions too, committed and rolled
back, since it was opened, of every session, served or embedded. Each is
counted as GET DIAGNOSTICS counts its session's. Of the server above, the
owner's five earlier statements committed, after a rollback.

```sql
ROLLBACK;
SELECT COMMITTED, ROLLED_BACK FROM INFORMATION_SCHEMA.SERVER;
```

```
OK
            COMMITTED |          ROLLED_BACK
----------------------+----------------------
                    5 |                    1
(1 row)
```

CONNECTIONS shows how many bytes each connection received and sent, as
BYTES_RECEIVED and BYTES_SENT, and SERVER their sums over the
connections served and those closed since the server started. They are
the bytes of the protocol's messages, a compressed message counted as it
crossed compressed, and TLS's own records are left out. A connection
refused is not counted ([Monitoring](11-monitoring.md#the-servers-counts)).

## See also

- [END CONNECTION](../sql/statements/end-connection.md)
- [CANCEL CONNECTION](../sql/statements/cancel-connection.md)
- [Users and Authentication](05-users.md)
- [Monitoring](11-monitoring.md)
- [The Native Protocol](../client/05-protocol.md)
