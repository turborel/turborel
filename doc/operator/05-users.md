# Users and Authentication *(extension)*

[Contents](README.md)

## Users and the owner

A user is a name a client of the server may connect as, proving it by a
password, or by a certificate ([Certificates](#certificates)), as the
user takes ([How a user signs in](#how-a-user-signs-in)). The
database keeps of each user not the password but a verifier made of it.
The verifier is PBKDF2 of SERVER.PASSWORD_ITERATIONS iterations, 600,000
by default, with a salt of its own, and two keys made of that,
SCRAM-SHA-256's StoredKey and ServerKey. Nothing in the database tells
the password, and nothing lets anyone who has read the verifier sign in.

One user is the database's owner. It is the first user made, unless
another is made the owner. The owner manages the users in SQL, by [CREATE
USER](../sql/statements/create-user.md), [ALTER
USER](../sql/statements/alter-user.md) and [DROP
USER](../sql/statements/drop-user.md), and sets the database's settings.
A user the owner grants the role USER_ADMIN manages the other users too
([Managing users without the owner](#managing-users-without-the-owner)),
and one it grants OPERATOR runs the node's operations
([Running the database without the owner](#running-the-database-without-the-owner)).
The owner cannot be dropped until another owns the database.

The owner hands the database on to another user, on a running server,
by [ALTER DATABASE](../sql/statements/alter-database.md).

```sql
ALTER DATABASE OWNER TO BOB;
```

```
OK
```

No session is ended. The former owner's sessions go on, but not as the
owner's. With no
server running, `turboreld user owner NAME` does the same
([Managing users from turboreld](#managing-users-from-turboreld)).

What a user may do is the privileges granted to its name, as of any
authorization identifier ([GRANT](../sql/statements/grant.md)).

## A user's sessions

A session lasts while its user does. Once a user is dropped, each
session of it ends at its next statement. That statement is refused, its
transaction rolled back and its connection closed.

```
turborel: SQLCODE -919 (SQLSTATE 28000): the user BOB was dropped: its connections end
```

A new password ends no session. The session proved who it is as it
signed in, and the next login takes the new password. To end a session at once,
its operator ends its connection ([Connections](06-network.md#ending-a-connection)).

## Limits of a user

A user may have three limits, each set by [CREATE
USER](../sql/statements/create-user.md) or [ALTER
USER](../sql/statements/alter-user.md) and kept with the user. A user
with none of a resource is bounded only by the server's own settings.

| Limit | Bounds | Past it |
|---|---|---|
| CONNECTION LIMIT | the connections its clients hold at once | the login is refused, SQLSTATE 08004, as past SERVER.MAX_CONNECTIONS |
| STATEMENT LIMIT | the statements its sessions run at once | the statement is refused, SQLCODE -918, as a prepared statement past SERVER.MAX_STATEMENTS |
| WORKER LIMIT | the executor's workers serving its statements at once | the statement runs on with no more workers, never refused |

A connection counts once its login is done, so a client that has not
proved who it is holds none of its user's. A login that changes a
connection's user counts it under the new user's limit. A statement
counts while it runs, and a cursor while it is opened. EXECUTE, EXECUTE
IMMEDIATE and EXECUTE GQL count once, the statements they run within
them taking no place more, and so does each call of the program
interface that prepares, declares, explains or defines. COMMIT,
ROLLBACK, FETCH, CLOSE and GET DIAGNOSTICS count under no STATEMENT
LIMIT, so a session refused can still end its transaction. A statement
always runs on its session's own thread, which no WORKER LIMIT counts,
so a WORKER LIMIT of 0 runs each of the user's statements on that
thread alone. A STATEMENT LIMIT and a WORKER LIMIT count all the user's
sessions together, those of an embedded program among them. A
CONNECTION LIMIT counts the server's connections.

A limit lowered below what its user holds takes nothing away. Its
connections stay open, and its statements run on to their end with the
workers they have. Each new connection or statement is refused, and
no worker more joins its statements, until the user holds less than the
new limit.
To end a connection at once, its operator ends it
([Connections](06-network.md#ending-a-connection)).

Run by BOB, who owns the database since the example above:

```sql
ALTER USER CAROL CONNECTION LIMIT 4 STATEMENT LIMIT 2 WORKER LIMIT 8;
ALTER USER CAROL NO WORKER LIMIT;
SELECT USER_NAME, CONNECTION_LIMIT, STATEMENT_LIMIT, WORKER_LIMIT FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
```

```
OK
OK
 USER_NAME                                                    |     CONNECTION_LIMIT |      STATEMENT_LIMIT |         WORKER_LIMIT
--------------------------------------------------------------+----------------------+----------------------+----------------------
 CAROL                                                        |                    4 |                    2 |                 NULL
(1 row)
OK
```

INFORMATION_SCHEMA.CONNECTIONS shows each connection's user's limits
beside it, in the same three columns ([Monitoring](11-monitoring.md)).
A login refused past its user's CONNECTION LIMIT counts in SERVER's
REFUSED. The limits are kept in the log and the checkpoint, so a
replica has them as the primary does, and enforces them once it serves.

## Default role

A user may have a default role, the role its sessions begin with, set
by DEFAULT ROLE in [CREATE USER](../sql/statements/create-user.md) or
[ALTER USER](../sql/statements/alter-user.md) and taken away by NO
DEFAULT ROLE. A user given its privileges through a role alone then
uses them from its first statement, with no [SET
ROLE](../sql/statements/set-role.md) in each program that signs in as
it. The standard begins every session with no role, so this is an
extension. A client may also name a role as it connects, with the
connection option `role`, over the default
([Connecting from a library](../client/04-library-connections.md)).

Run by BOB, a role CAROL's sessions begin with:

```sql
CREATE ROLE AUDITOR;
GRANT AUDITOR TO CAROL;
COMMIT;
ALTER USER CAROL DEFAULT ROLE AUDITOR;
SELECT USER_NAME, DEFAULT_ROLE FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
```

```
OK
OK
OK
OK
 USER_NAME                                                    | DEFAULT_ROLE
--------------------------------------------------------------+--------------------------------------------------------------
 CAROL                                                        | AUDITOR
(1 row)
OK
```

A session begins with the role only where it is granted to the user or
to PUBLIC as the session begins, as SET ROLE asks. A role revoked from
the user, or dropped, since it was set is passed over. The login is
taken and the session begins with no role, so a revocation takes away
the role's privileges and never the user's access. It is not passed
over in silence. The event log tells `role_passed_over`, at warning
level, naming the user and the role ([Diagnostics](08-diagnostics.md)),
and the client is told a warning, SQLSTATE 01T03, as it signs in. The
name stays with the user, so the role granted again, or made again and
granted, is set once more.

A role revoked from a user stays the current role of a session that
began with it or set it, with its privileges, until the session sets
another role or ends. That is the standard's rule, by which only SET
ROLE and SET SESSION AUTHORIZATION change a session's role. What the
role holds still changes at once, so a privilege revoked from the role,
or the role dropped, leaves the session without it from its next
statement. To end a user's use of a role at once, drop the role, revoke
its privileges, or end the user's connections
([Connections](06-network.md#ending-a-connection)).

A change of a user's default role changes no session already begun.
Each keeps the role it has, and the next session of the user begins
with the new one. A login that changes a connection's user begins with
the new user's default role. A user dropped loses its default role. The
well-known roles MONITOR and BACKUP may be default roles as any role
may, though their powers come from being granted, set or not. The
default role is kept in the log and the checkpoint, so every replica
has it, a backup promoted keeps it, and a backup and its restore carry
it.

## Passwords

A client proves a password by one of these mechanisms, and the server
takes them all.

| Mechanism | How |
|---|---|
| `scram-sha-256-plus` | SCRAM-SHA-256-PLUS (RFC 5802, RFC 7677), over TLS. It is `scram-sha-256` with the exchange bound to the TLS connection, over TLS 1.3 by `tls-exporter` (RFC 9266), keying material of that connection alone, and over TLS 1.2 by `tls-server-end-point` (RFC 5929), the hash of the certificate the server presented. The command-line client uses it over TLS. |
| `scram-sha-256` | SCRAM-SHA-256 (RFC 5802, RFC 7677). The client proves it knows the password, and the server that it knows the verifier, by a challenge and response, and the password never travels. The command-line client uses it over a Unix socket or named pipe. |
| `password` | the password is sent, inside TLS or over a Unix socket or named pipe, and checked against the verifier |

Each is taken only over TLS, a Unix socket or a named pipe, and never in
the clear over TCP. The client refuses to begin so, and the server to
take it. A SCRAM exchange does not give the password away, but one
overheard lets the eavesdropper try passwords against it at leisure.
SERVER.SCRAM_WITHOUT_TLS ON lets the server take `scram-sha-256` over
plain TCP all the same, for a network its operator trusts. It is OFF by
default, and a client sends it so only if its program says.

Over TLS, the binding keeps a server in the middle from relaying the
exchange. Such a server holds one TLS connection to the client and
another to the server, so what the client binds is not what the server
binds, and the login is refused as a wrong password is. The client names
the binding in its first message, and the server takes the one it names
where the connection has it.

| Binding | Where | What is bound |
|---|---|---|
| `tls-exporter` | TLS 1.3; the client's choice there | 32 bytes exported of the connection's own keys |
| `tls-server-end-point` | TLS 1.2 and 1.3; the client's choice over TLS 1.2 | the hash of the certificate the server presented |

The server takes TLS 1.2 only when SERVER.TLS_LEAST_VERSION is 1.2, and
the client only when told
([Versions and key exchange](06-network.md#versions-and-key-exchange)).
Over TLS 1.2 there is no `tls-exporter`. Each connection is bound to the
certificate its handshake presented, a certificate taken again included
([Certificates renewed](06-network.md#certificates-renewed)). A
certificate whose signature uses no hash, as Ed25519's and ML-DSA's, or
two, defines no `tls-server-end-point`. Over TLS 1.2 the client then asks for
`scram-sha-256`, saying it could bind, and the server takes it. A client
saying so where the server does offer a binding is refused, since a
server in the middle that hid the binding would make the client say so.

```
turborel: SQLCODE -919 (SQLSTATE 28000): SCRAM: the client believes the server offers no channel binding, which it does: a downgrade
```

A password is taken as its UTF-8 bytes, without the SASLprep of RFC
5802. The two are the same for an ASCII password.

The server gives a wrong user and a wrong password the same answer,
after as long, by either mechanism. The answer is
`the user or the password is wrong`, SQLSTATE 28000. After a failed
login, the next from the same address waits, longer with each failure,
up to SERVER.LOGIN_DELAY_MS, ten seconds by default
([Logins](06-network.md#logins)). No user is ever locked out.

## Certificates

With SERVER.TLS_CLIENT_CA naming the PEM file of the authorities it
trusts, the server asks each TLS client for a certificate. A client
presenting one of those authorities' certificates signs in, by the
mechanism `certificate`, as the user its subject's common name names.
The name is read as an identifier, as a user's name is, so `CN=ann` signs
in as ANN, if ANN is a user that signs in by certificate. One name, compared whole, is the mapping.
Whoever the authorities certify as ANN may sign in as ANN, and no one else
may by that certificate.

A server that takes certificates, and a client that presents one, are
started so.

```
$ turboreld --dir db --set SERVER.TLS=ON --set SERVER.TLS_CERTIFICATE=/etc/turborel/cert.pem \
      --set SERVER.TLS_KEY=/etc/turborel/key.pem --set SERVER.TLS_CLIENT_CA=/etc/turborel/clients.pem
$ turborel -h localhost -U ann --tls /etc/turborel/ca.pem --certificate ann.pem --key ann.key
```

A program may instead hold its certificate and key in memory, and
present them with no file written ([A certificate held in
memory](../client/04-library-connections.md#a-certificate-held-in-memory)).

A certificate of other authorities fails the TLS handshake. A client
presenting none is served by a password. A certificate naming another
user than the one asked for, or a name that is no user's, is refused.

```
turborel: SQLCODE -919 (SQLSTATE 28000): the certificate is not of the user named
```

## How a user signs in

Each user signs in by password, by certificate, or by either. [CREATE
USER](../sql/statements/create-user.md) names the choice, PASSWORD and
the password, CERTIFICATE, or PASSWORD and the password OR CERTIFICATE,
and [ALTER USER](../sql/statements/alter-user.md) ... SIGN IN BY changes
it. A deployment that issues certificates to its services, or to people
by an identity provider, so keeps a certificate from signing in as a
person's password user who shares its name, and a password from signing
in as a user meant for certificates alone.

| SIGN_IN | `password`, `scram-sha-256`, `scram-sha-256-plus` | `certificate` |
|---|---|---|
| PASSWORD | taken | refused |
| CERTIFICATE | refused | taken |
| PASSWORD OR CERTIFICATE | taken | taken |

A user that signs in by certificate alone has no password. Every
mechanism of passwords refuses it as it refuses a user not there, after
as long, with `the user or the password is wrong`, SQLSTATE 28000, the
same reply on the wire. A trusted certificate naming a user that signs
in by password alone is refused as a certificate of another user is,
with `the certificate is not of the user named`. So no refusal tells a
client how a user signs in.

Changed to certificates alone, a user's password is dropped. Changed to
a way that takes passwords, a user takes the password given in the same
statement, or keeps its own if it signed in by password already. A user
of certificates alone has none to keep, so the statement is refused
without one. Neither ALTER USER ... PASSWORD nor `turboreld user
password` gives a password to a user of certificates alone. `turboreld
user add` and `--owner` make users that sign in by password, and
`turboreld user add NAME --certificate` one that signs in by
certificate alone.

A user made before there was this choice, or by a program's API with
nothing said, signs in by password if it has a password and by
certificate if it has none, so a database made before goes on as it did.
The choice is kept in the log and the checkpoint, so every replica has
it as the primary does. Trusting local clients (below) and a mechanism
an extension brings are outside the choice.

Run by BOB:

```sql
ALTER USER CAROL SIGN IN BY CERTIFICATE;
SELECT USER_NAME, SIGN_IN FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME;
COMMIT;
```

```
OK
 USER_NAME                                                    | SIGN_IN
--------------------------------------------------------------+-------------------------
 ANN                                                          | PASSWORD
 BOB                                                          | PASSWORD
 CAROL                                                        | CERTIFICATE
(3 rows)
OK
```

## Certificates issued before a time

A certificate whose key leaks, or that is lost, signs its user in until
it expires, unless its authority is revoked for everyone. A user may
instead keep a cutoff. [ALTER USER](../sql/statements/alter-user.md)
... REFUSE CERTIFICATES ISSUED BEFORE sets it, to a timestamp or to
CURRENT_TIMESTAMP, and REFUSE NO CERTIFICATES takes it away. As the user
signs in by certificate, the server compares the certificate's notBefore,
the first second it is valid, with the cutoff. One issued before the
cutoff is refused, and one issued at it or after signs the user in. So
the way out of a leaked key is to issue the user a new certificate and
refuse those issued before it, at once.

```
turborel: SQLCODE -919 (SQLSTATE 28T01): the certificate was issued before CAROL's cutoff
```

The cutoff is checked only once the certificate is found to be the
user's, verified by the authorities and naming a user that signs in by
certificate, so the refusal tells nothing to a client without such a
certificate. A certificate whose notBefore cannot be read is refused
while the user keeps a cutoff. A timestamp string is read in UTC unless
it writes its time zone, and INFORMATION_SCHEMA.USERS shows the cutoff
in CERTIFICATE_CUTOFF, in UTC. The owner sets it, and so does a holder
of USER_ADMIN of the users it manages (below). It is kept in the log and
the checkpoint with the user, so every replica of a group refuses the
same certificates as the primary, and a restart keeps it. A user dropped
loses it. Sessions already signed in by a certificate refused go on, and
the connection controls end them ([Ending a
connection](06-network.md#ending-a-connection)).

Run by BOB:

```sql
ALTER USER CAROL REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2026-12-03 09:30:00+01:00';
SELECT USER_NAME, CERTIFICATE_CUTOFF FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
```

```
OK
 USER_NAME                                                    | CERTIFICATE_CUTOFF
--------------------------------------------------------------+----------------------------------
 CAROL                                                        | 2026-12-03 08:30:00.000000+00:00
(1 row)
OK
```

## Managing users without the owner

USER_ADMIN is a role of every database, made with it, which no one
creates or drops. The owner grants it to a user, and revokes it, by
[GRANT](../sql/statements/grant.md) and
[REVOKE](../sql/statements/revoke.md), as any role. A program that keeps
a database's users in step with a directory then signs in as that user,
and never as the owner. The owner's password may change, and the
program goes on, since it never held it.

A holder of USER_ADMIN runs CREATE USER, ALTER USER and DROP USER for
every user but the owner, the holders of USER_ADMIN, itself, and the
users beyond its reach (below). It sets a user's password, how it signs
in, its limits and its default role. It grants and revokes the roles it
holds WITH ADMIN OPTION, as any user does. It ends and cancels the
connections of the users it manages
([Connections](06-network.md#ending-a-connection)), and sees their rows
of INFORMATION_SCHEMA.USERS and CONNECTIONS beside its own. It cannot
change the owner, touch the owner's password or connections, or alter
or drop another holder. A statement that tries is refused, SQLSTATE
42T01, and so is ALTER USER or DROP USER of the holder itself, which is
the owner's to manage.

A holder gives no user more than it has. It allows a user to create
roles only if it may create roles itself, which the owner allows by
ALTER USER ... CREATE ROLE. It makes a user's default role only a role
granted to the user or to PUBLIC, and never USER_ADMIN. It creates no
user of a name the database knows already, as a schema's owner or the
grantee of a privilege or a role, so a user it drops leaves what it
owned to the owner, and no holder takes over a dropped holder's grant
by making a user of its name.

Nor does a holder take over a user that has more than it has, since
signing in as that user would give it what the user holds. It alters,
drops and ends the connections of no user that holds BACKUP or MONITOR,
whatever the holder holds itself, as each is a power over the whole
database that a program keeps on an account apart from the one that
manages users. Nor of a user granted a role the holder is not granted,
directly or through another role, one allowed to create roles where the
holder is not, one that owns a schema, or one granted a privilege the
holder does not hold, or holds WITH GRANT OPTION where the holder holds
it without. The holder holds what it is granted and what its roles are,
and a role or privilege granted to PUBLIC both hold. Every role counts
alike, so a role the database gains later puts its users beyond a
holder that lacks it with nothing to change. Such a user is refused as
the owner is, SQLSTATE 42T01, and the holder does not see its rows of
USERS and CONNECTIONS. The owner manages it as before, and so does a
holder once it is granted what the user holds or the user loses it.

Only the owner grants and revokes USER_ADMIN, to users alone. It is
granted without the admin option, and never to PUBLIC or to a role, so
the holders are the users it is granted to. A holder's power is read
from the grant at each statement. Once the owner revokes it, the
holder's next statement is refused, though its session set USER_ADMIN
as its role. The owner revokes a grant whichever owner made it. The
grant is kept, logged and replicated as every role's is, so every
replica, a backup promoted, and a backup and its restore have the same
holders.

A holder can set the password of any user it manages, and so sign in
as that user. Grant USER_ADMIN as you would grant the privileges of
those users. The owner puts a user out of every holder's reach whatever
it holds by protecting it ([Protected users](#protected-users)).

Run by BOB, the owner, who makes ANN a holder and lets it grant AUDITOR:

```sql
GRANT USER_ADMIN TO ANN;
GRANT AUDITOR TO ANN WITH ADMIN OPTION;
COMMIT;
```

```
OK
OK
OK
```

Run by ANN, a user that signs in by certificate made, granted a role and
dropped, and the owner and USER_ADMIN refused:

```sql
CREATE USER DAVE CERTIFICATE CONNECTION LIMIT 2;
GRANT AUDITOR TO DAVE;
COMMIT;
SELECT USER_NAME, SIGN_IN, CONNECTION_LIMIT FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME;
COMMIT;
DROP USER DAVE;
ALTER USER BOB CONNECTION LIMIT 1;
GRANT USER_ADMIN TO CAROL;
```

```
OK
OK
OK
 USER_NAME                                                    | SIGN_IN                 |     CONNECTION_LIMIT
--------------------------------------------------------------+-------------------------+----------------------
 ANN                                                          | PASSWORD                |                 NULL
 CAROL                                                        | CERTIFICATE             |                    4
 DAVE                                                         | CERTIFICATE             |                    2
(3 rows)
OK
OK
turborel: SQLCODE -104 (SQLSTATE 42T01): ANN holds USER_ADMIN, which manages every user but the owner, the holders and itself, and BOB is the database's owner (at character 11)
turborel: SQLCODE -104 (SQLSTATE 0P000): only the database's owner grants and revokes USER_ADMIN, and ANN is not it (at character 6)
```

ANN sees itself and the users it manages, and not BOB. `turboreld
user` manages users with no server running, outside SQL, and so outside
USER_ADMIN.

## Monitoring and backup users

MONITOR and BACKUP are roles of every database too, made with it as
USER_ADMIN is, which no one creates or drops. A user granted MONITOR
sees what every session runs and every user in USERS
([Monitoring](11-monitoring.md#who-sees-what)), and one
granted BACKUP takes the backups ([Backups](10-backups.md)). The owner
grants and revokes each, and so does a holder of USER_ADMIN for the users
it manages. So a program that keeps the users gives a monitoring tool and
a backup job their users, on every member of a group, with no session of
the owner's beyond the one that granted it USER_ADMIN. Neither is
granted to PUBLIC, to a role or WITH ADMIN OPTION. A user granted either is then
out of the holder's reach for every other statement, so the holder no
longer sets its password or drops it, while it still revokes the role
it gave ([Managing users without the owner](#managing-users-without-the-owner)).

Run by ANN, a holder of USER_ADMIN:

```sql
GRANT MONITOR TO DAVE;
COMMIT;
```

```
OK
OK
```

A database made before MONITOR and BACKUP were roles of every database
keeps a role its owner created by CREATE ROLE MONITOR, which gives what
the role of every database gives. A role of the name another user
created gives nothing. Once its creator drops it, the role of every
database is there in its place.

## Managing replication without the owner

REPLICATION_ADMIN is a role of every database, as USER_ADMIN is, made
with it, which no one creates or drops. The owner grants it to a user,
and revokes it, by [GRANT](../sql/statements/grant.md) and
[REVOKE](../sql/statements/revoke.md). A holder changes the members of
the group of replicas keeping the database and moves its primary, by
[ALTER DATABASE](../sql/statements/alter-database.md) REPLICATION
MEMBERS and PRIMARY TO, as the owner does. So an operator replaces a
failed member, grows the group or shrinks it, signing in as itself,
whether or not it knows the owner's password
([Who changes the group](09-replication.md#who-changes-the-group)). The
owner holds the power with no grant.

Only the owner grants and revokes REPLICATION_ADMIN, to users alone,
without the admin option, and never to PUBLIC or to a role, as for
USER_ADMIN. The grant is kept, logged and replicated as every role's
is, and shown in the Information Schema as any role's, to its holder in
APPLICABLE_ROLES. A holder's power is read from the grant as each
statement begins, so once the owner revokes it, the holder's next
statement is refused, though its session set REPLICATION_ADMIN as its
role. Each change a holder makes is told to the event log with its
name, as `reconfigured` or `handed_over`
([Diagnostics](08-diagnostics.md)).

The role permits those two statements and nothing else of the owner's.
A holder runs no ALTER DATABASE OWNER TO, no user statement and no SET
DATABASE. Neither USER_ADMIN nor REPLICATION_ADMIN gives the other, and
a user that holds neither is refused the statements of the group with
SQLCODE -104, SQLSTATE 42000. A holder sees INFORMATION_SCHEMA.REPLICAS
as the owner does, the members' addresses included, and on a node of a
cluster its views of the cluster with their addresses
([The Cluster](14-cluster.md#what-a-node-shows)). It can remove
members until the group loses its majority, as the owner can, so grant
the role as you would the owner's power over the group.

Run by BOB, the owner, who makes CAROL a holder:

```sql
GRANT REPLICATION_ADMIN TO CAROL;
COMMIT;
```

```
OK
OK
```

Run by CAROL, which sees its grant, and is refused what stays the
owner's:

```sql
SELECT GRANTEE, ROLE_NAME FROM INFORMATION_SCHEMA.APPLICABLE_ROLES ORDER BY 2;
COMMIT;
ALTER DATABASE OWNER TO CAROL;
GRANT REPLICATION_ADMIN TO ANN;
```

```
 GRANTEE                                                      | ROLE_NAME
--------------------------------------------------------------+--------------------------------------------------------------
 CAROL                                                        | AUDITOR
 CAROL                                                        | REPLICATION_ADMIN
(2 rows)
OK
turborel: SQLCODE -104 (SQLSTATE 42000): only the database's owner runs ALTER DATABASE, and CAROL is not it
turborel: SQLCODE -104 (SQLSTATE 0P000): only the database's owner grants and revokes REPLICATION_ADMIN, and CAROL is not it (at character 6)
```

## Running the database without the owner

OPERATOR is a role of every database, made with it, which no one creates
or drops. The owner grants it to a user, and revokes it, as USER_ADMIN.
A program that runs the database for its owner, as a hosting service
does, then signs in as that user, and never as the owner. A holder runs
these, which are the owner's alone otherwise:

- SET DATABASE of the operator's settings, below;
- [ALTER DATABASE REPLICATION PRIMARY TO](../sql/statements/alter-database.md),
  which moves a group's primary
  ([Moving the primary](09-replication.md#moving-the-primary)), as a
  holder of REPLICATION_ADMIN does too;
- [CREATE DATABASE COPY](../sql/statements/create-database-copy.md) and
  [DROP DATABASE COPY](../sql/statements/drop-database-copy.md).

It sees the rows of INFORMATION_SCHEMA.DATABASE_COPIES, and of REPLICAS
with each member's address the null value, as a monitor sees them, and
so on a node of a cluster the rows of its views of the cluster, their
addresses null. Any
other statement of the owner's is refused it, SQLSTATE 42T01. Those are
any other setting, the rest of ALTER DATABASE, and the statements of
users and backups. A setting the host alone gives, as the hold, is
refused it as the owner is, SQLSTATE 42000, as SQL sets it for no one. OPERATOR does not change the group's members, which
is REPLICATION_ADMIN's, as a node's operator moves the primary among the
machines it runs while who keeps the data is the owner's to choose.
Grant it BACKUP too for its backups, MONITOR to watch the sessions, and
REPLICATION_ADMIN to replace members.

The operator's settings bound what the node gives the database, its
disk, memory, files, threads and connections, the maintenance it runs,
what it tells, and the TLS its clients meet, and hold the database read
only. None changes what the data is or how it is kept.

| Settings | |
|---|---|
| STORAGE.MAX_BYTES, STORAGE.CACHE_BYTES, STORAGE.POOL_BYTES, STORAGE.SYSTEM_CACHE_BYTES, MEMORY.BUDGET_BYTES, FILES.MAX_OPEN | disk, memory and files |
| EXECUTOR.WORKERS, SERVER.WORKERS, JOBS.POLICY | threads and maintenance |
| DIAGNOSTICS.LEVEL, DIAGNOSTICS.SLOW_STATEMENT_MS | what it tells |
| SERVER.MAX_CONNECTIONS, SERVER.MAX_LOGINS, SERVER.IDLE_TIMEOUT_MS, SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS, SERVER.LOGIN_TIMEOUT_MS, SERVER.SHUTDOWN_TIMEOUT_MS | connections |
| SERVER.TLS_CERTIFICATE, SERVER.TLS_KEY, SERVER.TLS_CLIENT_CA, SERVER.TLS_LEAST_VERSION, SERVER.TLS_KEY_EXCHANGE | TLS |
| DATABASE.READ_ONLY | every change refused, on every member of a group |

DATABASE.READ_ONLY is how an operator stops a database's changes
without its owner, before maintenance or for a database past its bounds
([A read-only database](03-databases.md#a-read-only-database)). It is
logged, so on a group of replicas a holder turns it on at the primary
and every member follows, a backup promoted among them, and it holds
across a restart. SET DATABASE runs while it is ON, so the holder turns
it OFF again, and so may the owner. The node's hold, DATABASE.HOLD and
its message, is not the holder's. It is the node's own stop switch, set
from the host by `--set` or the configuration file and taken again on
SIGHUP, and SQL sets it for no one, the owner included
([A hold on a database](03-databases.md#a-hold-on-a-database)). The
owner grants OPERATOR to whom it chooses, so a hold a holder could lift
would be one the owner could lift too. A holder asking for it is
refused as the owner is, SQLSTATE 42000, and told where it is set. A grant is a change, so grant the
role before the database is read only. A user without the role is
refused the switch with SQLSTATE 42000, as any of the operator's
settings, whatever other role it holds.

Only the owner grants and revokes OPERATOR, to users alone, without the
admin option. A holder of USER_ADMIN manages no holder of OPERATOR, so it
never signs in as one, and makes OPERATOR no user's default role. A
holder's power is read from the grant at each statement, so once the
owner revokes it, the holder's next statement is refused, though its
session set OPERATOR as its role. The grant is kept, logged and
replicated as every role's is.

SERVER.TLS_CLIENT_CA names the authorities whose certificates sign users
in ([Certificates](#certificates)). A holder that sets it may let in a
certificate of its own making for any user that signs in by one. Grant
OPERATOR as you would grant those users' privileges, and let the owner
sign in by password alone.

Run by BOB, the owner:

```sql
GRANT OPERATOR TO CAROL;
COMMIT;
```

```
OK
OK
```

Run by CAROL, the storage limit set and a setting not the operator's
refused:

```sql
SET DATABASE STORAGE.MAX_BYTES = 10737418240;
SET DATABASE ARCHIVE.MODE = 'ON';
```

```
OK
turborel: SQLCODE -104 (SQLSTATE 42T01): CAROL holds OPERATOR, and this SET DATABASE is the database's owner's alone
```

Run by CAROL, the database made read only and let go again, and the
hold refused her as it is refused the owner:

```sql
SET DATABASE DATABASE.READ_ONLY = 'ON';
SET DATABASE DATABASE.HOLD = 'READ_ONLY';
SET DATABASE DATABASE.READ_ONLY = 'OFF';
```

```
OK
turborel: SQLCODE -104 (SQLSTATE 42000): DATABASE.HOLD is the node's own, which SQL sets for no one; its operator gives it by turboreld's --set or configuration file, which SIGHUP reads again
OK
```

A node's operator changes STORAGE.MAX_BYTES and SERVER.TLS_CLIENT_CA
with no session as well, in the configuration file, which SIGHUP reads
again ([A storage limit](03-databases.md#a-storage-limit)).

## Protected users

The owner protects a user by [ALTER
USER](../sql/statements/alter-user.md) ... PROTECTED, and protects it no
more by NOT PROTECTED. A protected user is out of every USER_ADMIN
holder's reach, as the holders themselves are. A holder alters, drops
and ends the connections of it no more, and does not see its rows of
INFORMATION_SCHEMA.USERS and CONNECTIONS. Its statements are refused,
SQLSTATE 42T01, NOT PROTECTED among them. Only the owner protects a
user or takes its protection away, and a holder asking to protect a user
it manages is refused as any user but the owner is. The owner's own
statements of a protected user go on as before. A program that keeps a
backup account apart from the account that manages users so keeps that
account apart whatever roles change.

USERS shows PROTECTED, YES or NO. The protection is kept in the log and
the checkpoint, so every replica has it as the primary does, a backup
promoted keeps it, it holds after a restart, and a backup and its
restore carry it. A user dropped loses it, so a user made again of its
name is not protected.

Run by BOB, the owner, who makes ERIN and protects it:

```sql
CREATE USER ERIN CERTIFICATE;
ALTER USER ERIN PROTECTED;
SELECT USER_NAME, PROTECTED FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME;
COMMIT;
```

```
OK
OK
 USER_NAME                                                    | PROTECTED
--------------------------------------------------------------+-----------
 ANN                                                          | NO
 BOB                                                          | NO
 CAROL                                                        | NO
 ERIN                                                         | YES
(4 rows)
OK
```

Run by ANN, a holder of USER_ADMIN, ERIN refused:

```sql
ALTER USER ERIN CONNECTION LIMIT 1;
ALTER USER ERIN NOT PROTECTED;
DROP USER ERIN;
```

```
turborel: SQLCODE -104 (SQLSTATE 42T01): the database's owner protects ERIN from every holder of USER_ADMIN (at character 11)
turborel: SQLCODE -104 (SQLSTATE 42T01): the database's owner protects ERIN from every holder of USER_ADMIN (at character 11)
turborel: SQLCODE -104 (SQLSTATE 42T01): the database's owner protects ERIN from every holder of USER_ADMIN (at character 10)
```

## Pinned users

A node's operator pins users by USERS.PINNED, so that no SQL statement
changes how they sign in or takes their protection away, the owner's
included. A service that runs Turborel for others signs in as its own
user, by certificate, holding MONITOR and BACKUP. Protected, it is out
of every holder's reach, and pinned, it is out of the owner's too, so
neither a mistake nor a script locks the service out. The owner still
grants and revokes its roles and privileges and sets its limits, so it
keeps the say over what the user may do, not over who it is.

USERS.PINNED is a list of user names by commas, each written as SQL
writes it, so `svc` names SVC and `"Svc"` names Svc. It is the node's,
like BACKUP.TARGETS ([Settings](04-settings.md)), given by `--set` or the
configuration file and never by SQL, and SIGHUP takes it again from the
file. A change holds at once. Each member of a replica group pins by its
own setting, so the operator gives every member's file the same list. Of
a user it names, these are refused to every session, the owner's among
them.

| Statement | SQLSTATE |
|---|---|
| ALTER USER ... PASSWORD, SIGN IN BY, REFUSE CERTIFICATES ISSUED BEFORE or REFUSE NO CERTIFICATES | 42T03 |
| ALTER USER ... NOT PROTECTED | 42T04 |
| DROP USER | 42T05 |

Each is SQLCODE -104, and its message names USERS.PINNED. ALTER USER ...
PROTECTED goes on, and so do the user's limits, its default role,
CREATE ROLE, its log of statements, and GRANT and REVOKE. Pinning does
not protect a user, so the owner protects it as before. A name no user
has pins nothing until a user of that name is made, and the user is
pinned from then on, so the list may name the service's user before the
database has it. Turborel renames no user, so a pinned user keeps its
name. The host program's API still manages a pinned user, as it manages
every user, and is the operator's repair.

A configuration file that pins ERIN.

```toml
[USERS]
PINNED = 'ERIN'
```

Run by BOB, the owner, ERIN refused:

```sql
ALTER USER ERIN SIGN IN BY PASSWORD 'new';
ALTER USER ERIN NOT PROTECTED;
DROP USER ERIN;
```

```
turborel: SQLCODE -104 (SQLSTATE 42T03): the node's USERS.PINNED pins the user ERIN, so its password, its sign-in and its certificate cutoff are kept (at character 11)
turborel: SQLCODE -104 (SQLSTATE 42T04): the node's USERS.PINNED pins the user ERIN, so it stays protected (at character 11)
turborel: SQLCODE -104 (SQLSTATE 42T05): the node's USERS.PINNED pins the user ERIN, so it is not dropped (at character 10)
```

INFORMATION_SCHEMA.USERS shows whom the node pins in PINNED, YES of a
user the list names and NO of every other, read as the row is, so a
change of the list shows at once.

```sql
SELECT USER_NAME, PINNED FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'ERIN';
COMMIT;
```

```
 USER_NAME                                                    | PINNED
--------------------------------------------------------------+--------
 ERIN                                                         | YES
(1 row)
OK
```

## A user's log of statements

The owner, or a holder of USER_ADMIN of a user it manages, turns on a
log of that user's statements by ALTER USER ... SET STATEMENT LOG ON
([ALTER USER](../sql/statements/alter-user.md)). While it is on, each
statement the user's sessions send is kept whole, with when it began
and ended by the database's clock, its SQLSTATE and the rows it changed
or fetched. A statement refused or failed is kept too, with the
condition's SQLSTATE. A query is kept as its cursor is closed, with the
rows fetched from it. A statement prepared is kept each time it runs,
and once as it is prepared only if that is refused. Other users'
statements are never kept. The log follows the user as it signed in,
whatever role it then sets.

Each entry is a record of the database's log, synced before the
statement's reply, so it survives a crash, and in a group of replicas
every member keeps it, so a failover loses none that was answered. An
entry that cannot be kept fails its statement, whatever the statement
did, as its reply says. A backup keeps no entry of its own, so it
refuses a statement of a user whose log is on, SQLSTATE 25000. The
entries are kept in memory, and at the end of each checkpoint's image.

INFORMATION_SCHEMA.STATEMENT_LOG shows the entries, all to the owner
and to a holder those of the users it manages. A user sees none of its
own. ENTRY orders them. A text longer than 32767 characters is shown in
parts, one row each, numbered by PART. INFORMATION_SCHEMA.USERS shows in
STATEMENT_LOG whose log is on. ALTER USER ... SET STATEMENT LOG OFF
stops new entries and keeps the old ones. Two settings of the database
bound the log, STATEMENT_LOG.RETAIN_DAYS, 30 days from the end of each
statement by default, and STATEMENT_LOG.RETAIN_BYTES, 16 MiB by
default, past which the oldest entries go first. Zero turns either
bound off ([Settings](../appendix/c-settings.md)). Each is logged, so
every member of a group removes the same entries.

A user whose log is off pays nothing for the feature. While no log is
on, a statement checks one flag and goes on.

Run by BOB, the owner, its transaction ended first:

```sql
ROLLBACK;
ALTER USER CAROL SET STATEMENT LOG ON;
```

```
OK
OK
```

Run by CAROL:

```sql
SELECT USER_NAME FROM INFORMATION_SCHEMA.USERS;
COMMIT;
VALUES (1 / 0);
```

```
 USER_NAME
--------------------------------------------------------------
 CAROL
(1 row)
OK
turborel: SQLCODE -301 (SQLSTATE 22012): a divisor shall not be 0 [X3.135-1986 §5.9 GR5]
```

Run by BOB, which sees CAROL's statements and turns the log off:

```sql
SELECT USER_NAME, STATEMENT, RETURNED_SQLSTATE, ROW_COUNT FROM INFORMATION_SCHEMA.STATEMENT_LOG ORDER BY ENTRY, PART;
COMMIT;
ALTER USER CAROL SET STATEMENT LOG OFF;
SELECT USER_NAME, STATEMENT_LOG FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'CAROL';
COMMIT;
```

```
 USER_NAME                                                    | STATEMENT                                                    | RETURNED_SQLSTATE |            ROW_COUNT
--------------------------------------------------------------+--------------------------------------------------------------+-------------------+----------------------
 CAROL                                                        | SELECT USER_NAME FROM INFORMATION_SCHEMA.USERS               | 00000             |                    1
 CAROL                                                        | COMMIT                                                       | 00000             |                    0
 CAROL                                                        | VALUES (1 / 0)                                               | 22012             |                    0
(3 rows)
OK
OK
 USER_NAME                                                    | STATEMENT_LOG
--------------------------------------------------------------+---------------
 CAROL                                                        | NO
(1 row)
OK
```

## Trusted local clients

With SERVER.TRUST_LOCAL ON, the server takes a client of its own machine
as the user it names, with no password, a user or not. It is OFF by
default, so every client proves who it is. Trusting local clients suits a
machine of one operator. On a machine of many accounts, any of them could
connect as the owner.

## Managing users from turboreld

`turboreld --dir PATH user COMMAND` manages the users of a database no
server holds, and so sets a database up before it is served. A password is
typed without its echo at a terminal, or else read from standard input,
or from a file `--password-file` names ([Passwords from a
file](#passwords-from-a-file)).

| Command | Does |
|---|---|
| `user add NAME [--owner \| --monitor \| --certificate]` | adds a user, the owner, granted MONITOR, or signing in by certificate alone, if asked |
| `user password NAME` | gives a user a new password |
| `user drop NAME` | drops a user |
| `user owner NAME` | makes a user the owner |
| `user grant NAME ROLE` | grants a user the role MONITOR, BACKUP, USER_ADMIN, REPLICATION_ADMIN or OPERATOR |
| `user protect NAME` | protects a user from every holder of USER_ADMIN |
| `user list` | lists the users, the owner marked |
| `user recover` | gives the owner a new password, its old one lost ([The owner's password lost](#the-owners-password-lost)) |

```
$ turboreld --dir /var/lib/turborel/main user add ann --owner
user ANN added, the owner
$ turboreld --dir /var/lib/turborel/main user add bob
user BOB added
$ turboreld --dir /var/lib/turborel/main user list
ANN (owner)
BOB
```

A name is an identifier, so `ann` is ANN. Each change of a user, or of
the owner, is told in the event log, as `user_changed` and
`owner_changed`. No verifier ever is.

`--monitor` and `grant` give the roles an operator hands out most,
MONITOR, to watch the database ([Monitoring](11-monitoring.md#who-sees-what)),
and BACKUP, to take its backups
([Backups and Recovery](10-backups.md#the-role-backup)). Each runs as
the owner would in SQL. Each role is every database's, so there is
always one to grant, and it is given and taken back as any role is. The
database needs an owner first. `grant` gives the other roles of every
database too, USER_ADMIN, REPLICATION_ADMIN and OPERATOR, as the owner
grants them in SQL, so a node is set up with the user a program manages
users, the group or the node as, and no other role is granted so.

`add NAME --certificate` adds a user that signs in by certificate alone,
as CREATE USER NAME CERTIFICATE does
([How a user signs in](#how-a-user-signs-in)), and reads no password, as
the user has none. `protect NAME` protects a user from every holder of
USER_ADMIN, as the owner's ALTER USER NAME PROTECTED does ([Protected
users](#protected-users)). So a service's own user is set up before the
database is first served, by certificate, granted its roles and out of
the holders' reach.

```
$ turboreld --dir /var/lib/turborel/main user add svc --certificate
user SVC added, signing in by certificate
$ turboreld --dir /var/lib/turborel/main user grant svc user_admin
user SVC granted USER_ADMIN
$ turboreld --dir /var/lib/turborel/main user protect svc
user SVC protected
```

```
$ turboreld --dir /var/lib/turborel/main user add carol --monitor
user CAROL added and granted MONITOR
$ turboreld --dir /var/lib/turborel/main user grant bob backup
user BOB granted BACKUP
```

## The owner's password lost

The owner is the one user no SQL statement of another user may give a
new password, not even a holder of USER_ADMIN's. If its password is
lost, `turboreld user recover` gives it a new one on the database's
directory, with no server running. It needs no name, as it is the
owner's, and no old password. The new one is typed, or read from
standard input or `--password-file`.

```
$ turboreld --dir /var/lib/turborel/main --password-file /run/secrets/owner user recover
user ANN, the owner, has a new password
```

Whoever may stop the server and write its directory may do this, as such
a one holds every row of the database already. A database of no owner
is refused, as it has no owner to recover.

A replicated database is recovered the same way, on the directory of one
member of its group, stopped, and its group takes the new password
through its log, so every member agrees
([Recovering the owner's password](09-replication.md#recovering-the-owners-password)).

## The owner as the server starts

`--owner NAME` makes NAME the database's first user, and so its owner,
as the server starts, if the database has no owner yet. Its password is
typed without its echo at a terminal, or else read from standard input,
as `user add` reads one, or from a file `--password-file` names.

A database kept in memory, served by `turboreld --memory`, has no
directory to set up first. Without `--owner` it has no user, and so no
owner, and no one could manage its users or set its settings in SQL.

```
$ turboreld --memory --owner ann --set SERVER.SOCKET=/run/turborel/socket
password:
turboreld: listening at 127.0.0.1:7422, /run/turborel/socket
```

A database kept in a directory is given its owner the same way, as the
run that creates it starts. So a server in a container, started over an
empty volume with no shell to run `user add` first, serves a database
its owner can sign in to. A database that has an owner keeps it, and the
server tells the event log so, `owner_kept`, naming the user asked for
and the owner kept. It is never an error, so a server restarted with the
same command line starts as before. The owner is changed, and passwords
too, in SQL or by `turboreld user`, never by `--owner`.

```
$ turboreld --dir /var/lib/turborel/main --owner ann --password-file /run/secrets/ann --log /var/log/turborel.log
turboreld: listening at 127.0.0.1:7422
```

A replicated database is given its owner as its group is made
([Replication](09-replication.md)).

## Passwords from a file

`--password-file FILE` gives the password of `--owner`, `user add` or
`user password` from a file, as an orchestrator mounts a secret, where no
one is there to type it. The whole file is the password, but for one
line end at its close, `\n` or `\r\n`, which `echo` and editors leave.
A line end within it is the password's own.

```
$ turboreld --dir /var/lib/turborel/main --password-file /run/secrets/bob user add bob
user BOB added
```

The file is refused, saying why, if it cannot be read, holds no
password, or is not UTF-8. On Unix it is refused if others may read it,
as every account on the machine could then read the password. Its
owner may read it, and its group may, as a volume mounted for a group gives it. No
message, and no line of the event log, holds what the file holds.

```
$ chmod 644 /run/secrets/bob
$ turboreld --dir /var/lib/turborel/main --password-file /run/secrets/bob user password bob
turboreld: the password file /run/secrets/bob is one others may read: let its owner alone read it, as chmod 600 does
```

## See also

- [CREATE USER](../sql/statements/create-user.md)
- [GRANT](../sql/statements/grant.md)
- [ALTER DATABASE](../sql/statements/alter-database.md)
- [Connections](06-network.md)
- [The turborel Command](../client/01-turborel.md)
