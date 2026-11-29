# Glossary

[Contents](README.md)

## Terms

| Term | Meaning |
|---|---|
| assertion | A constraint of a schema, on no one table. Its condition is checked after each statement that changes a table it reads. [CREATE ASSERTION](../sql/statements/create-assertion.md). |
| authorization identifier | The name a session acts as, and that owns schemas and holds privileges. Of a server's client, it is a user's name. |
| base table | A table that holds rows, as CREATE TABLE makes one, and not a view. |
| catalog | The database's schemas together, named by CATALOG.NAME. |
| checkpoint | A point at which a database kept in a directory has written its changes to its data file, so recovery reads the log only from there. |
| column | A value of each row of a table, of a name and a data type. |
| constraint | A rule the rows of tables must keep, as NOT NULL, UNIQUE, PRIMARY KEY, a foreign key, a CHECK, a domain's or an assertion. |
| correlation name | A name a FROM clause gives a table, as S in `STAFF S`. |
| cursor | A query read one row at a time, in a program. [DECLARE CURSOR](../sql/statements/declare-cursor.md). |
| deferred | Of a constraint, checked at COMMIT rather than at the end of each statement. |
| diagnostics area | Where a statement's outcome is kept, for GET DIAGNOSTICS. |
| direct SQL | Statements run on their own, as the client runs them, not in a program's procedures. |
| domain | A data type with a default and constraints, that columns may be of. [CREATE DOMAIN](../sql/statements/create-domain.md). |
| engine *(extension)* | What keeps a table's rows. It is the row store, `rowstore`, by default, the column store, `columnstore`, named by CREATE TABLE ... USING, or one a plug-in registers. [Table Options](g-table-options.md). |
| extension | What Turborel has that the standards do not, marked *(extension)* in this manual. |
| foreign key | A constraint that a row's values match those of a row of another table, or its own. |
| index *(extension)* | A structure that finds rows from column values. The built-in methods use B-link trees and hash tables for comparisons, R-trees for coordinates and geometries, and indexes of their own for full text, JSON, vectors and graphs. A plug-in may also find rows for a function used in a WHERE filter. |
| Information Schema | The schema INFORMATION_SCHEMA, of views that describe the database. [The Information Schema](../sql/07-information-schema.md). |
| isolation level | How much a transaction sees of others running at once. [SET TRANSACTION](../sql/statements/set-transaction.md). |
| log | The write-ahead log of a database kept in a directory. Each change is written there before it is made, so a crash loses no committed transaction. |
| null value | No value, as of a column not given one, or of a set function of no rows. |
| owner | Of a schema, the authorization identifier it is of. Of the database, the user who manages its users and settings. It is its first user unless another is made it, as `turboreld --owner` or `user add NAME --owner` makes one. [Users and Authentication](../operator/05-users.md). |
| password file *(extension)* | A file whose whole content, but for one line end at its close, is a password `turboreld` reads by `--password-file`. On Unix it is refused if others may read it. [Passwords from a file](../operator/05-users.md#passwords-from-a-file). |
| plug-in *(extension)* | Code of another party that the database runs as a process of its own, installed from a package. It may be a storage engine, an index method, a data type, a function, and more. [Plug-ins](../client/04-plugins.md). |
| privilege | The right to do an action on an object, as SELECT, INSERT, UPDATE, DELETE, REFERENCES, USAGE, TRIGGER, EXECUTE, UNDER or DEBUG. [GRANT](../sql/statements/grant.md). |
| schema | A named set of tables, views, domains, assertions, routines, types and other objects, of one owner. [CREATE SCHEMA](../sql/statements/create-schema.md). |
| session | A connection's, or a program's, run of statements, of an authorization identifier, a default schema, a time zone and settings of its own. |
| setting *(extension)* | A named value that changes how the database or a session works. [Settings](c-settings.md). |
| SQLSTATE | The five characters of a statement's outcome. [SQLSTATE and SQLCODE](a-sqlstate.md). |
| temporary table | A table of which each session has rows of its own, gone as the session ends. It is global, created local or declared local. |
| transaction | Statements whose changes are made together, or not at all. A transaction is begun by the first statement that needs one, and ended by COMMIT or ROLLBACK. |
| unknown | The truth of a comparison with a null, neither true nor false. |
| user *(extension)* | A name a server's client may prove it is, by a password the database keeps a verifier of, or by a certificate. [CREATE USER](../sql/statements/create-user.md). |
| view | A table whose rows are those of its query, found each time it is read. [CREATE VIEW](../sql/statements/create-view.md). |
