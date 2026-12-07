# Appendix C: Settings *(extension)*

[Contents](README.md)

This appendix lists each setting as INFORMATION_SCHEMA.SETTINGS lists
it ([Settings](../operator/04-settings.md)).

Every setting is the database's to set. Its owner sets it by
[SET DATABASE](../sql/statements/set-database.md), a holder of the role
OPERATOR sets the operator's settings so
([Running the database without the owner](../operator/05-users.md#running-the-database-without-the-owner)),
or `turboreld` sets it as it starts, by `--set NAME=VALUE` or a
[configuration file](../operator/02-turboreld.md#configuration-files). A
setting marked *session* may also be set by a session for itself, by
[SET](../sql/statements/set-setting.md). A setting that takes effect only
when the database is made is set only before it is made. Of a database
kept in memory, it is set only while the database holds no schema, no
table and no log.

The column *Takes effect* says when a change takes effect.

- At once, for the statements that begin after it.
- From the next transaction.
- From the next connection the server takes.
- At the next start, as the server next starts listening, or, for
  STORAGE.STORE and STORAGE.JOURNAL, as the database is next opened.
- Only when the database is made.

A setting taken at the next start shows the value it started with in the
column STARTED_VALUE of INFORMATION_SCHEMA.SETTINGS. Its IS_PENDING is
YES while the value set differs from it.

A setting that names an address, a path or a target shows its value,
its default and the value it started with to the owner, and to the role
that acts on what it names, alone. To every other user each is NULL
([Who sees what](../operator/11-monitoring.md#who-sees-what)).

A setting marked *node* is the node's alone
([Replication](../operator/09-replication.md)). Its value is never logged
or kept with the database, which other nodes may share. It is given as
the node starts, by `--set`, a configuration file, or the program before
it opens the database, and it lasts while the node runs. A member of a
replica group sets it so whether it is the primary or a backup, and keeps
it as its role changes and as it fetches the primary's database. SET DATABASE
changes such a setting for the running database alone, and
INFORMATION_SCHEMA.SETTINGS shows its value with VALUE_SOURCE NODE. A
plug-in may declare a setting of its own to be a node's.

Of the database's settings, PLUGINS.DIRECTORIES, PLUGINS.TRUSTED_KEYS,
PLUGINS.REQUIRE_SIGNED and PLUGINS.HOST are the node's. They bound what
the node runs, so only its operator sets them, and SQL never does. So
are DATABASE.HOLD and DATABASE.HOLD_MESSAGE, the operator's hold on the
database, which its owner cannot lift
([Databases](../operator/03-databases.md#a-hold-on-a-database)), and
BACKUP.TARGETS, the targets backups may name, which its owner cannot
widen ([Backups](../operator/10-backups.md#where-backups-may-go)), and
USERS.PINNED, the users whose sign-in and protection no statement
changes, which its owner cannot lift
([Users](../operator/05-users.md#pinned-users)). Of the
server's settings, those of REPLICATION marked *node* are the node's,
SERVER.LOGIN_EVENTS, which logins the node tells of
([Diagnostics](../operator/08-diagnostics.md)), and those of where and
how the server takes its connections, its host, port and socket, its
TLS and the files TLS reads, keepalive and compression. A node takes none of these from the
log or an image, though a database an older build kept may hold one
there ([Settings](../operator/04-settings.md#scopes)).

## The database's settings

| Setting | Default | Values | Takes effect | |
|---|---|---|---|---|
| ARCHIVE.MODE | OFF | ONE OF ON, OFF | at once |  |
| ARCHIVE.RETENTION_SECONDS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| ARCHIVE.SEGMENT_BYTES | 16777216 | INTEGER FROM 1 TO 9223372036854775807 | at once |  |
| ARCHIVE.TARGET | (empty) | TEXT OF AT MOST 4096 CHARACTERS | at once |  |
| ARCHIVE.TIMELINE | 1 | INTEGER FROM 1 TO 4294967295 | at once |  |
| ARCHIVE.TIMEOUT_MS | 60000 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| BACKUP.COMPRESSION | OFF | ONE OF ON, OFF | at once |  |
| BACKUP.TARGETS | (empty) | TEXT OF AT MOST 65536 CHARACTERS | at once | *node* |
| CATALOG.COMPACT_AFTER_IMAGES | 64 | INTEGER FROM 1 TO 1000000 | at once |  |
| CATALOG.NAME | TURBOREL | AN IDENTIFIER | at once |  |
| CHECKPOINT.AFTER_BYTES | 1073741824 | INTEGER FROM 1 TO 9223372036854775807 | at once |  |
| CHECKPOINT.AFTER_CHANGES | 4000000 | INTEGER FROM 1 TO 9223372036854775807 | at once |  |
| CHECKPOINT.AFTER_MS | 120000 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| CHECKPOINT.OVERDUE_FACTOR | 4 | INTEGER FROM 1 TO 1000000 | at once |  |
| CLUSTER.BATCH_BYTES | 1048576 | INTEGER FROM 1 TO 9223372036854775807 | at once | *session* |
| CLUSTER.BATCH_CHANGES | 16384 | INTEGER FROM 1 TO 9223372036854775807 | at once | *session* |
| COLUMNSTORE.HEADER_CACHE_BYTES | -1 | INTEGER FROM -1 TO 9223372036854775807 | at once |  |
| DATABASE.HOLD | OFF | ONE OF OFF, READ_ONLY, REFUSED | at once | *node* |
| DATABASE.HOLD_MESSAGE | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| DATABASE.READ_ONLY | OFF | ONE OF ON, OFF | at once |  |
| DEBUGGER.PAUSE_TIMEOUT_MS | 300000 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| DIAGNOSTICS.LEVEL | INFO | ONE OF ERROR, WARNING, INFO | at once |  |
| DIAGNOSTICS.SLOW_STATEMENT_MS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| EXECUTOR.BATCHES | ON | ONE OF ON, OFF | at once | *session* |
| EXECUTOR.COMPILED_PROCEDURES | ON | ONE OF ON, OFF | at once | *session* |
| EXECUTOR.DECORRELATE_AFTER_RUNS | 8 | INTEGER FROM 0 TO 1000000 | at once |  |
| EXECUTOR.DEGREE | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.DENSE_JOINS | ON | ONE OF ON, OFF | at once | *session* |
| EXECUTOR.GRAPH_THREADS | 1 | INTEGER FROM 1 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.KEEP_SUBQUERY_PLANS | ON | ONE OF ON, OFF | at once | *session* |
| EXECUTOR.KERNELS | (empty) | TEXT OF AT MOST 64 CHARACTERS | at once | *session* |
| EXECUTOR.MAX_ITERATIONS | 1000000 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.MORSEL_ROWS | 16384 | INTEGER FROM 1 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.PARALLEL_MIN_ROWS | 65536 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.POINT_OPERATIONS | ON | ONE OF ON, OFF | at once | *session* |
| EXECUTOR.RUNTIME_FILTERS | ON | ONE OF ON, OFF | at once | *session* |
| EXECUTOR.SPREAD_MEMBERS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.SPREAD_MORSEL_COST | 700 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.SPREAD_WORKERS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| EXECUTOR.WORKERS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| FILES.MAX_OPEN | 512 | INTEGER FROM 0 TO 4294967295 | at once |  |
| GQL.GRAPH | (empty) | TEXT OF AT MOST 257 CHARACTERS | at once | *session* |
| GRAPH.DETERMINISTIC_PATHS | OFF | ONE OF ON, OFF | at once | *session* |
| GRAPH.MAX_PATHS_PER_PARTITION | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| GRAPH.MAX_PATH_LENGTH | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| GRAPH.MAX_SEARCH_STATES | 10000000 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| GRAPH.ON_LIMIT | ERROR | ONE OF ERROR, TRUNCATE | at once | *session* |
| GRAPH.PARALLEL_MIN_STATES | 16384 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| JOBS.POLICY | AUTOMATIC | ONE OF AUTOMATIC, MANUAL, PAUSED | at once |  |
| LOCKS.TIMEOUT_MS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| LOCKS.WAIT | OFF | ONE OF ON, OFF | from the next transaction | *session* |
| LOG.COMMIT_SYNC | ON | ONE OF ON, OFF | at once | *session* |
| LOG.DURABILITY | DATA | ONE OF NONE, DATA, FULL | at once |  |
| LOG.SEGMENT_BYTES | 67108864 | INTEGER FROM 4096 TO 2147483648 | when the database is made |  |
| LOG.SYNC_AFTER_MS | 1000 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| MEMORY.BUDGET_BYTES | 1073741824 | INTEGER FROM 1048576 TO 9223372036854775807 | at once |  |
| MEMORY.LIMIT_BYTES | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *node* |
| MEMORY.WORK_BYTES | 268435456 | INTEGER FROM 65536 TO 9223372036854775807 | at once | *session* |
| OPTIMIZER.COMPUTE_AFTER_FETCH_FIRST | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.COMPUTE_KEYS_AFTER_GROUPING | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.CONSTANT_FOLDING | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.COUNT_ROWS_OF_VALUES | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.DISTINCT_AGGREGATES | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.ELIMINATE_JOINS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.EXTREMES_BY_ORDER | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.FACTOR_DISJUNCTIONS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.FETCH_DEPENDENTS_LATE | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.GROUP_BEFORE_OUTER_JOIN | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.HOIST_SORT_KEYS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.INLINE_FUNCTIONS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.MARK_JOINS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.MAX_PASSES | 64 | INTEGER FROM 1 TO 1000000 | at once |  |
| OPTIMIZER.MERGE_FILTERS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PREDICATE_TRANSITIVITY | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_FILTER_INTO_OUTER_JOIN | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_FILTER_INTO_PRODUCT | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_FILTER_THROUGH_DISTINCT | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_FILTER_THROUGH_PROJECT | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_FILTER_THROUGH_SET_OPERATION | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_FILTER_THROUGH_WINDOW | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_HAVING_INTO_WHERE | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.PUSH_LIMIT_THROUGH_UNION | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.REDUCE_GROUPING_KEYS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.REMOVE_REDUNDANT_DISTINCT | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.SEMI_JOINS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.SEMI_REDUCTION | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.SHARE_SHIFTED_SUMS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.SIMPLIFY_CONDITIONS | ON | ONE OF ON, OFF | at once | *session* |
| OPTIMIZER.UNNEST_SUBQUERIES | ON | ONE OF ON, OFF | at once | *session* |
| PLANNER.DP_BUDGET | 10000 | INTEGER FROM 1 TO 1000000 | at once | *session* |
| PLANNER.EQUAL_SELECTIVITY | 1E-2 | NUMBER FROM 0E0 TO 1E0 | at once |  |
| PLANNER.ESTIMATE_MARGIN | 8E0 | NUMBER FROM 1E0 TO 1E6 | at once | *session* |
| PLANNER.INDEX_DESCENT_COST | 6E0 | NUMBER FROM 0E0 TO 1.7976931348623157E308 | at once |  |
| PLANNER.JOIN_ENUMERATION | ADAPTIVE | ONE OF ADAPTIVE, GREEDY | at once | *session* |
| PLANNER.LINEARIZED_RELATIONS | 100 | INTEGER FROM 2 TO 128 | at once | *session* |
| PLANNER.NULL_FRACTION | 1E-2 | NUMBER FROM 0E0 TO 1E0 | at once |  |
| PLANNER.PREDICATE_TRANSFER | ON | ONE OF ON, OFF | at once | *session* |
| PLANNER.RANGE_JOINS | ON | ONE OF ON, OFF | at once | *session* |
| PLANNER.RANGE_SELECTIVITY | 3.333333333333333E-1 | NUMBER FROM 0E0 TO 1E0 | at once |  |
| PLANNER.REORDER_GAIN | 9E-1 | NUMBER FROM 0E0 TO 9.99E-1 | at once |  |
| PLANNER.SORT_COMPARE_COST | 1E-1 | NUMBER FROM 0E0 TO 1.7976931348623157E308 | at once |  |
| PLANNER.STREAMED_GROUPING | ON | ONE OF ON, OFF | at once | *session* |
| PLUGINS.CALL_TIMEOUT_MS | 30000 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| PLUGINS.CANCEL_GRACE_MS | 1000 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| PLUGINS.DIRECTORIES | (empty) | TEXT OF AT MOST 65536 CHARACTERS | at once | *node* |
| PLUGINS.HOST | (empty) | TEXT OF AT MOST 65536 CHARACTERS | at the next start | *node* |
| PLUGINS.MAX_CALL_BYTES | 67108864 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| PLUGINS.MAX_MESSAGE_BYTES | 16777216 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| PLUGINS.MEMORY_BYTES | 268435456 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| PLUGINS.PROCESSES | 4 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| PLUGINS.REQUIRE_SIGNED | OFF | ONE OF ON, OFF | at once | *node* |
| PLUGINS.TRUSTED_KEYS | (empty) | TEXT OF AT MOST 65536 CHARACTERS | at once | *node* |
| SESSION.COMMIT_AT_END | ON | ONE OF ON, OFF | at once | *session* |
| SESSION.LANGUAGE | SQL | ONE OF SQL, GQL | at once | *session* |
| SESSION.TIME_ZONE | +00:00 | A TIME ZONE DISPLACEMENT FROM -12:59 TO +14:00 | at once | *session* |
| SPILL.BATCH_BYTES | 16384 | INTEGER FROM 4096 TO 1048576 | at once | *session* |
| SPILL.ENCODINGS | (empty) | ENCODINGS, BY COMMAS | at once |  |
| SPILL.PARTITIONS | 64 | INTEGER FROM 2 TO 4096 | at once | *session* |
| SPILL.PARTITION_DEPTH | 8 | INTEGER FROM 0 TO 64 | at once | *session* |
| SQL.FUNCTION_CALLS | ON | ONE OF ON, OFF | at once | *session* |
| STATEMENT.TIMEOUT_MS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| STATEMENTS.KEPT | 1000 | INTEGER FROM 0 TO 4294967295 | at once |  |
| STATEMENT_LOG.RETAIN_BYTES | 16777216 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| STATEMENT_LOG.RETAIN_DAYS | 30 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| STORAGE.CACHE_BYTES | 134217728 | INTEGER FROM 65536 TO 9223372036854775807 | at once |  |
| STORAGE.CHECKSUM | XXH3_64 | A HASH FUNCTION | when the database is made |  |
| STORAGE.CHECKSUM_KEY | (empty) | TEXT OF AT MOST 64 CHARACTERS | at once |  |
| STORAGE.ENCODINGS | (empty) | ENCODINGS, BY COMMAS | at once |  |
| STORAGE.FENCE_CHECK_MS | 1000 | INTEGER FROM 1 TO 9223372036854775807 | at once |  |
| STORAGE.JOURNAL | (empty) | TEXT OF AT MOST 4096 CHARACTERS | at the next start |  |
| STORAGE.JOURNAL_BYTES | 67108864 | INTEGER FROM 65536 TO 9223372036854775807 | at once |  |
| STORAGE.JOURNAL_FLUSH_MS | 1000 | INTEGER FROM 1 TO 9223372036854775807 | at once |  |
| STORAGE.MAX_BYTES | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *node* |
| STORAGE.PAGE_BYTES | 8192 | INTEGER FROM 4096 TO 65536 | when the database is made |  |
| STORAGE.POOL_BYTES | 134217728 | INTEGER FROM 65536 TO 9223372036854775807 | at once |  |
| STORAGE.READ_AHEAD_PAGES | 32 | INTEGER FROM 0 TO 4294967295 | at once |  |
| STORAGE.REKEY_BYTES_PER_SECOND | 8388608 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| STORAGE.RETAIN_SECONDS | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| STORAGE.STORE | (empty) | TEXT OF AT MOST 4096 CHARACTERS | at the next start |  |
| STORAGE.SYSTEM_CACHE_BYTES | 4294967296 | INTEGER FROM 0 TO 9223372036854775807 | at once |  |
| TABLES.ENGINE | rowstore | A STORAGE ENGINE | at once |  |
| TABLES.UNIQUE_INDEX_METHOD | btree | AN INDEX METHOD | at once |  |
| TRANSACTION.ESCROW | ON | ONE OF ON, OFF | at once | *session* |
| TRANSACTION.ISOLATION | READ COMMITTED | ONE OF READ UNCOMMITTED, READ COMMITTED, REPEATABLE READ, SERIALIZABLE | from the next transaction | *session* |
| TRANSACTION.STRICT | ON | ONE OF ON, OFF | from the next transaction |  |
| USERS.PINNED | (empty) | TEXT OF AT MOST 65536 CHARACTERS | at once | *node* |
| VECTOR.APPROX_DEFAULT | OFF | ONE OF ON, OFF | at once | *session* |
| VECTOR.APPROX_FALLBACK | ON | ONE OF ON, OFF | at once | *session* |
| VECTOR.BEAM_WIDTH | 0 | INTEGER FROM 0 TO 16 | at once | *session* |
| VECTOR.BUILD_MEMORY_BYTES | 268435456 | INTEGER FROM 65536 TO 9223372036854775807 | at once |  |
| VECTOR.SEARCH_LIST | 0 | INTEGER FROM 0 TO 10000 | at once | *session* |
| XQUERY.STATIC_TYPING | OFF | ONE OF ON, OFF | at once | *session* |

Each is described in a sentence.

- ARCHIVE.MODE. Whether the log's records are archived to ARCHIVE.TARGET as they are made durable, for recovery to a point in time, ON, or not, OFF. While ON, a checkpoint keeps every record not yet archived.
- ARCHIVE.RETENTION_SECONDS. The seconds an archived segment is kept. Zero means for ever. An older one is removed once the newest backup no longer needs its records.
- ARCHIVE.SEGMENT_BYTES. The bytes of records gathered before they are archived as one segment.
- ARCHIVE.TARGET. Where the log is archived, a directory's path or a location of a target provider's scheme, as scheme:rest; none if empty.
- ARCHIVE.TIMELINE. The timeline the database's archived records are kept under, 1 for a database never restored and a new one for each restore or copy, set by the restore or copy so it never writes over the archive of the database it was made from. SET DATABASE may not set it.
- ARCHIVE.TIMEOUT_MS. The most milliseconds a durable record waits to be archived, whatever ARCHIVE.SEGMENT_BYTES says. Zero archives every record as soon as the archiver runs. A clean stop archives every record still waiting, and waits for a target out of reach no longer than this.
- BACKUP.COMPRESSION. Whether backups and archived segments pass through the LZ4 encoding, which must be registered, before the database's own encodings, ON, or not, OFF.
- BACKUP.TARGETS. The locations, or prefixes of locations, separated by ';', that BACKUP DATABASE and RESCAN BACKUP TARGET may name, a directory's path or dir:PATH, or scheme:rest. Any other is refused with SQLSTATE 42T02 before anything is written, as is SET DATABASE of an ARCHIVE.TARGET not listed. ARCHIVE.TARGET is always allowed, and empty allows every location. It holds the owner too, is given by --set or the configuration file, never by SQL, and SIGHUP takes it again from the file.
- CATALOG.COMPACT_AFTER_IMAGES. The images the catalog file holds after which the next is written, alone, to the other file.
- CATALOG.NAME. The name of the catalog the schemata are in, as the Information Schema gives it [ISO/IEC 9075:1992 §21.2.2].
- CHECKPOINT.AFTER_BYTES. The bytes written to the data file's side file, each page once however often it was written, or to the log since the last checkpoint, after which the end of a transaction asks for a checkpoint, which the checkpoint job then takes on its own thread. Under STORAGE.MAX_BYTES one is asked for sooner, once the log and the side files are as much as the room the limit still leaves free.
- CHECKPOINT.AFTER_CHANGES. The row changes logged after which the end of a transaction asks for a checkpoint, which the checkpoint job then takes on its own thread. Under STORAGE.MAX_BYTES one is asked for sooner, once the log and the side files are as much as the room the limit still leaves free.
- CHECKPOINT.AFTER_MS. The milliseconds since the last checkpoint ended, or since the first transaction after the database opened, after which a checkpoint is asked for if anything was logged since, by the end of a transaction or by the checkpoint job looking again on its own as the time comes, which the job then takes on its own thread. A database that logs nothing takes none. Zero takes none by time.
- CHECKPOINT.OVERDUE_FACTOR. How many times CHECKPOINT.AFTER_CHANGES or CHECKPOINT.AFTER_BYTES the log, or the data file's side file, grows to with no checkpoint giving it up before the diagnostics are told that checkpoints are overdue.
- CLUSTER.BATCH_BYTES. The most octets of rows a transaction sends another range in one message, of the changes it writes there or the keys its joins probe there; a batch ends at this or CLUSTER.BATCH_CHANGES, whichever comes first, and at its statement's end. The default keeps a link between hosts of one data center busy; a link of a longer round trip or more bandwidth wants more, its bandwidth times its round trip times nine.
- CLUSTER.BATCH_CHANGES. The most changes, or keys probed, a transaction sends another range in one message; a batch ends at this or CLUSTER.BATCH_BYTES, whichever comes first. The default holds as many narrow rows as CLUSTER.BATCH_BYTES holds octets of them.
- COLUMNSTORE.HEADER_CACHE_BYTES. The bytes of the headers of frozen row groups the column store holds in memory at most, of its tables together, reserved of MEMORY.BUDGET_BYTES as they are held. Zero means none, each read as it is needed, and -1 means as many as MEMORY.BUDGET_BYTES has room for, given back first when other work needs the memory.
- DATABASE.HOLD. The node operator's hold on the database. READ_ONLY refuses every change with SQLSTATE 25006 whatever DATABASE.READ_ONLY says. REFUSED does that too, and refuses each client's login and ends each session at its next request with SQLSTATE 08T01, not to be retried, but a user's granted BACKUP. OFF holds nothing. It is given by --set or the configuration file, never by SQL, holds at once, and SIGHUP takes it again from the file.
- DATABASE.HOLD_MESSAGE. What a client refused by DATABASE.HOLD REFUSED is told, as the operator wrote it, as why and what to do. Empty tells that the database is held. It is set before DATABASE.HOLD, as the program starts and on SIGHUP, and a program setting both sets it first too, so no client is refused without it.
- DATABASE.READ_ONLY. Whether the database refuses every change of its data, its definitions, its users and its sequences, with SQLSTATE 25006, ON, while it serves reads, its settings are set and its checkpoints and maintenance go on; or takes them, OFF. The owner sets it, and a holder of OPERATOR. It is logged and kept, so it holds across a restart and on every member of a group of replicas, and each session sees SERVER_READ_ONLY YES while it is ON.
- DEBUGGER.PAUSE_TIMEOUT_MS. The milliseconds a session paused by a debugger waits for the debugger to tell it to go on, after which it goes on by itself to its next breakpoint and the debugger is told it timed out, so no lock it holds is held for ever. Zero means it goes on at once. It counts only a pause, so a breakpoint whose condition is not true, which pauses nothing, is never timed.
- DIAGNOSTICS.LEVEL. The least level of the events told to the diagnostics. ERROR tells those alone, WARNING warnings too, and INFO every event.
- DIAGNOSTICS.SLOW_STATEMENT_MS. The milliseconds of work after which a statement is told to the diagnostics as slow. Zero means none.
- EXECUTOR.BATCHES. Whether a query reads its tables a batch of rows at a time where it can, ON, or a row at a time throughout, OFF, as to compare the two.
- EXECUTOR.COMPILED_PROCEDURES. Whether the body of an SQL-invoked procedure a CALL invokes runs as the program it is compiled to as it is first called, its point reads and point changes straight on their tables, ON, or statement by statement through the general path, OFF, as to compare the two. Its results, errors, warnings and diagnostics are the same either way.
- EXECUTOR.DECORRELATE_AFTER_RUNS. The runs of a correlated subquery, for as many sets of values, after which it is run once for all of them.
- EXECUTOR.DEGREE. The most threads a statement's query runs on at once, its own among them. Zero, the default, means as many as the workers, and 1 means its own thread alone. With 1, members of its replica group may still read some of a part's morsels if EXECUTOR.SPREAD_MEMBERS asks them, so a statement reads serially at 1 only while that setting is 0. Its rows are the same either way. It bounds an index's build the same way, which makes an index of the same entries on any number of threads.
- EXECUTOR.DENSE_JOINS. Whether a hash join whose one key is of whole numbers dense in their span, at most four times as wide as its built rows, finds a probe's rows at its key's place in the span, no hash made, ON, or hashes every key, OFF, as to compare the two. Its rows are the same either way.
- EXECUTOR.GRAPH_THREADS. The threads a graph algorithm of GRAPH_ALGO, or a GRAPH_TABLE's search from many starts, runs on at once, the statement's own among them; its results are the same on any number.
- EXECUTOR.KEEP_SUBQUERY_PLANS. Whether a correlated subquery, once its first runs show the values of its outer references choose no other plan, keeps its plan made with them as parameters and fills it at each later run, ON, or plans it at each run with its values, OFF, as to compare the two. Its rows are the same either way.
- EXECUTOR.KERNELS. The kernels a statement's batches run on in the executor (filters, groupings, sorts). PORTABLE runs the built-in ones, as to diagnose others, and an empty value, the default, or the registered set's name runs the set registered, such as SIMD. A column store table decodes and judges its scans on the set registered, which it takes as it opens; the setting does not change it.
- EXECUTOR.MAX_ITERATIONS. The most iterations a recursive query of WITH RECURSIVE takes, each evaluating its recursive elements once more, before it is refused (SQLCODE -918) as never reaching its fixpoint. Zero means no limit.
- EXECUTOR.MORSEL_ROWS. The rows of a table, about, that a worker of a parallel query or of an index's build reads at a time, a morsel.
- EXECUTOR.PARALLEL_MIN_ROWS. The least rows a table a query reads holds, as the planner estimates, for the query to read it on workers; a smaller one is read by the statement's own thread alone. An index's build of a table of fewer rows than this is made by one thread. A nearest read an index searches in rounds is read on workers only where spreading it gains, whatever its table's rows. 0 for any table and any such read.
- EXECUTOR.POINT_OPERATIONS. Whether a kept query, UPDATE or DELETE, or a correlated subquery, whose plan is one probe of a whole unique key reads its row straight from the table, and a kept query whose plan is one range of an index reads its rows where the plan is kept, ON, or through the executor's operators, OFF, as to compare the two. Its rows, errors and diagnostics are the same either way.
- EXECUTOR.RUNTIME_FILTERS. Whether a hash join, once it has built its right operand, tells the scan of its left operand the least and greatest of its keys and filters the rows read by a Bloom filter of them, and a probe of a table built by many threads past a thread's share of the cache asks that filter first, ON, or not, OFF, as to compare the two. Its rows are the same either way.
- EXECUTOR.SPREAD_MEMBERS. The most other members of its replica group a query's parallel part runs some of its morsels on, each member that has applied the log through the statement's snapshot. Zero, the default, runs every part on its own node alone. The planner spreads a part over fewer when its rows would cost more to send than to read. A node of one thread, EXECUTOR.DEGREE of 1 among them, still spreads a part its members are worth, so leave this at 0 to read serially. Its rows are the same either way.
- EXECUTOR.SPREAD_MORSEL_COST. What each morsel a member gives back costs this member in the round trips of its link, in rows read, and a part's opening on its members as many as twenty morsels. The planner spreads a part only where the rows it reads outweigh its rows given back and these. The default is that of links between hosts of one network, and zero counts none, as of links that cost nothing. Its rows are the same either way.
- EXECUTOR.SPREAD_WORKERS. The threads each member is asked to give a part spread to it, no more than its own EXECUTOR.WORKERS. Zero, the default, means as many as each member stated as its link opened, its own EXECUTOR.WORKERS then, or as many as the part runs on here of a member that stated none. The last member a part takes may be asked for fewer, as many as its morsels are still worth sending.
- EXECUTOR.WORKERS. The executor's workers, threads shared by every statement of the database that runs in parallel. Zero, the default, means as many as the system says it runs at once.
- FILES.MAX_OPEN. The most files of the database open at once. Zero means no limit. Past it the one used least recently is closed (one with writes not yet synced last, and synced first), and opened again as it is next used.
- GQL.GRAPH. The property graph a GQL statement reads when it names none, as SESSION SET GRAPH sets it, named in the default schema if unqualified; empty for none.
- GRAPH.DETERMINISTIC_PATHS. Whether a GRAPH_TABLE's selectors that keep some of equal paths, as ANY and ANY SHORTEST, keep the same ones each run, ON, ordered by the elements' identities; or any, OFF.
- GRAPH.MAX_PATHS_PER_PARTITION. The most paths a GRAPH_TABLE's search finds between one start and one end. Zero means no limit. Reaching it does as GRAPH.ON_LIMIT says.
- GRAPH.MAX_PATH_LENGTH. The most edges of a path a GRAPH_TABLE's search follows. Zero means no limit. Reaching it does as GRAPH.ON_LIMIT says.
- GRAPH.MAX_SEARCH_STATES. The most states a GRAPH_TABLE's search makes, each a vertex reached at a place of its pattern. Zero means no limit. Reaching it does as GRAPH.ON_LIMIT says.
- GRAPH.ON_LIMIT. What a GRAPH_TABLE's search does on reaching a limit. It fails, SQLSTATE 54061, by ERROR, or ends with the paths found, warning 01W61, by TRUNCATE.
- GRAPH.PARALLEL_MIN_STATES. The least states, estimated from the graph's size, a GRAPH_TABLE's search makes for it to run on the workers EXECUTOR.GRAPH_THREADS allows; a smaller one runs on the statement's thread alone. Zero means any search. Its results are the same either way.
- JOBS.POLICY. How the database's background work, its checkpoints, maintenance, syncs of the log (LOG.SYNC_AFTER_MS), read-ahead (STORAGE.READ_AHEAD_PAGES), the writing of its files again in new formats (STORAGE.REKEY_BYTES_PER_SECOND) and the archiving of its log (ARCHIVE.MODE), runs. AUTOMATIC runs it on threads of its own as it comes due, MANUAL only when the program asks, and PAUSED not until this changes.
- LOCKS.TIMEOUT_MS. The milliseconds a statement waits for a lock or a row, under LOCKS.WAIT ON, before it is refused (SQLCODE -911). Zero means no limit.
- LOCKS.WAIT. ON waits for a lock, or a row, another transaction holds until it ends; OFF refuses the statement at once. ON in a database a server serves.
- LOG.COMMIT_SYNC. Whether a commit waits until its commit record is synced to the log, ON; or returns once the record is in the log's buffer, OFF. The transaction is then seen by others at once, and lost if the system fails before the log is next synced, by a commit of ON, a definition, a checkpoint, the database closing, or LOG.SYNC_AFTER_MS passing, or if the database's process fails before the buffer is written, within a second.
- LOG.DURABILITY. How durable a sync of the log makes what it holds. NONE never syncs it, so a failure of the system may lose any commit, and TRANSACTION.STRICT takes the log as not durable. DATA puts its data on the device with what reading it back needs, and FULL all of its files' metadata too. A change holds from the log's next sync, which after NONE makes every record before it durable too, and each segment of the log begun after is made as it says; a log plug-in takes it as far as it can.
- LOG.SEGMENT_BYTES. The bytes after which a segment of the log is ended and the next begun.
- LOG.SYNC_AFTER_MS. The milliseconds after a commit of LOG.COMMIT_SYNC OFF within which the log is synced, by a job of its own if nothing else syncs it first. Zero means none, the commit then synced only by the log's next sync for another reason.
- MEMORY.BUDGET_BYTES. The bytes the database's buffer pools, work areas and caches may reserve in all, with the files of a database kept in memory, its pages, temporary tables and spills; lowering it takes back none they hold.
- MEMORY.LIMIT_BYTES. The bytes the process may hold; zero follows the limit the program reads, as a server reads the least of its container's and its machine's memory, or none. As it changes the defaults of MEMORY.BUDGET_BYTES become three quarters of it, STORAGE.POOL_BYTES a third of that, STORAGE.CACHE_BYTES a sixth, MEMORY.WORK_BYTES a sixteenth up to 256 MiB and STORAGE.SYSTEM_CACHE_BYTES the rest, and a value set is held to that budget, and to half of it for the pool and the cache. A change holds at once.
- MEMORY.WORK_BYTES. The most a sort, hash join, grouping, DISTINCT, EXCEPT, INTERSECT or window holds before it spills. As it starts, it holds half of what is free of the grants' share, half of what the buffer pools leave of MEMORY.BUDGET_BYTES, reserved, but 4 MiB unreserved where that is less, and itself below 4 MiB. The lesser of it and 4 MiB bounds a cursor's rows read ahead or kept to scroll, the rows a change keeps for its checks and referential actions, and a session's temporary tables' pages, the rest spilled.
- OPTIMIZER.MAX_PASSES. The most passes the optimizer makes over a plan.
- PLANNER.DP_BUDGET. The connected subsets of a query's joined tables up to which ADAPTIVE join ordering finds the cheapest plan exactly. Past it the search is linearized, and parts of a greedy plan are planned again by dynamic programming until this many table entries are made.
- PLANNER.EQUAL_SELECTIVITY. The fraction of rows an equality keeps when the statistics do not tell.
- PLANNER.ESTIMATE_MARGIN. How many times its estimated rows the planner takes a join's operand to give at worst, at most the bound its statistics prove, as it weighs probing an index for each of them against hashing. It takes the method whose cost is nearest the cheapest at both. A key's range priced as a scan is read for it where it is estimated at fewer rows than the scan and than the table's rows over this. A grouping whose keys an ORDER BY asks is sorted first or hashed by the same rule. 1 trusts the estimate alone.
- PLANNER.INDEX_DESCENT_COST. The cost of one level of an index descent, its page held by the buffer pool, a row read in sequence costing 1.
- PLANNER.JOIN_ENUMERATION. How the joins of a query are ordered. ADAPTIVE orders them by dynamic programming over bushy plans, outer joins among them, linearized or guided greedily as the query grows, and GREEDY orders them left-deep, each next join the cheapest, as to compare the two.
- PLANNER.LINEARIZED_RELATIONS. The most tables ADAPTIVE join ordering plans whole by linearized dynamic programming when exact search is past its budget, and the size of the parts of a greedy plan it plans again so for larger queries.
- PLANNER.NULL_FRACTION. The fraction of a column's values taken to be null when the statistics do not tell.
- PLANNER.PREDICATE_TRANSFER. Whether a chain of inner hash joins and LEFT joins may first read its tables in turn, each filtered by Bloom filters of the join keys of the tables read before it, from the smaller tables to the largest and back, so a selective condition on any table shrinks the others before they are joined. OFF joins them as planned, as to compare the two.
- PLANNER.RANGE_JOINS. Whether a join whose condition compares a value of each table by <, <=, > or >=, a band or an overlap of periods among them, may sort one table and have each row of the other search it, rather than judge every pair. OFF plans such joins as nested loops, as to compare the two.
- PLANNER.RANGE_SELECTIVITY. The fraction of rows an order comparison, a pattern or a subquery keeps when the statistics do not tell.
- PLANNER.REORDER_GAIN. A join order is taken over the FROM clause's if its estimated cost is less than this fraction of that order's.
- PLANNER.SORT_COMPARE_COST. The cost of one comparison of a sort, a row read in sequence costing 1.
- PLANNER.STREAMED_GROUPING. Whether a grouping or DISTINCT whose rows come in the order of its keys, or cost less sorted, is made a group at a time as its rows come, with nothing held, ON, or always by a table of its groups, OFF, as to compare the two.
- PLUGINS.CALL_TIMEOUT_MS. The milliseconds a call of a plug-in may take before its process is stopped and the call fails with SQLSTATE 38T02. Zero means no limit. A program starting has as long to answer HELLO, but never less than two minutes.
- PLUGINS.CANCEL_GRACE_MS. The milliseconds a plug-in has to answer a canceled call before its process is stopped.
- PLUGINS.DIRECTORIES. The directories an extension's plug-in may be in, separated by ';', each holding any directory below it. Empty, as it is until the host sets it, means none. The host sets it as the database opens; SQL may not.
- PLUGINS.HOST. The host plug-ins the node starts before the database opens, each name=directory, its program's SHA-256 digest pinned by @digest after the directory, separated by ';'. Empty, as it is until the host sets it, means none. The host sets it; SQL may not.
- PLUGINS.MAX_CALL_BYTES. The most bytes a plug-in sends in answer to one call, all its messages together; more stops its process, and the call fails with SQLSTATE 38T04.
- PLUGINS.MAX_MESSAGE_BYTES. The most bytes of one message a plug-in sends; a longer one stops its process, and the call fails with SQLSTATE 38T04.
- PLUGINS.MEMORY_BYTES. The memory a plug-in is told it may use, in its HELLO; a program that uses more is the operator's to stop, as the database makes no calls of the operating system to cap it.
- PLUGINS.PROCESSES. The most processes of one extension running at once; a call waits for one to be free. 0 is taken as 1.
- PLUGINS.REQUIRE_SIGNED. Whether a package must be signed by a key of PLUGINS.TRUSTED_KEYS to be installed or loaded, ON, or may be unsigned, OFF. The host sets it; SQL may not.
- PLUGINS.TRUSTED_KEYS. The Ed25519 public keys whose signatures on a package are trusted, each 64 hexadecimal digits, separated by ';', or '@' and a file of one a line. The host sets it; SQL may not.
- SESSION.COMMIT_AT_END. Whether a transaction open when its session ends is committed, ON, or rolled back, OFF; one that a conflict (TB911) or a rollback (class 40) failed a statement of is rolled back either way [X3.135-1986 §7.1 GR2, ISO/IEC 9075:1992 §20.1 GR2a].
- SESSION.LANGUAGE. The language a session's direct statements are read in, SQL or GQL; in GQL each statement but SET is a GQL request.
- SESSION.TIME_ZONE. The time zone displacement of an SQL-session, ±HH:MM from -12:59 to +14:00 [ISO/IEC 9075-2:2023 §4.7.2], of CURRENT_TIME and CURRENT_TIMESTAMP, and implied by a time or timestamp without time zone.
- SPILL.BATCH_BYTES. The bytes of rows a spilling operator gathers before it writes them to its work area; it reads or writes a run for every two batches its MEMORY.WORK_BYTES holds.
- SPILL.ENCODINGS. The encodings, as compression, the pages of work areas' files pass through as each is written from now on, by commas, in order, before the encryption they pass through while the database encrypts anything; none if empty.
- SPILL.PARTITIONS. The most partitions a spilled operator (a join, grouping, DISTINCT, EXCEPT or INTERSECT) writes at once; it writes fewer if its MEMORY.WORK_BYTES holds fewer runs.
- SPILL.PARTITION_DEPTH. The most times a spilled operator partitions a partition again, before it holds the partition in a table, or, grouping and an outer join, makes it in passes.
- SQL.FUNCTION_CALLS. Whether a statement may call a function of no schema by NAME(arguments), one the program registered or a built-in routine of full-text search or of spatial data, ON, or takes calls of the schema's own functions alone, as SQL does, OFF. A definition, as a CHECK, is checked as it is written, and keeps its calls whatever the setting is later.
- STATEMENT.TIMEOUT_MS. The milliseconds a statement may run, each call and each fetch of a cursor alone, before it is canceled (SQLCODE -920). Zero means no limit.
- STATEMENTS.KEPT. The most statements, by normalized text and user, INFORMATION_SCHEMA.STATEMENT_STATISTICS keeps, each session's and those of sessions ended alike, past which a new one takes the place of the one called least; 0 keeps none, and setting it to 0 forgets them all, their COUNTING_SINCE beginning again as it is set to 0 and back.
- STATEMENT_LOG.RETAIN_BYTES. The most bytes the entries of the users' logs of statements may hold, each its user's and its text's bytes and 41 more, past which the oldest are removed. Zero means no bound by size. It is logged and kept, so every member of a group of replicas removes the same entries.
- STATEMENT_LOG.RETAIN_DAYS. The days an entry of a user's log of statements is kept after its statement ended, by the database's clock, before it is removed, oldest first. Zero means no bound by age. It is logged and kept, so every member of a group of replicas removes the same entries.
- STORAGE.CACHE_BYTES. The bytes of the local cache of what is read from STORAGE.STORE and written but not yet synced, reserved of MEMORY.BUDGET_BYTES; past it, unsynced writes are put early and the least used reads let go, and a change moves the bound at once.
- STORAGE.CHECKSUM. The hash function every file is checksummed with.
- STORAGE.CHECKSUM_KEY. The name of the key, of the keyring, a keyed checksum (STORAGE.CHECKSUM, as HMAC-SHA-256) makes its digests with from now on; empty, the key the function was registered with. What was checksummed with a key before is verified with it while the keyring holds it.
- STORAGE.ENCODINGS. The encodings, as compression or encryption, every file passes through from now on, by commas, in order; none if empty. What was written through others before is read through them while they are registered, and written again through these by the job turborel-rekey.
- STORAGE.FENCE_CHECK_MS. The milliseconds between two looks of a database on STORAGE.STORE at its space's newest manifest, by which an opener that commits nothing learns that a newer opener claimed the space, and from then on refuses every statement with SQLSTATE TBS01. A change holds from the next look.
- STORAGE.JOURNAL. The local directory of the journals that acknowledge a commit of a database on STORAGE.STORE once it is synced there, before the store holds it, best a durable volume of its own; the store is brought up to them each STORAGE.JOURNAL_FLUSH_MS or STORAGE.JOURNAL_BYTES, and an opener without the journal is refused with SQLSTATE TBS02. Empty, the default, acknowledges a commit once the store holds it.
- STORAGE.JOURNAL_BYTES. The bytes a database's journal holds past what STORAGE.STORE holds, at which a flush is asked for before STORAGE.JOURNAL_FLUSH_MS ends. A change holds from the next flush.
- STORAGE.JOURNAL_FLUSH_MS. The milliseconds between two flushes of a database's journal to STORAGE.STORE, each putting what was written since and one manifest, none if nothing was. A change holds from the next flush.
- STORAGE.MAX_BYTES. The most bytes the database's files may hold on disk, every file in its directory, past which a change or a write growing a spill or staged file is refused with SQLSTATE 53100. Its checkpoints' room is kept within it, one due once the log and side files equal the room it leaves free. Each member of a group of replicas tells the others its room, and the primary refuses a change any member lacks room for. Zero means no limit. A change holds at once, and SIGHUP takes it again from the configuration file.
- STORAGE.PAGE_BYTES. The bytes of a page of the data file, a power of two.
- STORAGE.POOL_BYTES. The bytes of the buffer pool of the data file, reserved of MEMORY.BUDGET_BYTES, or of a database kept in memory the pool its engine and index methods share, made with its first table; a change grows or shrinks the pool at once.
- STORAGE.READ_AHEAD_PAGES. The pages a scan of a table of the built-in stores, or of a B-tree index, has read ahead of it at once, at most an eighth of the buffer pool's pages. They are read by the database's job turborel-read-ahead while the scan goes on, each run of them in one read of the file. Zero means none. A change holds at once, a scan under way included.
- STORAGE.REKEY_BYTES_PER_SECOND. The bytes of the data file the job turborel-rekey reads a second, writing again the pages still in other formats than STORAGE.ENCODINGS and STORAGE.CHECKSUM_KEY name, until every file is in them. Zero pauses it. A change holds at once.
- STORAGE.RETAIN_SECONDS. The seconds each checkpoint of a database on STORAGE.STORE is kept, with the log after it, so a copy may branch from any point since and a file be read as of it; zero keeps the newest checkpoint alone, and those copies branched from.
- STORAGE.STORE. The backup target whose location keeps the database's files as immutable objects, its log, catalog and data file among them, with only a cache of them and the files never synced kept locally; empty, the default, keeps them in the database's directory.
- STORAGE.SYSTEM_CACHE_BYTES. The bytes of the data file the planner takes the operating system's cache to hold beyond the buffer pool. A fetch of a page the pool misses is priced as read from that cache by the share of the file past the pool it holds, the rest as read from the disk. Zero prices every such page as read from the disk. Only the planner's costs read it, and not of a database kept in memory; a change holds for statements planned after it.
- TABLES.ENGINE. The storage engine of tables a schema creates.
- TABLES.UNIQUE_INDEX_METHOD. The index method behind the UNIQUE constraints of tables created from now on.
- TRANSACTION.ESCROW. Whether a READ COMMITTED searched UPDATE whose every SET item adds to or subtracts from an exact numeric column, no trigger, constraint, index or generated column depending on it, reserves its increments, applied as its transaction commits, rather than holding its rows until then, as does such an UPDATE of a compiled procedure's FINAL or NEW TABLE whose select list shows none of the columns it adds to, ON, or writes its rows as any UPDATE does, OFF, as to compare the two.
- TRANSACTION.ISOLATION. The isolation level of a transaction SET TRANSACTION gives none, READ COMMITTED, where ISO/IEC 9075 says SERIALIZABLE [ISO/IEC 9075:1992 §14.1 SR2], so SERIALIZABLE here conforms.
- TRANSACTION.STRICT. ON refuses an engine that falls short of serializable, recoverable transactions [X3.135-1986 §4.16]; OFF allows it.
- USERS.PINNED. The users whose sign-in and protection no SQL statement changes, the owner's included, by commas, each as SQL writes it. ALTER USER of a pinned user's password, sign-in or certificate cutoff is refused with SQLSTATE 42T03, NOT PROTECTED with 42T04 and DROP USER with 42T05. A name no user's waits until the user is made. Empty pins none. It is given by --set or the configuration file, never by SQL, holds at once, and SIGHUP takes it again from the file.
- VECTOR.APPROX_DEFAULT. Whether a FETCH FIRST of neither APPROX nor EXACT may read an approximate index, as FETCH APPROX does, ON, or is exact, OFF.
- VECTOR.APPROX_FALLBACK. Whether an approximate search that finds fewer rows than asked, once widened, or whose index declines, reads the whole table exactly, ON, or is refused, OFF.
- VECTOR.BEAM_WIDTH. The nodes whose neighbors a DiskANN search reads together each hop, unless the query names its own. Zero means each index's own.
- VECTOR.BUILD_MEMORY_BYTES. The bytes a vector index's build holds in memory; past them it builds parts and merges them.
- VECTOR.SEARCH_LIST. The candidates an approximate search keeps, HNSW's ef and DiskANN's L, unless the query names its own. Zero means each index's own.
- XQUERY.STATIC_TYPING. Whether the XQuery expressions of XMLQUERY, XMLEXISTS and XMLTABLE are statically typed as a statement is prepared, each type error raised then, before any is evaluated, ON, or as a query declaring the option static-typing of urn:turborel:option asks, OFF. A definition is typed as it is made, as the value of the session making it or its query's option asks, and keeps that typing whenever it is bound again.

Each setting from OPTIMIZER.COMPUTE_AFTER_FETCH_FIRST to OPTIMIZER.UNNEST_SUBQUERIES named OPTIMIZER and a rule's name switches that rule of the optimizer, named in lower case. ON lets it rewrite plans, and OFF stops it, as to compare plans made without it.

## The server's settings

| Setting | Default | Values | Takes effect | |
|---|---|---|---|---|
| CLUSTER.ADDRESS | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| CLUSTER.CERTIFICATES | CLOSED | ONE OF CLOSED, OPEN | at the next start | *node* |
| CLUSTER.DEFAULT_RANGE | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *node* |
| CLUSTER.DROP_RANGES | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.KEEP_SECONDS | 86400 | INTEGER FROM 1 TO 4294967295 | at the next start | *node* |
| CLUSTER.LISTEN | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| CLUSTER.LOG_NODES | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| CLUSTER.LOG_WAIT_MS | 10000 | INTEGER FROM 10 TO 4294967295 | at the next start | *node* |
| CLUSTER.NODE | 0 | INTEGER FROM 0 TO 4294967295 | at the next start | *node* |
| CLUSTER.PAGE_NODES | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| CLUSTER.RANGES | 1 | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.RANGE_KEEP_SECONDS | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.RANGE_STORES | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.REQUEST_BYTES | 8388608 | INTEGER FROM 1 TO 1073741824 | at the next start | *node* |
| CLUSTER.ROLE | NONE | ONE OF NONE, LOG, PAGES, COMPUTE, FOLLOWER | at the next start | *node* |
| CLUSTER.SEED_ARCHIVE | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.SEED_BACKUP | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.SEED_UNTIL_LSN | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *node* |
| CLUSTER.SEED_UNTIL_POINT | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.SEED_UNTIL_TIME | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at once | *node* |
| CLUSTER.STANDBY | OFF | ONE OF ON, OFF | at the next start | *node* |
| CLUSTER.STORE | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| REPLICATION.CA | (empty) | TEXT OF AT MOST 1024 CHARACTERS | from the next connection | *node* |
| REPLICATION.LINK_BYTES | 0 | INTEGER FROM 0 TO 1073741824 | at the next start | *node* |
| REPLICATION.LISTEN | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| REPLICATION.MEMBERS | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| REPLICATION.READ_AFTER | 0 | INTEGER FROM 0 TO 9223372036854775807 | at once | *session* |
| REPLICATION.REPLICA | 0 | INTEGER FROM 0 TO 4294967295 | at the next start | *node* |
| REPLICATION.RETAIN_BYTES | 268435456 | INTEGER FROM 0 TO 9223372036854775807 | at the next start | *node* |
| REPLICATION.SEED_ARCHIVE | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| REPLICATION.SEED_BACKUP | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| REPLICATION.TICK_MS | 100 | INTEGER FROM 10 TO 60000 | at the next start | *node* |
| REPLICATION.TLS | ON | ONE OF ON, OFF | at the next start | *node* |
| REPLICATION.TLS_CERTIFICATE | (empty) | TEXT OF AT MOST 1024 CHARACTERS | from the next connection | *node* |
| REPLICATION.TLS_KEY | (empty) | TEXT OF AT MOST 1024 CHARACTERS | from the next connection | *node* |
| SERVER.BATCH_BYTES | 65536 | INTEGER FROM 1 TO 4294967295 | at once |  |
| SERVER.COMPRESSION_MIN_BYTES | 1024 | INTEGER FROM 0 TO 16777216 | from the next connection | *node* |
| SERVER.DATABASES | (empty) | TEXT OF AT MOST 65536 CHARACTERS | at once |  |
| SERVER.HOST | 127.0.0.1 | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS | 0 | INTEGER FROM 0 TO 4294967295 | at once |  |
| SERVER.IDLE_TIMEOUT_MS | 0 | INTEGER FROM 0 TO 4294967295 | at once |  |
| SERVER.KEEPALIVE_IDLE_MS | 0 | INTEGER FROM 0 TO 32767000 | from the next connection | *node* |
| SERVER.KEEPALIVE_INTERVAL_MS | 0 | INTEGER FROM 0 TO 32767000 | from the next connection | *node* |
| SERVER.KEEPALIVE_PROBES | 0 | INTEGER FROM 0 TO 127 | from the next connection | *node* |
| SERVER.LOB_INLINE_BYTES | 65536 | INTEGER FROM 0 TO 8388608 | at once |  |
| SERVER.LOGIN_DELAY_MS | 10000 | INTEGER FROM 0 TO 4294967295 | at once |  |
| SERVER.LOGIN_EVENTS | OFF | ONE OF ON, OFF | from the next connection | *node* |
| SERVER.LOGIN_TIMEOUT_MS | 60000 | INTEGER FROM 0 TO 4294967295 | at once |  |
| SERVER.MAX_CONNECTIONS | 100 | INTEGER FROM 1 TO 4294967295 | at once |  |
| SERVER.MAX_LOGINS | 4 | INTEGER FROM 1 TO 64 | at once |  |
| SERVER.MAX_MESSAGE_BYTES | 16777216 | INTEGER FROM 1024 TO 4294967295 | from the next connection |  |
| SERVER.MAX_REFUSALS | 16 | INTEGER FROM 0 TO 4294967295 | at once |  |
| SERVER.MAX_STATEMENTS | 1024 | INTEGER FROM 1 TO 4294967295 | at once |  |
| SERVER.PASSWORD_ITERATIONS | 600000 | INTEGER FROM 10000 TO 4294967295 | at the next start |  |
| SERVER.PORT | 7422 | INTEGER FROM 0 TO 65535 | at the next start | *node* |
| SERVER.SCRAM_WITHOUT_TLS | OFF | ONE OF ON, OFF | from the next connection |  |
| SERVER.SHUTDOWN_TIMEOUT_MS | 30000 | INTEGER FROM 0 TO 4294967295 | at once |  |
| SERVER.SOCKET | (empty) | TEXT OF AT MOST 1024 CHARACTERS | at the next start | *node* |
| SERVER.TLS | OFF | ONE OF OFF, ON, REQUIRED | at the next start | *node* |
| SERVER.TLS_CERTIFICATE | (empty) | TEXT OF AT MOST 1024 CHARACTERS | from the next connection | *node* |
| SERVER.TLS_CLIENT_CA | (empty) | TEXT OF AT MOST 1024 CHARACTERS | from the next connection | *node* |
| SERVER.TLS_KEY | (empty) | TEXT OF AT MOST 1024 CHARACTERS | from the next connection | *node* |
| SERVER.TLS_KEY_EXCHANGE | X25519MLKEM768,X25519,SECP256R1,SECP384R1 | SOME OF X25519MLKEM768, SECP256R1MLKEM768, MLKEM768, MLKEM1024, X25519, SECP256R1, SECP384R1, BY COMMAS | from the next connection | *node* |
| SERVER.TLS_LEAST_VERSION | 1.3 | ONE OF 1.2, 1.3 | from the next connection | *node* |
| SERVER.TRUST_LOCAL | OFF | ONE OF ON, OFF | at the next start |  |
| SERVER.WORKERS | four per processor | INTEGER FROM 1 TO 1024 | at once |  |

Each is described in a sentence.

- CLUSTER.ADDRESS. The host and port a compute node takes clients at, which the log nodes tell clients asking for its range's writer.
- CLUSTER.CERTIFICATES. CLOSED, a node takes only links secured by certificates that name the role of the node asking, and a compute node's or follower's its ranges too; OPEN, also those whose certificates name no role or no range, and plain links.
- CLUSTER.DEFAULT_RANGE. The range a session naming no range and no database enters on a compute node or follower, its database RANGE_ and its number; 0, the only range CLUSTER.RANGES names, and with several such a session is refused with SQLSTATE 08T05, naming the ranges. Database settings given at start reach the default range too, and the node's own database is entered by naming the database NODE.
- CLUSTER.DROP_RANGES. The ranges a page node drops, by commas, each a number from 1. It stops keeping each, removes its pages and their directories from its store and its log from every log node, and then gives the setting its default. A start whose value names only ranges dropped before gives it its default too, and the value --set or the configuration file gave stays there, done. One CLUSTER.RANGES names too is refused.
- CLUSTER.KEEP_SECONDS. The seconds a page node keeps each checkpoint of a range, so a compute node opened from one reads its pages for that long; the logs keep the records the oldest needs.
- CLUSTER.LISTEN. The host and port a log or page node takes links at, a compute node its range links, or a follower a part's links of its writer's queries; empty, a log node's own in CLUSTER.LOG_NODES, no range links, and a follower takes no part.
- CLUSTER.LOG_NODES. The log nodes of the cluster, each its number, =, and the host and port it takes links at, by commas, as 1=log1.example.com:7430,2=log2.example.com:7430,3=log3.example.com:7430.
- CLUSTER.LOG_WAIT_MS. The milliseconds a compute node waits for most log nodes to answer before a request fails, a commit then in doubt and never answered as committed; a log node holds a sync half as long, and every node waits as long for another to answer as it starts or copies a range.
- CLUSTER.NODE. A log node's number among CLUSTER.LOG_NODES.
- CLUSTER.PAGE_NODES. The page nodes of the cluster, each the host and port it takes links at, by commas; each serves every range of CLUSTER.RANGES it is given.
- CLUSTER.RANGES. The ranges a page node keeps, a compute node writes or a follower serves, by commas, each a number from 1, taken while it runs; each range of a compute node or follower is a database of its own, RANGE_ and its number.
- CLUSTER.RANGE_KEEP_SECONDS. The seconds a page node keeps each checkpoint of a range it names, each a range, =, and its seconds from 1, by commas, as 2=3600,5=604800, in place of CLUSTER.KEEP_SECONDS for that range; taken while it runs.
- CLUSTER.RANGE_STORES. The stores a page node keeps some ranges in apart from CLUSTER.STORE, each the ranges by commas, =, and a target's location, by semicolons, as 1,2=dir:/mnt/a; 3=dir:/mnt/b; empty, none. SIGHUP takes it again from the file, for the ranges not yet placed, and a change that would move a range placed is refused and told in the event log.
- CLUSTER.REQUEST_BYTES. The bytes of records a page node, compute node or follower asks the log nodes for in one read as it catches up or replays, and a seed appends in one request; each request costs a round trip, so a link with a longer one wants more.
- CLUSTER.ROLE. What this node is of a cluster: NONE, its database its own; LOG, keeping the ranges' logs; PAGES, keeping their pages; COMPUTE, writing the ranges it is given; FOLLOWER, serving their reads.
- CLUSTER.SEED_ARCHIVE. The location of the archive whose records past the seeding backup a range made new is recovered through, to their end; empty, the backup alone.
- CLUSTER.SEED_BACKUP. The location of the backup target whose newest backup each range a page node makes new is restored from, as a backup's is named; empty, a range is made empty.
- CLUSTER.SEED_UNTIL_LSN. The log position a range a page node seeds is recovered through, as turboreld --restore --until-lsn; 0, to the end.
- CLUSTER.SEED_UNTIL_POINT. The restore point a range a page node seeds is recovered to, as turboreld --restore --until-point; it needs CLUSTER.SEED_ARCHIVE; empty, to the end.
- CLUSTER.SEED_UNTIL_TIME. The instant, YYYY-MM-DD HH:MM:SS of UTC unless it writes its zone, a range a page node seeds is recovered to, as turboreld --restore --until-time; it needs CLUSTER.SEED_ARCHIVE; empty, to the end.
- CLUSTER.STANDBY. Whether a follower takes its range's writes once the log nodes have not heard the writer for twice their view timeout, ON, fencing that writer and going on from what it replayed, or serves reads alone, OFF.
- CLUSTER.STORE. The location of the backup target a page node keeps its ranges' pages in, as a backup's is named; empty, the directory cluster/store in its own.
- REPLICATION.CA. The PEM file of the authorities the members' certificates are verified against, taken again for the links made after a change.
- REPLICATION.LINK_BYTES. The bytes each link between members, or between a cluster's nodes, holds of frames waiting to be sent that no newer frame replaces, past which one is dropped and sent again at the next heartbeat; the bytes a part's link holds of a message read in pieces; and, for each other member, the bytes of the inbox before a frame arrived replaces the older of its kind. Zero, what a gigabit link carries between two heartbeats, 25000000 at the default REPLICATION.TICK_MS.
- REPLICATION.LISTEN. The host and port this node takes the other members' frames at; empty, those its own member names in REPLICATION.MEMBERS.
- REPLICATION.MEMBERS. The members of the replica group, each its number, =, and the host and port its replica takes frames at, by commas, as 1=db1.example.com:7423,2=db2.example.com:7423.
- REPLICATION.READ_AFTER. The log position, as a commit's Complete gave it, that a session's statements wait for the database to have applied before they run, within STATEMENT.TIMEOUT_MS. Zero means none.
- REPLICATION.REPLICA. This node's number among the members of its database's replica group. Zero means the database is not replicated.
- REPLICATION.RETAIN_BYTES. The bytes of the group's log the replica keeps before its database's last checkpoint at least, held to an eighth of its STORAGE.MAX_BYTES under a limit. A backup behind by less catches up from the log, one behind by more from a state transfer of the primary's files.
- REPLICATION.SEED_ARCHIVE. The location of the archive whose records past the seeding backup this node takes, so it catches up from the group's log; empty, none.
- REPLICATION.SEED_BACKUP. The location of the backup target whose newest backup this node's directory is made from as it joins its group, if the directory is not there yet; empty, it takes a copy of the primary's files.
- REPLICATION.TICK_MS. The milliseconds between the ticks of the replica's consensus, in which its heartbeats, the timeouts of its view changes and the silence after which a link between members is dropped count.
- REPLICATION.TLS. Whether the members secure their frames to each other by mutual TLS, ON; OFF only for a group on one machine, as in tests.
- REPLICATION.TLS_CERTIFICATE. The PEM file of the certificate chain this node presents to the other members, both as it connects to one and as one connects to it, taken again for the links made after a change; empty, SERVER.TLS_CERTIFICATE's. It is set with REPLICATION.TLS_KEY or not at all.
- REPLICATION.TLS_KEY. The PEM file of the private key of REPLICATION.TLS_CERTIFICATE, taken again for the links made after a change; empty, SERVER.TLS_KEY's.
- SERVER.BATCH_BYTES. About how many bytes of rows the server sends in one batch.
- SERVER.COMPRESSION_MIN_BYTES. The bytes of the shortest frame sent compressed to a client that asked for compression, read as it connects. Zero means no compression.
- SERVER.DATABASES. The databases the server serves beside this one, as NAME=DIRECTORY by commas; a change opens those added and closes those taken out.
- SERVER.HOST. Hosts or addresses, by commas, where TCP connections are taken.
- SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS. The milliseconds the server waits for the next request of a client in a transaction before it closes the connection, the transaction rolled back and its locks let go. Zero means no limit.
- SERVER.IDLE_TIMEOUT_MS. The milliseconds the server waits on a client, for its next request or to take what it is sent, before it closes the connection, its transaction rolled back. Zero means no limit.
- SERVER.KEEPALIVE_IDLE_MS. The milliseconds a TCP connection is idle before the system probes whether its client is still there, rounded up to whole seconds. Zero means the system's own.
- SERVER.KEEPALIVE_INTERVAL_MS. The milliseconds between the system's probes of a TCP connection's client, unanswered, rounded up to whole seconds. Zero means the system's own.
- SERVER.KEEPALIVE_PROBES. The probes unanswered after which the system closes a TCP connection, its transaction rolled back. Zero means the system's own.
- SERVER.LOB_INLINE_BYTES. The longest large object, in octets, a result sends whole; a longer one is sent by its locator, which the client reads a chunk at a time.
- SERVER.LOGIN_DELAY_MS. The longest, in milliseconds, a login waits after failed ones from its client's address. Zero means no wait.
- SERVER.LOGIN_EVENTS. Whether each client whose authentication succeeds is told as the event login, with its user, peer and mechanism (ON), or only the logins refused are told (OFF). It is the node's, given by --set or the configuration file, and holds for the logins after a change.
- SERVER.LOGIN_TIMEOUT_MS. The milliseconds a connection has, from when it is taken, to begin TLS and authenticate, the two together, before it is closed. Zero means no limit.
- SERVER.MAX_CONNECTIONS. Connections the server takes at once, at most.
- SERVER.MAX_LOGINS. Authentications the server checks at once, at most, apart from its statements' workers.
- SERVER.MAX_MESSAGE_BYTES. The longest message, in bytes, the server takes from a client, read as the client's connection is taken.
- SERVER.MAX_REFUSALS. Connections past SERVER.MAX_CONNECTIONS the server refuses at once, each told why (SQLSTATE 08004) once its TLS, if any, is begun; one past these is closed at once, told nothing.
- SERVER.MAX_STATEMENTS. Prepared statements a connection holds at once, at most.
- SERVER.PASSWORD_ITERATIONS. The PBKDF2 iterations of a password's verifier made from the start on.
- SERVER.PORT. The TCP port connections are taken at.
- SERVER.SCRAM_WITHOUT_TLS. Whether SCRAM-SHA-256 is taken over plain TCP (ON), where an eavesdropper may guess the password from the exchange, or only over TLS, a Unix socket or a named pipe (OFF).
- SERVER.SHUTDOWN_TIMEOUT_MS. The milliseconds a server told to stop lets each connection finish its statement, before it cancels the statements and closes the connections, their transactions rolled back. Zero means no limit.
- SERVER.SOCKET. The Unix socket or named pipe taken at, unless empty.
- SERVER.TLS. Whether TCP connections may use TLS (ON), or must (REQUIRED).
- SERVER.TLS_CERTIFICATE. The PEM file of the server's certificate chain, taken again for the connections after a change.
- SERVER.TLS_CLIENT_CA. The PEM file of the authorities whose certificates a TLS client may present to log in by; none asked for if empty. SIGHUP takes it again from the configuration file if the file names it.
- SERVER.TLS_KEY. The PEM file of the server's private key, taken again for the connections after a change.
- SERVER.TLS_KEY_EXCHANGE. The key exchange groups TLS agrees keys by, by commas, in the order the server prefers them, read as each connection is secured and each link between members is made or taken. MLKEM1024 alone agrees by ML-KEM-1024, as CNSA 2.0 asks.
- SERVER.TLS_LEAST_VERSION. The least version of TLS a client's connection takes, 1.3 alone or 1.2 too, read as each connection is secured; a replica's links take 1.3 alone whatever it says.
- SERVER.TRUST_LOCAL. Whether a client of this machine is trusted as who it says (ON), or proves it as every other does (OFF).
- SERVER.WORKERS. Statements the server runs at once, at most; a worker waiting on its client for the next request runs none, nor does a commit waiting for the log's sync or a statement waiting for a lock.

Plug-ins may declare settings of their own, and they are listed alike. A
plug-in of any kind declares its own under its name, as the column store
declares COLUMNSTORE.HEADER_CACHE_BYTES. A rule added to the optimizer
declares OPTIMIZER and its name, as the built-in rules do.
