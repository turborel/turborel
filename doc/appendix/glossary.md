# Glossary

[Contents](README.md)

## Terms

| Term | Meaning |
|---|---|
| assertion | A constraint of a schema, on no one table. Its condition is checked after each statement that changes a table it reads. [CREATE ASSERTION](../sql/statements/create-assertion.md). |
| authorization identifier | The name a session acts as, and that owns schemas and holds privileges. Of a server's client, it is a user's name. |
| B-link tree | The tree the `btree` index method and the row store keep, whose nodes each link the next at their level, so a reader passes a node another splits. |
| background statistics pass | The work a database does on its own to keep the statistics of its tables current. [Background work](../operator/03-databases.md#background-work). |
| backup replica *(extension)* | A replica that is not the primary. It applies the primary's log and may serve reads. [Replication](../operator/09-replication.md). |
| base table | A table that holds rows, as CREATE TABLE makes one, and not a view. |
| buffer pool | The pages of a database's files held in memory, reserved of the memory budget. [The Storage Foundation](../internals/09-storage.md). |
| catalog | The database's schemas together, named by CATALOG.NAME. |
| checkpoint | A point at which a database kept in a directory has written its changes to its data file, so recovery reads the log only from there. [Databases](../operator/03-databases.md#checkpoints), and [The Log and Recovery](../internals/08-log.md) for how. |
| client library | The library `turborel-client`, by which a program connects to a server. [The Client Library](../client/03-library.md). |
| column | A value of each row of a table, of a name and a data type. |
| column store *(extension)* | The built-in storage engine `columnstore`. It takes rows as the row store does, then freezes them into groups kept column by column. [Table Options](g-table-options.md), and [Tables and Indexes](../internals/06-tables.md) for how. |
| command-line client | `turborel`, the program that runs SQL typed or read from files against a server. [The turborel Command](../client/01-turborel.md). |
| compound statement | A block of statements, BEGIN ... END, with variables, conditions, cursors and handlers of its own, known within it alone. [BEGIN](../sql/statements/begin.md). |
| compute node *(extension)* | A node of a cluster that writes one range and keeps no file of its own, reading its pages from a page node and its log from the log nodes. [The Cluster](../operator/14-cluster.md). |
| condition | What a statement raises as it completes otherwise than well, by its SQLSTATE a warning, no data or an exception. A program may declare one by name and raise it by SIGNAL. [Conditions and handlers](../sql/26-routines.md#conditions-and-handlers). |
| connection setting | A setting of one connection of the client library, as its host, its user or its TLS, and not a setting of the database. [Connection Settings, Pipelines and Pools](../client/04-library-connections.md). |
| constraint | A rule the rows of tables must keep, as NOT NULL, UNIQUE, PRIMARY KEY, a foreign key, a CHECK, a domain's or an assertion. |
| copy *(extension)* | A database made in a store as of a point of another's log, sharing that database's files as they were and writing only the pages it changes. [Stores and Copies](../operator/12-stores.md#copies). |
| correlation name | A name a FROM clause gives a table, as S in `STAFF S`. |
| cursor | A query read one row at a time, in a program. [DECLARE CURSOR](../sql/statements/declare-cursor.md). |
| default database *(extension)* | The database a server was started with, of no name, which a connection naming none is of. Its settings hold where the server listens and which other databases it serves. [Several databases in one server](../operator/03-databases.md#several-databases-in-one-server). |
| deferred | Of a constraint, checked at COMMIT rather than at the end of each statement. |
| diagnostics area | Where a statement's outcome is kept, for GET DIAGNOSTICS. |
| direct SQL | Statements run on their own, as the client runs them, not in a program's procedures. |
| domain | A data type with a default and constraints, that columns may be of. [CREATE DOMAIN](../sql/statements/create-domain.md). |
| embedded library | The library `turborel`, by which a program runs its databases in its own process. [The Embedded Library](../client/06-embedding.md). |
| event log | The file of events a server writes, a line of JSON each, apart from the log. [Diagnostics](../operator/08-diagnostics.md#the-event-log). |
| extension | What Turborel has that the standards do not, marked *(extension)* in this manual. |
| foreign key | A constraint that a row's values match those of a row of another table, or its own. |
| function | A routine that gives a value, invoked by its name in an expression, or a method of a type, or a polymorphic table function. [CREATE FUNCTION](../sql/statements/create-function.md). |
| hand-over *(extension)* | The move of a group's primacy to a member the operator names, by one view change, once the member holds every change committed. [Moving the primary](../operator/09-replication.md#moving-the-primary). |
| handler | What a compound statement runs in place of failing when a statement within it raises a condition it is for, of type CONTINUE, EXIT or UNDO. [DECLARE HANDLER](../sql/statements/declare-handler.md). |
| hint *(extension)* | A request to the planner written in a statement, as the comment `/*+ ... */`, HINT ( ... ) of a vector search, or OPTIONS ( ... ) of GRAPH_TABLE. A hint never changes the rows a statement gives. |
| index *(extension)* | A structure that finds rows from column values, of an index method. The built-in methods use B-link trees and hash tables for comparisons, R-trees for coordinates and geometries, and indexes of their own for full text, JSON, vectors and graphs. A plug-in may also find rows for a function used in a WHERE filter. |
| index method *(extension)* | The kind of an index, named by CREATE INDEX ... USING and written in prose as its name, as `btree`, `hash`, `rtree`, `fulltext`, `json`, `hnsw` or `diskann`. A plug-in may register more. [CREATE INDEX](../sql/statements/create-index.md), and [Tables and Indexes](../internals/06-tables.md) for how. |
| Information Schema | The schema INFORMATION_SCHEMA, of views that describe the database. [The Information Schema](../sql/07-information-schema.md). |
| installed extension *(extension)* | A package installed into a database by CREATE EXTENSION, whose plug-ins run as processes of their own. A page says "extension" of it once it has said "installed extension". [Packages](../client/09-plugins-packages.md). |
| isolation level | How much a transaction sees of others running at once. [SET TRANSACTION](../sql/statements/set-transaction.md). |
| kept in memory | Of a database, one with no directory. Its contents go as it closes. |
| log | The record of the changes of a database kept in a directory, its write-ahead log. Each change is written there before it is made, so a crash loses no committed transaction. [The Log and Recovery](../internals/08-log.md). |
| log node *(extension)* | A node of a cluster that keeps the logs of its ranges, each a replica group of the log nodes holding only the log. [The Cluster](../operator/14-cluster.md). |
| log position (LSN) | The place of a record in the log, a number that grows as records are written. Backups, restores and replicas name a point of the log by it. [Backups and Recovery](../operator/10-backups.md). |
| memory budget | MEMORY.BUDGET_BYTES, the bytes a database's buffer pools, work areas and caches may reserve in all. A sort, join or grouping reserves its grant of it, at most MEMORY.WORK_BYTES, and spills past it. [Appendix C](c-settings.md), and [Threads, Memory and Time](../internals/10-runtime.md) for how. |
| morsel *(extension)* | A part of a table's rows, of about EXECUTOR.MORSEL_ROWS rows, that one of the database's workers reads at a time, as a query run in parallel or an index's build reads them. [Parallel queries](../operator/04-settings.md#parallel-queries). |
| native protocol *(extension)* | The protocol of a server and its clients. [The Native Protocol](../client/05-protocol.md). |
| node | A running server, or a program that embeds Turborel, with the databases it opens. A host is a machine, and a node runs on one. [The System as a Whole](../internals/01-system.md). |
| non-reserved word | A key word that may also be a name. It is read as a key word only where the syntax puts it. [Appendix B](b-key-words.md). |
| null value | No value, as of a column not given one, or of a set function of no rows. |
| OPERATOR *(extension)* | The role of every database whose holders, the users the owner grants it to, set the operator's settings, move a group's primary and make and drop copies, never signing in as the owner. [Running the database without the owner](../operator/05-users.md#running-the-database-without-the-owner). |
| owner | Of a schema, the authorization identifier it is of. Of the database, the user who manages its users and settings, and grants USER_ADMIN to others who manage users. It is its first user unless another is made it, as `turboreld --owner` or `user add NAME --owner` makes one. [Users and Authentication](../operator/05-users.md). |
| page node *(extension)* | A node of a cluster that follows ranges from the log nodes and keeps their pages in a store. [The Cluster](../operator/14-cluster.md). |
| password file *(extension)* | A file whose whole content, but for one line end at its close, is a password `turboreld` reads by `--password-file`. On Unix it is refused if others may read it. [Passwords from a file](../operator/05-users.md#passwords-from-a-file). |
| plug-in *(extension)* | Code of another party that the database runs as a process of its own, installed from a package. It may be a storage engine, an index method, a data type, a function, and more. [Plug-ins](../client/07-plugins.md). |
| plug-in protocol *(extension)* | Protocol 1, the one a database and a plug-in's process speak over pipes. [Plug-ins](../client/07-plugins.md). |
| polymorphic table function | A function invoked in FROM that gives a table, of table or descriptor parameters, whose component procedures do its work. [CREATE FUNCTION](../sql/statements/create-function.md#polymorphic-table-functions). |
| primary *(extension)* | The replica of a group that commits transactions and serves the others its log. [Replication](../operator/09-replication.md). |
| privilege | The right to do an action on an object, as SELECT, INSERT, UPDATE, DELETE, REFERENCES, USAGE, TRIGGER, EXECUTE, UNDER or DEBUG. [GRANT](../sql/statements/grant.md). |
| procedure | A routine run by CALL, whose OUT and INOUT parameters give values back. [CREATE PROCEDURE](../sql/statements/create-procedure.md). |
| range *(extension)* | A database of a cluster with its own log and its own writer, one compute node. [The Cluster](../operator/14-cluster.md), and [The Cluster](../internals/14-cluster.md) of Volume VI for how. |
| read-only database *(extension)* | A database whose DATABASE.READ_ONLY is ON, which refuses every change, SQLSTATE 25006, and serves reads. [A read-only database](../operator/03-databases.md#a-read-only-database). |
| replica *(extension)* | A member of a group of nodes that keep one database. The primary commits transactions, and the backup replicas follow its log. [Replication](../operator/09-replication.md), and [Replication](../internals/12-replication.md) of Volume VI for how. |
| REPLICATION_ADMIN *(extension)* | The role of every database whose holders, the users the owner grants it to, change the members of the group of replicas and move its primary, as the owner does. [Managing replication without the owner](../operator/05-users.md#managing-replication-without-the-owner). |
| routine | SQL kept in a schema under a name, a procedure or a function, invoked by that name and run with the privileges of its schema's owner. [SQL-Invoked Routines and Persistent Stored Modules](../sql/26-routines.md). |
| row store *(extension)* | The built-in storage engine `rowstore`, the default, which keeps each row whole. [Tables and Indexes](../internals/06-tables.md). |
| schema | A named set of tables, views, domains, assertions, routines, types and other objects, of one owner. [CREATE SCHEMA](../sql/statements/create-schema.md). |
| seed *(extension)* | A new member's database made from a backup and the archive of a group's log before it joins, so it takes no copy of the primary's files. [Seeding a new member](../operator/09-replication.md#seeding-a-new-member). |
| served database *(extension)* | A database a server serves beside its default, by its name, with its own users, settings and budget. [Several databases in one server](../operator/03-databases.md#several-databases-in-one-server). |
| session | A connection's, or a program's, run of statements, of an authorization identifier, a default schema, a time zone and settings of its own. |
| setting *(extension)* | A named value that changes how the database or a session works. [Settings](c-settings.md). |
| signs in | Of a user, proves its name to a server and begins a session. |
| specific name | The name that tells a routine apart from the others of its name in its schema. [Specific names and overloads](../sql/26-routines.md#specific-names-and-overloads). |
| spread part *(extension)* | A query's parallel part some of whose morsels other members of its replica group read, each at the query's snapshot. [Spreading Queries](../operator/13-spreading.md), and [Replication](../internals/12-replication.md) of Volume VI for how. |
| SQL variable | A variable a compound statement declares, of a data type, known within the statement alone. [BEGIN](../sql/statements/begin.md). |
| SQL-data access | What a routine says its body does with tables, CONTAINS SQL, READS SQL DATA or MODIFIES SQL DATA, which its body is checked against. [SQL-data access](../sql/26-routines.md#sql-data-access). |
| SQL-server module | An object of a schema that holds routines and temporary tables of their own, dropped whole. [CREATE MODULE](../sql/statements/create-module.md). |
| SQLSTATE | The five characters of a statement's outcome. [SQLSTATE and SQLCODE](a-sqlstate.md). |
| storage engine *(extension)* | What keeps a table's rows. It is the row store, `rowstore`, by default, the column store, `columnstore`, named by CREATE TABLE ... USING, or one a plug-in registers. On the same page it is called the engine. [Table Options](g-table-options.md), and [Tables and Indexes](../internals/06-tables.md) for how. |
| storage limit *(extension)* | STORAGE.MAX_BYTES, the most bytes a database's files may hold on disk, past which a change is refused, SQLSTATE 53100. [A storage limit](../operator/03-databases.md#a-storage-limit). |
| store *(extension)* | A backup target that keeps a database's files as objects that are never changed, with only a cache of them in memory, as STORAGE.STORE names it. [Stores and Copies](../operator/12-stores.md). |
| temporary table | A table of which each session has rows of its own, gone as the session ends. It is global, created local or declared local. |
| timeline *(extension)* | The history of one database's records in the archive of the log. Each restore through the archive begins one, numbered past every other and claimed as its history is written, so restores at once never share one. [Backups and Recovery](../operator/10-backups.md#recovery-to-a-point-in-time). |
| transaction | Statements whose changes are made together, or not at all. A transaction is begun by the first statement that needs one, and ended by COMMIT or ROLLBACK. |
| transition variable | A row trigger's name for its row, as it was, the old, or as it is to be, the new. [CREATE TRIGGER](../sql/statements/create-trigger.md). |
| trigger | An action a schema runs each time a statement inserts into, deletes from or updates its table. [CREATE TRIGGER](../sql/statements/create-trigger.md). |
| unknown | The truth of a comparison with a null, neither true nor false. |
| user *(extension)* | A name a server's client may prove it is, by a password the database keeps a verifier of, or by a certificate, as the user signs in by password, by certificate or by either. [CREATE USER](../sql/statements/create-user.md), and [How a user signs in](../operator/05-users.md#how-a-user-signs-in). |
| user limit *(extension)* | The most connections, statements or executor workers one user's sessions hold at once, set by CREATE USER or ALTER USER. [Limits of a user](../operator/05-users.md#limits-of-a-user). |
| USER_ADMIN *(extension)* | The role of every database whose holders, the users the owner grants it to, manage the users other than the owner, the holders, the users the owner protects and those that hold more than they do. [Managing users without the owner](../operator/05-users.md#managing-users-without-the-owner). |
| view | A table whose rows are those of its query, found each time it is read. [CREATE VIEW](../sql/statements/create-view.md). |
