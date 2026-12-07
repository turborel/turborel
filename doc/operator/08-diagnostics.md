# Diagnostics *(extension)*

[Contents](README.md)

## The event log

The server tells what an operator must know as events, a line of JSON
each, to standard error or the file `--log` names. On Unix, a file
`--log` makes is readable by the server's user alone (0600). A file that
exists is appended to as it is.

```
{"time":"2026-10-28T19:41:24.918Z","level":"info","event":"opened","how":"reopened"}
{"time":"2026-10-28T19:41:24.921Z","level":"info","event":"listening","addresses":["127.0.0.1:7422"]}
{"time":"2026-10-28T17:12:28.772Z","level":"warning","event":"failed","sqlcode":-913,"sqlstate":"40002","message":"..."}
```

Each line has its `time`, in UTC to the millisecond, its `level`,
`info`, `warning` or `error`, its `event`, and the fields of its event.
A line of a database the server serves beside its default names it in
the field `database`, after its level
([Several databases in one server](03-databases.md#several-databases-in-one-server)).

```
{"time":"2026-10-28T19:41:25.004Z","level":"info","database":"SALES","event":"opened","how":"reopened"}
{"time":"2026-10-28T19:41:25.006Z","level":"info","event":"database_opened","name":"SALES"}
```

| Event | Level | Fields | When |
|---|---|---|---|
| `registered` | info | `kind`, `name` | a plug-in is registered, as the server starts |
| `opened` | info; warning if recovered | `how`: `created`, `reopened` or `recovered`; recovered, `records`, `definitions`, `committed`, `not_committed`, `redone`, `undone`, `cut`, the bytes cut from the end of its log, and the microseconds of each phase, `catalog_micros`, `replay_micros`, `decode_micros`, `take_back_micros`, `mend_micros`, `reads_micros`, `rebuild_micros` and `image_micros` | the database is opened ([Recovery after a crash](03-databases.md#recovery-after-a-crash)) |
| `closed` | info | | the database is closed cleanly |
| `checkpoint_taken` | info | `taken`, the checkpoints taken since it opened; `micros`, how long it took; `shut_micros`, how long writers waited for it; `sync_micros`, its log record's sync; `finish_micros`, its pages made durable; `pages`, the pages written to the data file meanwhile | a checkpoint is taken |
| `checkpoint_overdue` | warning | `changes`, `cause`; of `refused`, `sqlcode` and `message`; of `transaction`, `seconds`; of `not_taken`, `policy` | the log keeps `changes` row changes, or the data file's side file its bytes, CHECKPOINT.OVERDUE_FACTOR times what makes a checkpoint due, for want of one; `cause` says why: `refused`, each checkpoint failing (a damaged table, a failed sync of the log, an I/O error); `transaction`, checkpoints taken but an open transaction keeping the log from its first change, made `seconds` ago; or `not_taken`, under the JOBS.POLICY `policy` named, MANUAL or PAUSED, or AUTOMATIC with its thread behind; told at most once a minute ([Checkpoints](03-databases.md#checkpoints)) |
| `storage_refused` | warning | `used`, the bytes the files hold; `max`, STORAGE.MAX_BYTES; `file`; `sqlstate`, 53100 | a write growing a spill file or a state transfer's staged file, or a log node's append, was refused, as it would leave the files past the limit with the room their checkpoints keep, so the statement, recovery, fetch or append that wrote it waited or failed with SQLSTATE 53100; told at most once a minute ([A storage limit](03-databases.md#a-storage-limit)) |
| `storage_retained` | warning | `kept`, the bytes of the log retention keeps; `asked`, REPLICATION.RETAIN_BYTES; `max`, STORAGE.MAX_BYTES | retention keeps less of the log than the setting asks, held to the room the limit leaves free, so a member further behind fetches the state; told as the bound begins to hold, or holds at another value ([Replication](09-replication.md)) |
| `fenced` | warning | | a newer opener took the database's directory in its store, found by a commit or the look each STORAGE.FENCE_CHECK_MS, so the database refuses every statement with SQLSTATE TBS01 until it is stopped; told once ([Files in a store](12-stores.md#files-in-a-store)) |
| `journal_discarded` | warning | `journal`, the journal's id | the database opened with the journal named given up, by `turboreld --discard-journal`, so its store's directory was opened as the newest manifest holds it, without the commits the journal acknowledged since ([A journal for commits](12-stores.md#a-journal-for-commits)) |
| `thread` | info; warning if failed; error if restarted | `label`, `change`: `started`, `stopped`, `failed` (with `sqlcode` and `message`) or `restarted` | a thread of background work ([Background work](03-databases.md#background-work)) has changed |
| `formats_settled` | info | `encodings`, STORAGE.ENCODINGS; `checksum_key`, the key checksums are made with | every file of the database is in the formats STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name, the job `turborel-rekey` done and a checkpoint taken after it: the keys and encodings named before may be retired; told once, until they change again ([The files' formats](07-encryption.md#the-files-formats)) |
| `index_built` | info | `workers`, the threads it took at most, its own among them; `parts`, the morsels its table's rows were cut into; `entries`, those it made; `index` | an index was built from its table's rows, by CREATE INDEX, an index built again, a UNIQUE constraint added, or recovery rebuilding it as the database opens ([Recovery after a crash](03-databases.md#recovery-after-a-crash)) |
| `index_unfollowed` | warning | `index`; `at`, the log position of the change | a graph index met a change of a list it never held, as damaged pages would leave it, as recovery or a follower replayed the log. It is built again of its rows and holds its primary's graph again once a run of the whole graph comes, which a follower asks its primary for |
| `memory_limit` | info; warning if not read | `limit`, the bytes, `null` for none; `source`, `SETTING`, `CONTAINER`, `MEMORY`, `PROGRAM` or `NONE`; `budget`, `pool`, the bytes they are held to; `work`, `system_cache`, MEMORY.WORK_BYTES and STORAGE.SYSTEM_CACHE_BYTES; not read, `message` | the memory limit the database follows changed, or could not be read, told first as the server starts ([Following a memory limit](04-settings.md#following-a-memory-limit)) |
| `setting_changed` | info | `name`, `value`, `null` when set back to its default | the database's value of a setting is changed |
| `user_changed` | info | `name`, `dropped`, `true` or `false` | a user is made, given a password or dropped |
| `owner_changed` | info | `name` | the database is given an owner |
| `owner_kept` | info | `name`, the user `--owner` named, as given; `owner`, the owner kept | the server started with `--owner`, and the database had an owner, so nothing changed ([Users and Authentication](05-users.md#the-owner-as-the-server-starts)) |
| `role_passed_over` | warning | `user`, `role` | a session of `user` began with no role, as its default role `role` is granted to it or to PUBLIC no more, revoked or dropped since it was set ([Users and Authentication](05-users.md#default-role)) |
| `reconfigured` | info | `members`; `by`, the user who ran the statement, `null` of the host program's API | the members of the group of replicas keeping the database were changed, to `members`, by ALTER DATABASE REPLICATION MEMBERS on this node ([Replication](09-replication.md)), run by the owner or a holder of REPLICATION_ADMIN ([Managing replication without the owner](05-users.md#managing-replication-without-the-owner)) |
| `handed_over` | info | `member`; `by`, the user who ran the statement, `null` of the host program's API | this node, the primary, handed the group's primacy to `member` by ALTER DATABASE REPLICATION PRIMARY TO, and gave its view up ([Moving the primary](09-replication.md#moving-the-primary)) |
| `restored` | info | `range`; `backup`, the backup restored; `chosen`, why it was chosen; `records`, the records replayed; `last`, the last record's position; `timeline`, the timeline the range begins; `branch`, for a restore in place, the position restored to | a page node seeded `range` from a backup, as `turboreld --restore` reports a restore ([A range seeded from a backup](14-cluster.md#a-range-seeded-from-a-backup)), or restored `range` in place as of `branch`, its later records undone ([Restoring a range in place](14-cluster.md#restoring-a-range-in-place)) |
| `seed_settings_emptied` | info | `ranges`, the ranges seeded, as numbers | a page node emptied its seed settings, their seed done, or as it starts, the seed its record says it did ([A range seeded from a backup](14-cluster.md#a-range-seeded-from-a-backup)) |
| `drop_settings_emptied` | info | `ranges`, the ranges dropped, as numbers | a page node emptied its CLUSTER.DROP_RANGES, the drop done, or as it starts, the drop its record says it did ([Adding and dropping ranges](14-cluster.md#adding-and-dropping-ranges)) |
| `failed` | error for SQLCODE -914, -915, -916 and -922; warning for -913 and -918 | `sqlcode`, `sqlstate`, `message` | a failure an operator must know of: a table damaged (-914), an I/O error (-915), as a file not read, a log segment that could not be begun (told once until one is), a log segment that could not be synced (the database then takes no change until it is opened again), files left as the database closed, a file whose sync failed as it was to be closed ([Open files](03-databases.md#open-files)), a file nothing needs, as a spill file done with, that could not be removed; stored data corrupt (-916); a commit rolled back (-913); a commit in doubt, its commit record not synced (-922); memory or another resource refused (-918) |
| `slow_statement` | warning | `user`, `millis`, `statement` | a statement worked longer than DIAGNOSTICS.SLOW_STATEMENT_MS |
| `files_reopened` | warning | `reopened`, `limit` | more of the database's files were opened again in a minute, `reopened`, than FILES.MAX_OPEN, `limit`, lets be open; told at most once a minute ([Open files](03-databases.md#open-files)) |
| `listening` | info | `addresses`, an array of each address and socket | the server takes connections |
| `stopping` | info | `connections`, those it has | the server is told to stop |
| `stop_hurried` | warning | `sessions`, those whose statements were canceled | the server, stopping, went past SERVER.SHUTDOWN_TIMEOUT_MS or was told to stop again ([Signals](02-turboreld.md#signals)) |
| `archived_at_stop` | info | `through`, the last record's position archived, or null | a database stopping cleanly with ARCHIVE.MODE ON archived every durable record ([The archive of the log](10-backups.md#the-archive-of-the-log)) |
| `archive_behind` | warning | `through`, the last record's position archived, or null, `message` | a database stopping cleanly could not archive every durable record within its bound, and stopped with the archive behind |
| `accept_failed` | error | `failures`, since last told, `message` | the server could not take a connection, as when it has no file descriptor left; told at most once a minute |
| `tls_failed` | warning | `peer`, `message` | a client's TLS handshake failed, or did not end within SERVER.LOGIN_TIMEOUT_MS |
| `tls_reloaded` | info | `certificate`, the chain's file; `ca_digest`, the SHA-256 of the file of client authorities taken, or of the members' authorities for a replica's links, in hexadecimal, empty if none | the server, or a replica's links to the other members, took the TLS files again, on SIGHUP or a change of their settings ([TLS](06-network.md#tls), [Certificates of the members](09-replication.md#certificates-of-the-members)) |
| `tls_reload_failed` | warning | `message` | the server, or a replica's links, could not take the TLS files again, and keep those they had |
| `login_failed` | warning | `user`, `peer`, `mechanism`, `message` | a client was refused as the user it named, by the mechanism it asked for, or before any was asked: for a protocol version not served, a user name that is no identifier (then as written), or a mechanism not served; or for a database the server does not serve now, told to the default's sink with the name in `message`, not slowed nor counted against its address; never with its password |
| `login` | info | `user`, `peer`, `mechanism` | a client's authentication succeeded, as the user it logged in as, by the mechanism it used, told only while the node setting SERVER.LOGIN_EVENTS is ON, which it is not by default; never with its password |
| `replica` | info; warning if refused, down, dropping, slow, recovering, removed, superseded or waiting to serve; error if foreign or its log was lost | `change`: `view_changed` (`view`, `primary`), `serving` (`view`), `stopped`, `recovering`, `recovered` (`view`, `from`), `state_installed` (`position`), `state_refused` (`member`, `why`), `serve_waits` (`view`, `holds`, `op`), `transfer_refused` (`from`, `bytes`, `needs`, `sqlstate`), `seeded` (`backup`, `position`), `foreign` (`position`), `log_lost` (`ends`, `needs`), `epoch_entered` (`epoch`, `members`), `removed`, `owner_recovered`, `owner_recovery_superseded`, `taken_out` (`epoch`), `frame_refused` (`from`, `why`), `append_refused`, `connected` (`member`), `disconnected` (`member`, `why`), `sends_dropped` (`member`, `bound`, `dropped`), `slow_link` (`member`, `measured`, `ms`, `tick_ms`) or `connection_refused` (`peer`, `why`) | the database's replica changed ([Replication](09-replication.md)): it entered a view, serves as its primary or stopped; its log held no state, new or lost, so it recovers from the group before it takes part, and recovered, normal in `view` with the log of member `from`; it installed a state transfer of the primary's database, holding the log through `position`; a state transfer of `member`'s, or asked by it, was refused, `why` beginning `behind` as its records end before its log begins, `not whole` as the files fetched were not, or `before` as the records fetched end before its own log begins ([Replication](09-replication.md#the-log-kept)); as primary of `view` it waits to serve, its database holding the log through `holds` of the `op` it took over; a state transfer it fetches from member `from`, of `bytes`, was refused room by its STORAGE.MAX_BYTES with SQLSTATE 53100 and waits, a limit of `needs` admitting it, told as the fetch is first refused, at most once a minute after and at once after the limit is raised, and fetched again at once as the limit is raised ([The log kept](09-replication.md#the-log-kept)); its directory was seeded from `backup` and the archive, its database holding the log through `position`; it was refused, its database holding at `position` a change of another group's log, and serves nothing until the server is stopped; its log was lost, ending at `ends` before `needs`, the position before which the last checkpoint of its files needs every record, as when `log/` was removed, so it keeps its files as they are and serves nothing, not even reads, until it takes the group's state or whole log, and if no member holds the state its files are restored from a backup or its directory removed so it joins as a new member ([The log kept](09-replication.md#the-log-kept)); it entered an epoch, of `members`, or was removed from the group, serving nothing until the server is stopped; the owner recovery staged in its directory was logged by the group, or dropped as the owner's password was changed past the one it noted ([Recovering the owner's password](09-replication.md#recovering-the-owners-password)); it serves as a new group of one, taken out, in `epoch` ([Taking a member out as a group of one](09-replication.md#taking-a-member-out-as-a-group-of-one)); a frame was refused, or a record appended while it serves as no primary; its link to a member came up or went down, or dropped `dropped` frames that would pass its bound of `bound` bytes, told at most once a minute ([Replication](09-replication.md#what-the-links-hold)), or is slow for its ticks, its `round trip` or `handshake` taking `ms` past half of three ticks of REPLICATION.TICK_MS `tick_ms`, or an `unfinished handshake` running out after `ms` ([When the links are slower than the ticks](09-replication.md#when-the-links-are-slower-than-the-ticks)), or a connection to its listener was not taken |
| `connections_refused` | warning | `refused`, since last told, `limit` | connections were refused past SERVER.MAX_CONNECTIONS, `limit`; told at most once a minute ([Limits on connections](06-network.md#limits-on-connections)) |
| `connections_over_memory` | warning | `refused`, since last told, `charged`, `budget` | logins were refused as the budget of the database could not hold their connections' floors once the copies and the pool gave way, `charged` of `budget` bytes held by the connections; told at most once a minute ([Connections and memory](04-settings.md#connections-and-memory)) |
| `database_opened` | info | `name` | the server opened a database beside its default, or a program gave it one to serve |
| `database_closed` | info | `name` | the server closed a database it served beside its default, its connections ended |
| `database_failed` | error | `name`, `message` | a database the server serves beside its default could not be opened, its recovery failed among other causes, or a failure of its own closed it, as a host plug-in's failure that stopped its node; the server serves the others |
| `other` | as the event's | `debug`, the event as the server's program prints it | an event the program writing the log does not know, of a later database |

A `peer` is the client's address and port, or `local` for a Unix
socket.

The event log itself tells two events.

| Event | Level | Fields | When |
|---|---|---|---|
| `lines_dropped` | warning | `lines` | the lines waiting to be written were so many, the disk or the pipe slow, that `lines` more were dropped rather than hold up the statements that told them; written with the next line |
| `log_not_reopened` | error | `path`, `message` | the event log could not be opened again at `path`, after a rotation; its lines go on to the file it had |

## Levels

DIAGNOSTICS.LEVEL says the least level written. INFO, the default,
writes every event, WARNING writes warnings and errors, and ERROR writes
errors alone. The database's owner sets it on a running server.

```sql
SET DATABASE DIAGNOSTICS.LEVEL = 'WARNING';
```

```
OK
```

A change is told as `setting_changed` only if its level, info, is still
written.

## Rotating the event log

On Unix, SIGHUP opens the `--log` file again at its path, so a log
rotation moves the file away and then signals the server. The lines
told before the signal stay in the file moved. Those after go to a new
file, readable by the server's user alone. With logrotate, it is done
so.

```
/var/log/turborel/main.log {
    weekly
    rotate 8
    compress
    delaycompress
    postrotate
        kill -HUP $(pidof turboreld)
    endscript
}
```

Windows has no SIGHUP, so there the event log is rotated with the
server stopped. An event log written to standard error is rotated by
whatever reads it.

## Slow statements

DIAGNOSTICS.SLOW_STATEMENT_MS, in milliseconds, tells each statement
whose work takes as long or longer. Its default, 0, tells none.

```sql
SET DATABASE DIAGNOSTICS.SLOW_STATEMENT_MS = 50;
```

```
OK
```

A statement that takes 50 ms or longer is then told so in the log.

```
{"time":"2026-10-28T19:26:31.014Z","level":"warning","event":"slow_statement","user":"ANN","millis":2771,"statement":"SELECT COUNT(*) FROM N A, N B, N C"}
```

A statement's text is told as its session gave it, values written in it
included. But while anything of the database is encrypted, whether its
files, a table or its spill areas ([Encryption](07-encryption.md)), a slow
statement is told by who ran it and its time alone, `"statement":null`.
So no value meant for an encrypted table reaches the event log in the
clear.

## See also

- [Running the Server](02-turboreld.md#signals)
- [Databases](03-databases.md)
- [Monitoring](11-monitoring.md)
- [Appendix C: Settings](../appendix/c-settings.md)
