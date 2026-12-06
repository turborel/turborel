//! The usage text of `turboreld`, which `--help` prints.

/// The usage text.
pub const USAGE: &str = "usage: turboreld (--dir PATH | --memory) [options]
       turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... [--password-file FILE] user COMMAND
       turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... alone
       turboreld --dir PATH [--keys DIR] reseal AUTH.TABLE
       turboreld --dir PATH [--keys DIR] rekey
       turboreld --dir PATH tls init [--name NAME]... [--valid-years N]
       turboreld --dir PATH [--config FILE] [--set NAME=VALUE]... --discard-journal ID
       turboreld --dir PATH [--keys DIR] [--config FILE] [--set NAME=VALUE]... --restore TARGET [--backup ID]
                 [--archive TARGET] [--until-time 'YYYY-MM-DD HH:MM:SS' | --until-lsn N | --until-point NAME]
       turboreld [--keys DIR] [--config FILE] [--set NAME=VALUE]... --verify-backup TARGET [--backup ID]

  --dir PATH             serve the database kept in PATH, created if there is none
  --memory               serve a database kept nowhere, lost when the server stops
  --owner NAME           make NAME the first user and owner of a database that has
                         none, as one this run creates, the password typed or read
                         from standard input; a database that has one keeps it
  --password-file FILE   read the password of --owner, user add, user password or user
                         recover from FILE: all of it, but one line end at its close
  --set NAME=VALUE       set the database's setting NAME as the server starts, kept
                         with the database; more than once for more
  --config FILE          set the database's settings FILE gives, in a subset of TOML, as
                         --set does; a setting --set gives too is set as --set gives it
  --log FILE             append the diagnostics, a line of JSON each, to FILE
                         (default: standard error)
  --keys DIR             the encryption keys: a file in DIR each, named as the key,
                         of 64 hexadecimal digits (openssl rand -hex 32)
  --checksum-key NAME    the key of --keys that HMAC-SHA-256 checksums are keyed by
  --help                 print this
  --version              print the release

User commands, on a database no server holds; a password is typed, or read from
standard input or --password-file:
  user add NAME [--owner | --monitor | --certificate]
                            a user, the database's owner, granted MONITOR, or signing in
                            by certificate alone, no password read, if asked
  user password NAME        a user's new password
  user drop NAME            drop a user
  user owner NAME           make a user the database's owner
  user grant NAME ROLE      grant a user MONITOR, BACKUP, USER_ADMIN, REPLICATION_ADMIN or
                            OPERATOR, as the owner
  user protect NAME         protect a user from every holder of USER_ADMIN
  user list                 every user, the owner marked
  user recover              the owner's new password, its old one lost; on a member of a
                            replica group, stopped, staged for the group's primary to log
                            once the member runs again

A member of a replica group, stopped, taken out of it as a new group of one that keeps
its data, as it next starts with REPLICATION.MEMBERS naming it alone; the group may then
grow again by ALTER DATABASE REPLICATION MEMBERS:
  alone

The database made a certificate authority of its own, on a database no server holds:
a certificate it signs for this machine's loopback and each --name, SERVER.TLS ON with
it, and the authority's file, PATH/tls/ca.pem, for clients to trust (--tls, tls_roots),
each certificate valid N years, 2 by default:
  tls init [--name NAME]... [--valid-years N]

A table's rows sealed again, through the encodings it names now, on a database no
server holds: then a key it named before may be retired:
  reseal AUTH.TABLE
The database's files written again, at once, in the formats STORAGE.ENCODINGS and
STORAGE.CHECKSUM_KEY name now, on a database no server holds (a server does it in its
own time, at STORAGE.REKEY_BYTES_PER_SECOND): then the keys named before may be retired:
  rekey

A database on STORAGE.STORE whose newest manifest names a journal it has not, refused
with SQLSTATE TBS02, opened as that manifest holds it, the commits the journal ID
acknowledged since given up and the event journal_discarded logged; nothing else gives
a journal up:
  --discard-journal ID

A backup of TARGET, a directory or scheme:rest, restored into a new PATH, or only checked.
Either takes the backup --backup names. Otherwise --verify-backup takes the newest, and
--restore the newest that ended before its --until point, or the newest for none, and says
which and why. A point before the backup's end, or that the archive does not reach, is
refused with SQLSTATE TBB02 and nothing is restored. Restores at once through one archive
each begin a timeline of their own. One with no --archive claims its timeline as it first
archives, and archives nothing where another database holds it (SQLSTATE TBB03). Of the
settings --set and --config give, --verify-backup reads PLUGINS.HOST alone, for a target's
host plug-in. --restore reads PLUGINS.HOST too, and with STORAGE.STORE set it restores
into PATH's space of that store, takes STORAGE.CACHE_BYTES, and leaves nothing of PATH in
the store if it fails.

The server's settings, beside the database's:
  SERVER.HOST            hosts or addresses, by commas, to take TCP connections at
                         (default 127.0.0.1; empty for none)
  SERVER.PORT            their port (default 7422; 0 for one the system chooses)
  SERVER.SOCKET          a Unix socket, on Windows a named pipe, to take connections at
                         (default none)
  SERVER.DATABASES       the databases served beside this one, NAME=DIRECTORY by commas,
                         each with its own turboreld.toml if it has one (default none)
  SERVER.TLS             OFF, ON (TLS offered on the TCP port) or REQUIRED (default OFF)
  SERVER.TLS_CERTIFICATE the PEM file of the server's certificate chain
  SERVER.TLS_KEY         the PEM file of the server's private key
  SERVER.TLS_CLIENT_CA   the PEM file of the authorities whose certificates clients
                         may present to log in by (default none)
  SERVER.TLS_LEAST_VERSION  1.3, TLS 1.3 alone, or 1.2 for TLS 1.2 too (default 1.3)
  SERVER.TLS_KEY_EXCHANGE  the key exchange groups by commas, in order (default
                         X25519MLKEM768,X25519,SECP256R1,SECP384R1)
  SERVER.SCRAM_WITHOUT_TLS  ON: take SCRAM-SHA-256 over plain TCP too (default OFF)
  SERVER.WORKERS         statements run at once (default: eight per processor)
  SERVER.LOGIN_TIMEOUT_MS  milliseconds a client has to begin TLS and authenticate
                         (default 60000; 0 for no limit)
  SERVER.MAX_LOGINS      authentications checked at once, apart from the workers (default 4)
  SERVER.LOGIN_DELAY_MS  the longest a login waits after failed ones from its address
                         (default 10000; 0 for no wait)
  SERVER.IDLE_TIMEOUT_MS milliseconds the server waits on a client, for a request or to
                         take its rows, before closing it and rolling it back (default 0, none)
  SERVER.SHUTDOWN_TIMEOUT_MS  milliseconds a server told to stop lets statements finish,
                         before it cancels them (default 30000; 0 for no limit)
  SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS  milliseconds the server waits for a request of a
                         client in a transaction, before closing it and rolling it back
                         (default 0, none)
  SERVER.KEEPALIVE_IDLE_MS  milliseconds a TCP connection is idle before the system
                         probes its client (default 0, the system's own)
  SERVER.KEEPALIVE_INTERVAL_MS  milliseconds between probes unanswered (default 0,
                         the system's own)
  SERVER.KEEPALIVE_PROBES  probes unanswered before the connection is closed
                         (default 0, the system's own)
  SERVER.MAX_CONNECTIONS connections taken at once (default 100)
  SERVER.OPEN_FILES_LIMIT  the limit of open files taken at start, HARD (the hard
                         limit, the default), UNLIMITED, KEEP or a number
  SERVER.MAX_REFUSALS    connections past those refused at once, told why; past these,
                         closed untold (default 16)
  SERVER.MAX_MESSAGE_BYTES  the longest message taken from a client (default 16 MiB)
  SERVER.COMPRESSION_MIN_BYTES  the shortest message compressed (default 1024; 0 grants none)
  SERVER.MAX_STATEMENTS  prepared statements a connection holds at once (default 1024)
  SERVER.BATCH_BYTES     about how many bytes of rows go in a batch (default 64 KiB)
  SERVER.LOB_INLINE_BYTES  the longest large object a result sends whole; a longer one
                         goes by its locator (default 64 KiB)
  SERVER.TRUST_LOCAL     OFF: every client proves who it is (default);
                         ON: trust a client of this machine as who it says
  SERVER.PASSWORD_ITERATIONS  PBKDF2 iterations of a password made (default 600000)
  SERVER.LOGIN_EVENTS    ON: tell each login that succeeds as the event login;
                         OFF: tell none (default), on this node alone

The database's files, fixed when it is created: --set them as it is:
  STORAGE.PAGE_BYTES     the bytes of a page of its data file, a power of two (default 8192)
  STORAGE.CHECKSUM       the hash function its files are checksummed with (default CRC-32/ISCSI;
                         SHA-256, or HMAC-SHA-256 keyed by --checksum-key)
  LOG.SEGMENT_BYTES      the bytes of a segment of its log (default 64 MiB)
  STORAGE.POOL_BYTES     the bytes of its buffer pool, as it opens (default 128 MiB)
Its files' formats from now on, changed at any time, SET DATABASE or --set:
  STORAGE.ENCODINGS      the encodings its files pass through, by commas: LZ4, and
                         AES-256-GCM:KEY or ChaCha20-Poly1305:KEY with a key of --keys
                         (default none); what was written through others before is
                         read through them while --keys holds their keys
  STORAGE.CHECKSUM_KEY   the key of --keys HMAC-SHA-256 keys its checksums by from now
                         on (default --checksum-key)

Clients prove who they are by a user's password, sent or proved by SCRAM-SHA-256, over
TLS, a Unix socket or a named pipe only, or by a certificate of SERVER.TLS_CLIENT_CA's authorities
whose common name is the user's; with SERVER.TRUST_LOCAL ON, a client of this machine is
trusted instead. The database's
owner manages users in SQL (CREATE USER, ALTER USER, DROP USER), and sets the database's
settings, the server's among them, on a running server: SET DATABASE NAME = VALUE.
Ctrl-C, or SIGTERM on Unix, stops the server: each connection finishes its statement,
then the database is closed. Past SERVER.SHUTDOWN_TIMEOUT_MS milliseconds (default 30000;
0 for no limit), or at a second Ctrl-C or SIGTERM, running statements are cancelled
and connections closed, rolled back. SIGHUP (Unix) opens the --log file again, as
a log rotation asks, and takes TLS's files again, for the connections after.
A table's rows may pass through encodings of their own, compressed or encrypted:
CREATE TABLE ... WITH (ENCODINGS = 'LZ4,AES-256-GCM:KEY'), or ALTER TABLE ... SET (...);
rows written before keep theirs until the table is resealed.
An encrypted table is indexed only where STORAGE.ENCODINGS encrypts the files too.";
