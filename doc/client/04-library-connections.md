# Connection Settings, Pipelines and Pools

[Contents](README.md)

The client library connects a program as [The Client
Library](03-library.md) describes, one server and one request at a time.
This chapter describes what it adds for programs that run in more than
one place or under load.

- Connection settings read from outside the program.
- Several servers to choose among.
- TLS by mode.
- A certificate held in memory.
- Pipelines of requests.
- Pools of connections.
- The SCRAM key cache.

Each is in the crate `turborel-client`, on the standard library alone.
TLS needs its feature `tls`, and SCRAM its feature `scram`.

## Connecting by settings

`settings::Settings` says where the servers are, as whom to connect and
how. `Settings::connect` connects as it says, and gives a connection
like `target::connect_to`'s.

```rust
use turborel_client::settings::Settings;

let settings = Settings::from_uri("turborel://ann@db1.example:7422,db2.example/?tls_mode=verify-full&tls_roots=/etc/turborel/ca.pem")?;
let mut conn = settings.connect()?;
println!("{}, as {}", conn.server(), conn.authorization());
// turborel 0.1.0, as ANN
```

A password the settings give is proved by SCRAM-SHA-256 with the feature
`scram`, or else sent whole by the mechanism `password`. With no
password, the user is proved by the client's certificate if one is
named or held in memory, or else trusted as a local client. A secret mechanism is refused
over plain TCP before anything is sent, as by `connect` (SQLSTATE
28000).

### Where settings come from

Each connection setting has a name, the same everywhere it is written.
These are not the database's settings ([Settings](../operator/04-settings.md)).

| Setting | What it says | Default |
|---|---|---|
| `host` | The servers, by name or address, comma-separated. Each may carry its port as `name:port`, an IPv6 address as `[address]:port`, and a path names a Unix socket (on Windows, a named pipe) | `localhost` |
| `port` | The port of each host that carries none, one for all or one each, comma-separated | 7422 |
| `user` | The user to connect as | none, so it must be given |
| `password` | The user's password | the password file's |
| `tls_mode` | `disable`, `prefer`, `require`, `verify-ca` or `verify-full` | `verify-full` |
| `channel_binding` | `disable`, `prefer` or `require` | `require` over TLS `verify-ca` or `verify-full` with SCRAM, else `prefer` |
| `application_name` | The program's name | none |
| `connect_timeout` | Whole seconds each step of connecting waits, or 0 for no limit | 30 |
| `service` | The section of the service file to read | none |
| `service_file` | The service file | `~/.turborel_service.conf` |
| `passfile` | The password file | `~/.turborel_pass` |
| `target` | `any`, `read-write` or `read-only` | `any` |
| `load_balance` | `disable`, the hosts tried in order, or `random` | `disable` |
| `tls_roots` | A PEM file of the certificate authorities trusted | none |
| `tls_system_roots` | `true` to trust the platform's authorities too | `false` |
| `tls_certificate`, `tls_key` | PEM files of the client's certificate chain and key, to present, unless one is held in memory ([A certificate held in memory](#a-certificate-held-in-memory)) | none |
| `server_name` | The name the server's certificate is checked against | the host's |
| `tls_least_version` | `1.2` or `1.3`, the least version of TLS taken ([Versions and key exchange](#versions-and-key-exchange)) | `1.3` |
| `tls_key_exchange` | The key exchange groups offered, by commas, in order | `X25519MLKEM768,X25519,SECP256R1,SECP384R1` |
| `database` | The database, of those the server serves, an `<identifier>` as SQL writes one *(extension)* | none, the server's default |
| `role` | The role the session sets as it signs in, as SET ROLE of it would, over the user's default role *(extension)* | none, the user's default role |
| `range` | The range of a cluster the connection is for, a number from 1; a node that does not write it sends the connection on to the node that does ([The Cluster](../operator/14-cluster.md#sending-clients-to-their-range)) *(extension)* | none |

Settings come in layers, and each setting is taken from the first layer
that has it.

1. the program's own, an `Options` it fills or a connection URI,
2. the section of the service file the program or the environment names,
3. the environment's variables,
4. the defaults.

```rust
use turborel_client::settings::{Options, Settings, TLS_MODE};

let mut options = Options::new();
options.set(TLS_MODE, "verify-full")?;
let settings = Settings::resolve(&options)?;
```

The environment's variables are TURBOREL_HOST, TURBOREL_PORT,
TURBOREL_USER, TURBOREL_PASSWORD, TURBOREL_TLS_MODE, TURBOREL_TLS_ROOTS,
TURBOREL_APPLICATION_NAME, TURBOREL_CONNECT_TIMEOUT, TURBOREL_SERVICE,
TURBOREL_SERVICE_FILE, TURBOREL_PASSFILE, TURBOREL_DATABASE,
TURBOREL_ROLE and TURBOREL_RANGE, each
the setting of its name. A variable set but empty gives nothing. `Settings::resolve_in`
reads the environment through a function the program gives, as a test
does to give one of its own.

A setting that cannot be read, a service file that cannot be read or
has no section of the name, and settings that name no user are refused
with SQLSTATE 08001. `application_name` is sent as the connection
attribute `application`, which the database's owner sees in
INFORMATION_SCHEMA.CONNECTIONS and CONNECTION_ATTRIBUTES. One longer
than an attribute's value may be, 1024 bytes, is refused with SQLSTATE
08001 before any connection is made.

### The connection URI

```text
turborel://[<user>[:<password>]@][<host>[:<port>][,<host>[:<port>]]...][/[<database>]][?<setting>=<value>[&<setting>=<value>]...]
```

Its parts are percent-encoded, so `p%40ss` is the password `p@ss` and
`%2Frun%2Fturborel.sock` a Unix socket. An IPv6 address is written in
brackets. The path names the database, of those the server serves, as
the setting `database` does, so `/sales` is SALES and `/%22Hr%22` is
Hr. A path empty, or `/` alone, names none, and the connection is of
the server's default. A URI of another scheme, of a path of two
segments, of a setting not in the table above or of a pair without `=`
is refused (SQLSTATE 08001).

```text
turborel://ann@db1.example,db2.example:7500/?target=read-write&connect_timeout=5
turborel://ann@%2Frun%2Fturborel.sock
turborel://ann@[::1]:7422/?tls_mode=disable
turborel://ann@db1.example/sales?tls_mode=verify-full
turborel://bob@db1.example/?role=clerk
```

A database the server does not serve now is refused as the connection
opens, with SQLSTATE 08004, before the user is proved
([Several databases in one server](../operator/03-databases.md#several-databases-in-one-server)).
A program that opens its own connection names the database by
`Offer::database`. A server of a release that serves one database only
fails the connection that names one.

The setting `role` names a role the session sets as it signs in, read
as an identifier, so `clerk` is CLERK. The server sets it before the
session's first statement, by the rules of [SET
ROLE](../sql/statements/set-role.md), over the user's default role
([Default role](../operator/05-users.md#default-role)). A role that is
none, or is granted neither to the user nor to PUBLIC, refuses the
connection with SQLSTATE 0P000, and no connection is made. The role is
set again by `reset`. `change_user` begins with the new user's default
role, and `change_user_as` names a role for the new user. A program
that opens its own connection names the role by `Offer::role`.

### The service file

A service file names sets of settings, so a program names a service
rather than repeating them. The `turborel` command reads no service file. It holds
sections, each `[name]` on a line of its own, then lines
`setting = value`. A line beginning with `#` is a comment, and blank
lines are skipped. A section cannot set `service` or `service_file`. A
malformed line is refused, its file and line named.

```text
# ~/.turborel_service.conf
[production]
host = db1.example,db2.example
user = ann
tls_mode = verify-full
tls_roots = /etc/turborel/ca.pem
target = read-write

[reports]
host = replica.example
user = reporter
target = read-only
```

```rust
use turborel_client::settings::{Options, SERVICE, Settings};

let mut options = Options::new();
options.set(SERVICE, "production")?;
let conn = Settings::resolve(&options)?.connect()?;
```

### The password file

A password the settings do not give is looked up in the password file,
by the server and the user each connection is made to. Its lines follow
these rules.

- Each line is `host:port:user:password`, and a field `*` matches
  anything.
- `\` takes the character after it as it is, so `\:` is a colon in a
  field and `\*` a star.
- A line beginning with `#` is a comment.

The first line that matches is taken. A host that is a Unix socket is
matched by its path, and the default port.

```text
# ~/.turborel_pass
db1.example:7422:ann:first-password
*:*:reporter:report\:ing
```

A password file should be readable by its owner alone. The client
cannot check that, as the standard library has no portable way to read
a file's owner or permissions, and the client has no code of one
platform. It reads the file only if it is a regular file (or a link to
one), and its owner answers for keeping it private.

## Several servers

`host` may name several servers. They are tried in the order given, or,
with `load_balance=random`, in an order drawn at random for each
connection, so a program's connections spread over them. A name is tried
at each address it resolves to, each step within the connect timeout. A
server that cannot be reached, refuses the user, or is not of the role
asked is passed for the next. With none kept, the failure names each
address and why. Its SQLSTATE is 08001, or 28000 if the last server
refused the user.

A server whose database is being opened again in place, as a replica's
node starts, is deposed or takes over, as its group's members are
changed, grown or shrunk, or as a database served alone is made a group,
refuses a login with SQLSTATE 08T02 until it is open. A replica's server
whose database was made anew, or whose log was lost, refuses one so
until its group's state is installed. A round of the
hosts that kept none, one of them
refusing so, is made again after a wait, while the wait ends within the
connect timeout from the first round. Each wait is twice the one before,
and at least as long as the round took, so a single host is reached once
its database is open. With `connect_timeout=0`, no limit, no round is
made again.

Settings that name a `range` send it as the connection opens. A node of
a cluster that does not write the range refuses with SQLSTATE 08T03 and
the address of the node that does, and that node is tried at once, as
far as three times in a row, before the next host.

A refusal of SQLSTATE 08T01 is not to be retried, as when the node's
operator holds the database REFUSED
([A hold on a database](../operator/03-databases.md#a-hold-on-a-database)).
It ends the connecting at once, with no next server tried, and is given
as the server told it, its message whole. A pool makes one connection
for each request, so it gives it once too, and the program tries again
only when its operator says. A server may write its refusal before it
reads the client's Hello, and the client reads it even when the Hello
could not be sent ([The Protocol](05-protocol.md#a-refusal-before-hello)).

Connecting again never replays a statement. A commit that failed with
SQLSTATE 08007 is in doubt and may have committed, so neither the
connect nor a pool runs it again on the next host or the same one. The
program decides, once it has looked whether the transaction's changes
stand ([The Client Library](03-library.md#running-statements)).

`target` asks for a role ([Replication](../operator/09-replication.md)).
`read-write` keeps a server that takes changes, which is a server alone,
or its replicated group's primary. `read-only` keeps a backup replica,
which follows its group's primary and refuses every change. The server tells each session whether it takes changes, as its
session status SERVER_READ_ONLY, so any user's connection finds its role
with no query. When the primary changes, after a failure or as ALTER
DATABASE REPLICATION PRIMARY TO moves it, the old primary's sessions fail
with SQLSTATE 08006, and a connection made again with `read-write` passes
the old primary for the new. A database whose DATABASE.READ_ONLY is ON
takes no change either, so it is kept for `read-only` and passed for
`read-write` until it is turned off
([A read-only database](../operator/03-databases.md#a-read-only-database)),
and so does one its node's DATABASE.HOLD holds.

For a server that does not tell it, the role is read from
INFORMATION_SCHEMA.REPLICAS. That view shows it to the database's owner
and a holder of MONITOR alone, so another user's session cannot see a replica's role, and a
connection of that user asking for either role is passed. `role::role`
gives the role a connection's session sees.

```rust
use turborel_client::settings::Settings;

let primary = Settings::from_uri("turborel://ann@db1.example,db2.example,db3.example/?target=read-write")?.connect()?;
```

## TLS by mode

`tls_mode` says how a connection over TCP uses TLS, `verify-full` unless
the settings name another. A Unix socket or a named pipe, which only its
machine reaches, uses none whatever the mode, and settings of such
alone trust no authority.

| Mode | TLS | The server's certificate |
|---|---|---|
| `disable` | Never | |
| `prefer` | If the server takes it, else plain TCP | Not checked |
| `require` | Always | Not checked |
| `verify-ca` | Always | Signed by an authority trusted |
| `verify-full` | Always | Signed by an authority trusted, and of the server's name |

`prefer` and `require` keep a connection from being overheard, but not
from a server in the middle, and `verify-full` keeps both. `verify-ca`
and `verify-full` need the authorities trusted, by `tls_roots`, or by
`tls_system_roots` with the feature `system-roots`. The name checked is
`server_name`, or else the host's. Under `prefer`, a server reached
whose TLS handshake fails is connected to again over plain TCP, and one
that cannot be reached is not tried twice. Without the feature `tls`,
only `disable` and `prefer` connect, and `prefer` always over plain TCP,
so such a client names one of them.

So by default a client refuses a server whose certificate does not
verify for its name, and one that offers no TLS. Each refusal says why
and what to do, trust the server's authority by `tls_roots`, or name a
weaker mode knowingly. A test, or a server on a network the operator
trusts, names `disable`, `prefer` or `require`. `turboreld --dir DB tls
init` gives a server a certificate a client verifies by the default
([TLS](../operator/06-network.md#tls)).

```text
[DESIGN] no certificate authority is trusted, and tls_mode verify-full verifies the server's certificate: name the PEM file of the authority that signed it by tls_roots (the turborel command's --tls FILE), or trust the platform's by tls_system_roots (--tls-system-roots), or choose a weaker tls_mode knowingly (--tls-mode), as require, which encrypts without verifying, or disable, which is plain TCP
```

`channel_binding` says whether SCRAM binds its exchange to the TLS
connection carrying it, so a server in the middle cannot relay it
([Passwords](../operator/05-users.md#passwords)). `prefer` binds where the connection has
a binding, and `disable` binds nothing. `require` refuses, before any
connection, settings whose mechanism binds nothing, a connection not
over TLS, or a password not proved by SCRAM (SQLSTATE 28000). Named by
none, it is `require` for SCRAM over TLS that `verify-ca` or
`verify-full` verifies, so a server in the middle that offers SCRAM
unbound is refused, and `prefer` elsewhere. `Settings::binding_for`
gives the mode a connection takes.
`Scram::channel_binding` sets the same of a mechanism the program makes.

## Versions and key exchange

Whatever its mode, a connection over TLS takes TLS 1.3 alone, unless
`tls_least_version` is `1.2`, for a server that has no TLS 1.3. It
offers the key exchange groups of `tls_key_exchange`, in its order, the
hybrid X25519MLKEM768 first by default and the curves alone after it.
The names are those of SERVER.TLS_KEY_EXCHANGE, written in any case
([Versions and key exchange](../operator/06-network.md#versions-and-key-exchange)).
A client told `MLKEM1024` alone agrees its keys by ML-KEM-1024, as CNSA
2.0 asks, and fails its handshake with a server that does not take it.
A version not `1.2` or `1.3`, or a list of no group, of a name no group
has, or of a group twice, is refused before any connection (SQLSTATE
08001). `tls::offering` makes a rustls configuration of a `TlsOffer`,
and `tls::presenting_offering` one that presents a certificate too.
Over TLS 1.2 SCRAM binds by the server's certificate, and over TLS 1.3
by the connection's own keys. The client verifies a server's certificate
of ML-DSA, which TLS 1.3 alone carries, as any other.

## A certificate held in memory

A program that holds its certificate and key in memory, as one read from
the platform's keychain or given by a credential helper for a short
time, presents them without writing the key to a file. This is an
*(extension)*, with the feature `tls`. `tls::identity::Identity::from_pem`
takes the certificate chain and the key as PEM, and `Identity::from_der`
takes each certificate and the key as DER. The chain begins with the
client's own certificate, and the key is PKCS #8, PKCS #1 or SEC1. The
settings present an identity through `Credentials`, in place of
`tls_certificate` and `tls_key`, and it proves the user by `certificate`
as a file's does.

```rust
use turborel_client::settings::Settings;
use turborel_client::tls::identity::{Credentials, Identity};

let identity = Identity::from_der(&[chain.as_slice()], &key)?;
key.fill(0);
let mut settings = Settings::from_uri("turborel://ann@db.example/?tls_mode=verify-full&tls_roots=/etc/turborel/ca.pem")?;
settings.tls.credentials = Some(Credentials::new(identity));
let mut conn = settings.connect()?;
println!("{}", conn.authorization());
// ANN
```

An identity is loaded as it is made. Its key becomes a signing key,
checked to be the key of the chain's first certificate, and the bytes it
was loaded from are wiped. Nothing keeps the chain or the key the
program gave, so the program may wipe its own copy at once, as above.
The signing key is wiped as the last identity holding it is dropped. The
PEM reader keeps a working copy of a PEM key's base64 that it does not
wipe, so a program that wants no copy of its key left behind gives DER.
No `Debug` of an identity, of credentials or of settings shows the key,
and no failure quotes it.

No connection setting, URI, service file or environment variable names a
certificate held in memory, as each is text a program may show or log.
Credentials come before the files where both are given. A chain of no
certificate, a key that cannot be read, a certificate not of X.509, or a
key that is not the certificate's is refused as the identity is made,
with SQLSTATE 08001, before any connection.

```
the private key held in memory is not the key of the certificate of CN=ANN
```

### What the certificate says

`Identity::certificate` gives what an identity's certificate says of
whom it names and when it holds, and `TlsFiles::presented` the same of
the certificate the settings present, held in memory or the first of
`tls_certificate`'s file. Each is a `tls::Described`.

| Field | What it is |
|---|---|
| `subject` | The subject, as RFC 4514 writes a name, its last part first, as `CN=ann,O=Example` |
| `common_name` | The subject's one common name, the user the server's mechanism `certificate` signs in, if it has exactly one |
| `not_before` | The first second it is valid, a `tls::Time` |
| `not_after` | The last second it is valid, a `tls::Time` |

```rust
let described = settings.tls.presented()?.unwrap();
println!("{} until {}", described.subject, described.not_after);
// CN=ANN until 4096-01-01 00:00:00 UTC
```

A `Time` shows in Greenwich Mean Time, and gives `system_time` and
`unix_seconds` for comparing. Times are read as RFC 5280 writes them in a
certificate. A UTCTime's two digits of year are 19YY from 50 and 20YY
below, and a GeneralizedTime's four are read in any year.

A certificate held in memory that has expired is refused before any
connection is made, with SQLSTATE 08001, so the program learns why
rather than from the server's handshake. It is valid through the second
of `not_after`. A certificate file is left to the server's handshake, as
before.

```
the client certificate of CN=ANN expired at 2001-01-01 00:00:00 UTC
```

### Replacing credentials

`Credentials` are shared by their clones, so settings, their clones and
a pool made of them hold the same. `Credentials::replace` puts another
identity in place, as when a short-lived certificate is renewed, and the
other settings are not made again. Each connection made after it
presents the new identity. Those made go on with the one they
presented, and a pool's idle ones until `max_lifetime` ends them.

```rust
use turborel_client::pool::{Pool, PoolConfig};

let credentials = settings.tls.credentials.clone().unwrap();
let pool = Pool::new(settings, PoolConfig::default());
// Later, as the credential helper renews them.
credentials.replace(Identity::from_der(&[renewed.as_slice()], &renewed_key)?)?;
let conn = pool.get()?; // made now, presenting the renewed certificate
```

## Pipelines

A pipeline sends a connection's requests without waiting for each reply,
so a batch costs one round trip, not one a request. `pipeline` borrows a
connection, `query` and `execute` queue requests, and `run` writes them
and gives one outcome each, in order. The server answers each request
alone and in turn, so a failure is its request's own, and the requests
after it run. The server's side of pipelining is in [Pipelined
requests](../operator/06-network.md#pipelined-requests), and the
protocol's in [Requests](05-protocol.md#requests).

```rust
use turborel_client::pipeline::Piped;

let insert = conn.prepare("INSERT INTO STAFF (ID, NAME) VALUES (?, ?)")?;
let mut pipeline = conn.pipeline();
pipeline.query("INSERT INTO STAFF (ID, NAME) VALUES (1, 'ANN')");
pipeline.execute(&insert, &[Value::Exact(Decimal::new(2, 0)), Value::Char("BOB".into())]);
pipeline.query("SELECT ID, NAME FROM STAFF ORDER BY ID");
for outcome in pipeline.run()? {
    match outcome {
        Piped::Done(done) => println!("{done:?}"),
        Piped::Failed(failure) => println!("{}", failure.message),
        Piped::Skipped => println!("skipped"),
    }
}
```

Requests are written a window of 64 KiB at a time
(`pipeline::PIPELINE_WINDOW`), its replies read before the next window
is written, so a long batch never leaves client and server each waiting
for the other to read. Under `set_autocommit` each request is its own
transaction, as `query` makes it.

`on_error(OnError::Skip)` makes a batch stop at its first failure, the
requests before it kept. The client sets a savepoint before each request
but the first. The requests after a failure are rolled back to the
savepoint set after it, and those of a window not yet written are never
sent. Each is `Piped::Skipped`.

Such a batch is one transaction. Under autocommit, if the batch began
none, it is committed as the batch ends. Otherwise it stays as a
statement would leave it. What a rollback undoes is undone, but a
session's settings, which no rollback undoes, are not.

`run` fails, giving no outcome, if the connection is lost (SQLSTATE
08006), or if a skipping batch cannot be undone.

## Pools

`pool::Pool` keeps a bounded set of connections that a program's threads
share. Its clones are the same pool. `get` hands out an idle connection
that answers, or makes one while fewer than `max` are made, or waits for
one to come back. The connection it gives, a `Pooled`, is used as a
connection and goes back to the pool as it is dropped.

```rust
use turborel_client::pool::{Pool, PoolConfig};
use turborel_client::settings::Settings;

let pool = Pool::new(Settings::from_uri("turborel://ann@db.example")?, PoolConfig { max: 20, ..PoolConfig::default() });
let worker = pool.clone();
std::thread::spawn(move || {
    let mut conn = worker.get()?;
    conn.query("UPDATE STAFF SET SALARY = SALARY * 1.1 WHERE ID = 1")?;
    conn.query("COMMIT")
});
```

| `PoolConfig` | What it says | Default |
|---|---|---|
| `max` | The most connections made at once | 10 |
| `max_idle` | The most kept idle | 10 |
| `idle_timeout` | How long one may stay idle | 10 minutes |
| `max_lifetime` | How long one lives from when it was made | 1 hour |
| `wait` | How long `get` waits for one to come back | 30 seconds |
| `check` | Whether an idle connection is checked to answer before it is handed out | yes |
| `reset` | Statements run as each comes back, after the pool's own | none |

A connection comes back reset to the session it logged in with, by the
protocol's Reset. That is one request that ends its transaction,
prepared statements, cursors, temporary tables and settings and keeps
its user. Autocommit is then off, and `reset`'s statements run. Its
check is a Ping, which the server answers without a worker.

For a server that takes neither, the check is ROLLBACK and the reset is
one pipeline. Its transaction is rolled back, and the statements it
prepared are closed and destroyed. Its user, role and schema are those
of its login and its time zone is local. A setting a borrower changed by
SET stays as it set it, unless `reset` sets it back.

A connection lost, whose reset fails, that has lived its time, or that
is beyond `max_idle` is closed, and never handed out again. One idle
past `idle_timeout`, or that does not answer its check, is closed as
`get` meets it, and another is taken or made.

`get` fails with SQLSTATE 08001 if no connection comes back within
`wait`, or with the failure of making one. A pool is made of `Settings`
or of any closure that makes a connection, through the trait
`pool::Source`. It starts no thread, and each wait is the waiting
thread's.

## The SCRAM key cache

A SCRAM login derives its keys from the password by PBKDF2, the slow
step, made slow so a stolen exchange is slow to guess from. A server
sends a user the same salt and iterations at each login, so
`scram::KeyCache` keeps the keys a password derived after a login the
server proved, and a later login that meets the same salt and iterations
skips the derivation. `Settings` keeps one for every connection it
makes, so a pool's connections and a program's reconnections share it.
A mechanism the program makes takes one by `Scram::with_cache`.

```rust
use turborel_client::scram::{KeyCache, Scram};

let cache = KeyCache::new();
let mut scram = Scram::new("ann's").with_cache(&cache);
let conn = tls::connect("db.example:7422", ("db.example", &config), "ANN", &mut scram)?;
let (hits, misses) = cache.lookups();
// hits: 0, misses: 1; a second connection by `scram`: hits 1
```

An entry is found by the salt, the iterations and a tag of the password
made under a random secret of the cache's own. So a wrong password
finds nothing, and the cache holds neither the password nor anything it
could be guessed from offline. It holds 64 entries at most
(`KEY_CACHE_ENTRIES`), the oldest dropped first, and drops an entry when
a login that used it fails. It lives in the process's memory alone.

## Transactions over ranges

`ranges::Ranges` runs transactions over the ranges of a cluster
([The Cluster](../operator/14-cluster.md)), each range written by its own
compute node. It is given a `Connect`, which connects to a range's
writer given its number, a `Route`, which says which range holds a key,
the schema its tables are kept in, and its own number with how long a
transaction it leaves PENDING may block others. `prepare_ranges` makes
each range's tables if they are not there.

```rust
use std::sync::Arc;
use std::time::Duration;
use turborel_client::connection::Trust;
use turborel_client::ranges::{Connect, Ranges, Route, SCHEMA_DEFAULT, in_the_clear};
use turborel_client::target::connect_to;

let reach = in_the_clear();
let connect: Connect = Arc::new(move |range| {
    let (targets, _) = reach(&format!("compute{range}:7422"))?;
    connect_to(&targets[0], "ann", &mut Trust)
});
let route: Route = Arc::new(|key: &str| if key < "m" { 1 } else { 2 });
let ranges = Arc::new(Ranges::new(connect, route, SCHEMA_DEFAULT, (7, Duration::from_secs(5))));
ranges.prepare_ranges(&[1, 2])?;
let mut txn = ranges.begin();
let alice: i64 = txn.get("alice")?.map_or(0, |v| v.parse().unwrap_or(0));
let zoe: i64 = txn.get("zoe")?.map_or(0, |v| v.parse().unwrap_or(0));
txn.put("alice", &(alice - 10).to_string());
txn.put("zoe", &(zoe + 10).to_string());
txn.commit()?;
```

`get` reads a key as of the transaction's timestamp, and `put` holds a
write until `commit`. `commit` prepares every range written, records the
transaction COMMITTED at the first range written, its anchor, and then
applies the writes. The transactions so run are serializable. A commit
fails with `RangeError::Conflict` if another transaction got in its way,
rolled back, to be run again, and with `RangeError::Unknown` if the
anchor's answer was lost, when it may have committed. `prepare` runs the
commit's first phase alone. A transaction prepared and then dropped
blocks the keys it wrote until a reader meets one past its deadline and
aborts it. Each client is given its own number, so no two take the same
timestamp.

A step that meets another's work, an intent still pending, a range
whose keys move, a transaction to push again, or an anchor's answer
lost, tries again after waits that double from a millisecond, until the
client's wait limit has passed. The limit is the deadline given to
`Ranges::new` unless `waiting` sets another. An intent is resolved
within its transaction's deadline at most, as the first reader past it
aborts the transaction, so with every client of the ranges given one
deadline the default ends every wait that can end. Past the limit a step
fails with `RangeError::Conflict`, to be run again, or the commit with
`RangeError::Unknown`. A limit of zero tries each once.

`ranges::through` makes a `Connect` that reaches each range's writer
through any of the compute nodes it is told, each node reached as a
`Reach` says and the user proved by a mechanism a `Proof` makes.
`ranges::secured` reaches every node over TLS of a configuration, each
verified for the host its address names, and `ranges::in_the_clear`
over plain TCP, where no password is proved. It names the range as it
connects, and a node that does not write the range refuses with SQLSTATE
08T03 and the writer's address, which is connected to next, as far as
three times in a row, as a connection of settings is. The writer
found for each range is asked first the next time. A `range` setting
does the same for a connection of settings.

A range given bounds by `bound` holds every key, and the client then
learns from the ranges where each key is, whatever its `Route` says.
`split` moves the keys of a range from a key up to an empty range, and
`merge` moves every key of a range into the range below it. Both run
while transactions run, each key held by one range at every moment, and
either, cut off by a failure, is finished by running it again. A
transaction that read keys a move changed fails with
`RangeError::Conflict` and is run again. `bounds` tells what a range
holds. A move copies its rows in batches of `DEFAULT_BATCH_BYTES`, 256
KiB, unless `batched` sets from 1 byte to `MOST_BATCH_BYTES`, 4 MiB, a
quarter of the longest message a server takes by default, and refuses
another with SQLCODE -910. A larger batch moves the keys in fewer
statements, and a smaller one holds back steps on the keys being moved
for less time.

```rust
use std::sync::Arc;
use std::time::Duration;
use turborel_client::connection::Mechanism;
use turborel_client::ranges::{Proof, Ranges, Route, SCHEMA_DEFAULT, secured, through};
use turborel_client::scram::Scram;
use turborel_client::settings::{TlsFiles, TlsMode};

let files = TlsFiles { roots: Some("ca.pem".into()), ..TlsFiles::default() };
let config = turborel_client::tls::modes::config(TlsMode::VerifyFull, &files)?.ok_or("TLS that verifies")?;
let proof: Proof = Arc::new(|| -> Box<dyn Mechanism> { Box::new(Scram::new("ann's")) });
let connect = through(vec!["compute1:7422".to_owned()], "ann", (secured(config, None), proof));
let route: Route = Arc::new(|_: &str| 1);
let ranges = Arc::new(Ranges::new(connect, route, SCHEMA_DEFAULT, (7, Duration::from_secs(5))).batched(1 << 20)?);
ranges.prepare_ranges(&[1, 2, 3])?;
ranges.bound(1)?;
ranges.split(1, "m", 2)?;
ranges.split(2, "t", 3)?;
ranges.merge(2, 3)?;
```

A split fails with SQLCODE -910 if the source does not hold keys on
both sides of the key, or the target holds rows or keeps bounds of
another move, and a merge if the two ranges are not next to each other,
the first below. A range merged away sends every step to the range it
merged into and is never split into again. Every client of ranges that
keep bounds must be of a release that reads them, and a range of a
cluster that keeps bounds refuses one of an earlier release with
SQLSTATE 08T04. `turborel range` runs these calls from the command line
([Ranges](02-turborel-commands.md#ranges)).

## See also

- [The Client Library](03-library.md), for connecting and running statements.
- [The Native Protocol](05-protocol.md), for the requests a pipeline sends.
- [Connections](../operator/06-network.md), for the server's limits on connections and its TLS.
- [Certificates](../operator/05-users.md#certificates), for how a server signs a certificate's user in.
- [Replication](../operator/09-replication.md), for the roles of a replica group.
