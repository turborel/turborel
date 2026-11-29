# Statements

One reference page for each statement, in alphabetical order.

[Volume II: SQL Reference Manual](../README.md)

- [ALLOCATE CURSOR](allocate-cursor.md): allocate a cursor for a query prepared
- [ALLOCATE DESCRIPTOR](allocate-descriptor.md): allocate an SQL descriptor area
- [ALTER DATABASE](alter-database.md): hand the database on to another owner, or change the replica group's members
- [ALTER DOMAIN](alter-domain.md): change a domain's default or constraints
- [ALTER EMBEDDING MODEL](alter-embedding-model.md): change an embedding model's options
- [ALTER EXTENSION](alter-extension.md): update an extension to another version
- [ALTER INDEX](alter-index.md): change an index's options
- [ALTER PROPERTY GRAPH](alter-property-graph.md): add or drop a graph's element tables, labels and properties, or compile it
- [ALTER SEQUENCE](alter-sequence.md): change a sequence generator
- [ALTER TABLE](alter-table.md): change a base table
- [ALTER TRANSFORM](alter-transform.md): add or drop the functions of a transform group
- [ALTER TYPE](alter-type.md): add or drop a structured type's attributes and methods
- [ALTER USER](alter-user.md): give a user a new password, or allow it to create roles
- [ALTER XQUERY MODULE](alter-xquery-module.md): replace a registered XQuery module's text
- [BACKUP DATABASE](backup-database.md): take a backup of the database while it serves *(extension)*
- [BEGIN](begin.md): group statements with their own variables, conditions, cursors and handlers
- [CALL](call.md): run an SQL-invoked procedure
- [CANCEL CONNECTION](cancel-connection.md): cancel what a connection of the server runs
- [CASE](case-statement.md): run the statements of the first WHEN that holds
- [CLOSE](close.md): close a cursor
- [COMMIT](commit.md): end a transaction, keeping its changes
- [CONNECT](connect.md): connect to a server
- [COPY DESCRIPTOR](copy-descriptor.md): copy a descriptor area, or an item's fields, to a PTF descriptor area *(in a component procedure)*
- [CREATE ADJACENCY INDEX](create-adjacency-index.md): index the edges of a property graph's edge table
- [CREATE ASSERTION](create-assertion.md): define an assertion
- [CREATE CAST](create-cast.md): define a cast of a user-defined type by a function
- [CREATE COLLATION](create-collation.md): define a collation
- [CREATE DOMAIN](create-domain.md): define a domain
- [CREATE EMBEDDING MODEL](create-embedding-model.md): define an embedding model of a plug-in
- [CREATE EXTENSION](create-extension.md): load an extension of an external plug-in
- [CREATE FUNCTION](create-function.md): define an SQL-invoked function, or a polymorphic table function
- [CREATE GRAPH](create-graph.md): create a GQL graph, typed by a graph type or open
- [CREATE GRAPH TYPE](create-graph-type.md): define the node and edge types a typed GQL graph holds
- [CREATE HYBRID VECTOR INDEX](create-hybrid-vector-index.md): define an index of a text and a vector column, for hybrid search
- [CREATE INDEX](create-index.md): define an index
- [CREATE LABEL INDEX](create-label-index.md): number the elements of a property graph's element tables for label tests
- [CREATE METHOD](create-method.md): give a method of a user-defined type its body
- [CREATE MODULE](create-module.md): define an SQL-server module
- [CREATE ORDERING](create-ordering.md): say how values of a user-defined type compare
- [CREATE PROCEDURE](create-procedure.md): define an SQL-invoked procedure
- [CREATE PROPERTY GRAPH](create-property-graph.md): define a property graph over tables
- [CREATE REACHABILITY INDEX](create-reachability-index.md): keep which vertices a property graph's edge table leads to
- [CREATE RESTORE POINT](create-restore-point.md): name a point of the log a restore may stop at *(extension)*
- [CREATE ROLE](create-role.md): define a role
- [CREATE SCHEMA](create-schema.md): define a schema
- [CREATE SEQUENCE](create-sequence.md): define a sequence generator
- [CREATE TABLE](create-table.md): define a base table
- [CREATE TRANSFORM](create-transform.md): define transform groups of a user-defined type
- [CREATE TRIGGER](create-trigger.md): define a trigger
- [CREATE TYPE](create-type.md): define a distinct or structured type
- [CREATE USER](create-user.md): define a user
- [CREATE VECTOR DISTANCE FUNCTION](create-vector-distance-function.md): define a metric of vectors in SQL
- [CREATE VECTOR INDEX](create-vector-index.md): define an approximate nearest-neighbour index
- [CREATE VECTOR PIPELINE](create-vector-pipeline.md): keep a table of embedded chunks in step with a table of texts
- [CREATE VIEW](create-view.md): define a viewed table
- [CREATE XML SCHEMA](create-xml-schema.md): register an XML Schema
- [CREATE XQUERY MODULE](create-xquery-module.md): register an XQuery library module
- [DEALLOCATE DESCRIPTOR](deallocate-descriptor.md): deallocate an SQL descriptor area
- [DEALLOCATE PREPARE](deallocate-prepare.md): forget a statement prepared
- [DECLARE CURSOR](declare-cursor.md): declare a cursor
- [DECLARE HANDLER](declare-handler.md): say what runs when a condition is raised *(in a compound statement)*
- [DECLARE LOCAL TEMPORARY TABLE](declare-local-temporary-table.md): declare a session's own temporary table
- [DELETE](delete.md): delete rows
- [DESCRIBE](describe.md): describe a statement prepared in an SQL descriptor area
- [DISCONNECT](disconnect.md): end connections
- [DROP ASSERTION](drop-assertion.md): drop an assertion
- [DROP CAST](drop-cast.md): drop a user-defined cast
- [DROP COLLATION](drop-collation.md): drop a collation
- [DROP DOMAIN](drop-domain.md): drop a domain
- [DROP EMBEDDING MODEL](drop-embedding-model.md): drop an embedding model
- [DROP EXTENSION](drop-extension.md): drop an extension
- [DROP GRAPH](drop-graph.md): drop a GQL graph and its tables
- [DROP GRAPH TYPE](drop-graph-type.md): drop a graph type
- [DROP INDEX](drop-index.md): drop an index
- [DROP MODULE](drop-module.md): drop an SQL-server module
- [DROP ORDERING](drop-ordering.md): drop a user-defined type's ordering
- [DROP PROPERTY GRAPH](drop-property-graph.md): drop a property graph
- [DROP ROLE](drop-role.md): drop a role
- [DROP ROUTINE](drop-routine.md): drop an SQL-invoked function, procedure or method
- [DROP SCHEMA](drop-schema.md): drop a schema
- [DROP SEQUENCE](drop-sequence.md): drop a sequence generator
- [DROP TABLE](drop-table.md): drop a base table
- [DROP TRANSFORM](drop-transform.md): drop transform groups of a user-defined type
- [DROP TRIGGER](drop-trigger.md): drop a trigger
- [DROP TYPE](drop-type.md): drop a distinct or structured type
- [DROP USER](drop-user.md): drop a user
- [DROP VECTOR DISTANCE FUNCTION](drop-vector-distance-function.md): drop a distance function
- [DROP VECTOR PIPELINE](drop-vector-pipeline.md): stop keeping a table of embedded chunks
- [DROP VIEW](drop-view.md): drop a view
- [DROP XML SCHEMA](drop-xml-schema.md): drop a registered XML Schema
- [DROP XQUERY MODULE](drop-xquery-module.md): drop a registered XQuery module
- [END CONNECTION](end-connection.md): end a connection of the server
- [EXECUTE](execute.md): run a statement prepared
- [EXECUTE GQL](execute-gql.md): run a GQL request on a graph
- [EXECUTE IMMEDIATE](execute-immediate.md): prepare a statement and run it at once
- [EXPLAIN](explain.md): show how a query or a data change is planned, or run it and count what each step did *(extension)*
- [FETCH](fetch.md): move a cursor and read its row
- [FOR](for.md): run statements for each row of a query
- [FREE LOCATOR](free-locator.md): end large object locators before their transaction does
- [GET DESCRIPTOR](get-descriptor.md): read fields of an SQL descriptor area
- [GET DIAGNOSTICS](get-diagnostics.md): read the diagnostics area
- [GRANT](grant.md): give privileges, or roles
- [GRANT DEBUG](grant-debug.md): let a user debug a routine *(extension)*
- [HOLD LOCATOR](hold-locator.md): keep large object locators past the end of their transaction
- [IF](if.md): run statements if a condition is true
- [INSERT](insert.md): insert rows
- [INTO PROPERTY](into-property.md): write a graph algorithm's result to a column of the vertices' table *(extension)*
- [ITERATE](iterate.md): begin the next iteration of a loop *(in a labelled statement)*
- [LEAVE](leave.md): end a labelled statement
- [LOOP](loop.md): run statements again and again until something leaves
- [MERGE](merge.md): update, delete and insert rows of a table from one source
- [OPEN](open.md): open a cursor
- [PIPE ROW](pipe-row.md): give a row of a polymorphic table function's result *(in a component procedure)*
- [PREPARE](prepare.md): prepare a statement, by name
- [RELEASE SAVEPOINT](release-savepoint.md): destroy a savepoint, keeping the changes since
- [REPEAT](repeat.md): run statements until a condition is true
- [RESCAN BACKUP TARGET](rescan-backup-target.md): find again the backups and archived segments a target holds *(extension)*
- [RESIGNAL](resignal.md): raise again the condition a handler handles *(in a handler)*
- [RETURN](return.md): give the value of an SQL-invoked function
- [REVOKE](revoke.md): take privileges, or roles, away
- [ROLLBACK](rollback.md): end a transaction, undoing its changes, or undo them back to a savepoint
- [SAVEPOINT](savepoint.md): mark a place in a transaction to roll back to
- [SELECT](select.md): read rows
- [SET](set-setting.md): change a session setting
- [SET (assignment)](set-variable.md): assign a value to an SQL variable or parameter *(in a compound statement)*
- [SET CATALOG](set-catalog.md): set the default catalog
- [SET COLLATION](set-collation.md): set the session's collation
- [SET CONNECTION](set-connection.md): make another connection current
- [SET CONSTRAINTS](set-constraints.md): set constraint modes
- [SET DATABASE](set-database.md): change a database setting
- [SET DESCRIPTOR](set-descriptor.md): set fields of an SQL descriptor area
- [SET ROLE](set-role.md): set the session's current role
- [SET SCHEMA](set-schema.md): set the default schema
- [SET SESSION AUTHORIZATION](set-session-authorization.md): set the session's authorization identifier
- [SET TIME ZONE](set-time-zone.md): set the session's time zone
- [SET TRANSACTION](set-transaction.md): set the next transaction's modes
- [SET TRANSFORM GROUP](set-transform-group.md): choose the session's transform groups
- [SIGNAL](signal.md): raise a condition
- [TRUNCATE TABLE](truncate-table.md): delete every row of a table at once
- [UPDATE](update.md): update rows
- [WHILE](while.md): run statements while a condition is true

## Valid SQL not processed

These statements of SQL-92 are read in full, by their syntax, and then
refused as valid SQL that Turborel does not process. The error is SQLCODE
-900, SQLSTATE 0A000, and its message names what is not processed. A statement
written against its syntax is a syntax error instead (SQLCODE -102).

| Statements | Why |
|---|---|
| CREATE CHARACTER SET, CREATE TRANSLATION, DROP CHARACTER SET, DROP TRANSLATION | One character set, SQL_TEXT, its one collation, and no translations: never others |
| SET NAMES | The same |
| CONNECT, SET CONNECTION, DISCONNECT, run by a session of an embedded database | They are the SQL-agent's, run by the client, not by a database ([CONNECT](connect.md)) |

The standard is ISO/IEC 9075:1992 §11.28, §11.29, §11.32 and §11.33
for character sets and translations, §16.3 for SET NAMES, and §15.1 to
§15.3 for connections.
