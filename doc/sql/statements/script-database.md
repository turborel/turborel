# SCRIPT DATABASE

[Statements](README.md)

## NAME

SCRIPT DATABASE: write the SQL that makes the database again *(extension)*

## SYNOPSIS

```
<script database statement> ::=
    SCRIPT DATABASE
    [ SCHEMA <schema name> [ { , <schema name> }... ] ]
    [ WITH DATA [ FILES ] ]
```

## DESCRIPTION

SCRIPT DATABASE gives, as rows, the statements that make the database
again. Run in order by its owner against an empty database, they make
one that holds the same objects, privileges and settings, and WITH
DATA, the same rows. It is run as a query is, and its rows are read as
a query's, so any client takes a script. The command-line client's
`\dump` writes one to a file
([Working in the turborel Command](../../client/02-turborel-commands.md#importing-and-exporting)).

Each row has five columns.

| Column | Type | Holds |
|---|---|---|
| PHASE | INTEGER | 1 for a statement run before the rows, 2 for the rows, 3 after them |
| OBJECT_KIND | VARCHAR(64) | What the statement makes, as TABLE, VIEW or USER, or AUTHORIZATION, SCHEMA and COMMIT for one that sets how the next run |
| OBJECT_SCHEMA | VARCHAR(128) | The schema of what it makes, null for what no schema holds |
| OBJECT_NAME | VARCHAR(128) | The name of what it makes |
| STATEMENT | CHARACTER VARYING | The statement, whole |

The statements are in an order that runs. Each comes after those that
make what it needs, so a view follows the tables it reads and a routine
those it calls. Foreign keys are added by ALTER TABLE after every table
and its rows, so tables that reference each other are made in any
order with their rows. Indexes, triggers, assertions, grants and
comments come after the rows too, so no trigger fires on them. The
order is the same each time for the same database.

Where the database kept the text of a definition, as of a view, a
routine, a trigger or a CHECK, that text is written, after a SET SCHEMA
of the schema its unqualified names were resolved in.

An object owned by another user is made by that user. Its statement
follows `SET SESSION AUTHORIZATION` of the user, and a grant follows
that of its grantor. A role's follows `SET ROLE`. Then the owner is set
back by name. The owner of the database the script is run in runs it,
and is never made by it, as that database already has its owner. A
COMMIT comes before each change of user or role, as they change between
transactions, before each statement run outside a transaction, as
CREATE INDEX is, and at the end.

Passwords are never written, nor what a password is checked against. A
user is made again with its other properties, and signs in by a
certificate alone. One that signed in by a password is given one again
by the database's owner or a holder of USER_ADMIN that manages it, with
`ALTER USER name SIGN IN BY PASSWORD 'secret'`, or `SIGN IN BY PASSWORD
'secret' OR CERTIFICATE` to sign in either way
([Users and Privileges](../../operator/05-users.md)). A password in a
script could be read by anyone who reads the file, and a verifier could
be guessed at away from the server.

SCHEMA writes the objects of the schemas named and their grants alone.
Users, roles, extensions and the database's settings are then not
written, as they are not a schema's, and the script is run in a
database that has them. Without SCHEMA every schema but the system's is
written, and all the database holds.

WITH DATA writes an INSERT of each row of each table, in phase 2. A
generated column, or one of a period of system time, is left out, and
computed again as the row is inserted. An identity column that is
GENERATED ALWAYS is written with OVERRIDING SYSTEM VALUE, so its values
stay. So is each value the system drew, a node's or edge's identity and
a typed table's self-referencing column's, so the rows that refer to
them still do. Each value is a literal of its type, a large object
whole. A sequence's next value is written with it, and so is each
identity's and each generator's of drawn values, so the copy goes on
where the database was.

What another statement makes is left to it, as a constraint's index to
its constraint, a GQL graph's tables to CREATE GRAPH and a hybrid
index's table of chunks to the index. The rows of a temporary table are
a session's and are not written, and neither are the past rows of a
system-versioned table, whose history in the copy begins as its rows
are loaded.

WITH DATA FILES writes, in place of the INSERTs, one row of kind ROWS
for each table, its statement the query of the table's rows, for a
client to write to a file and import back, as `\dump` does.

The definitions and the rows are read in one snapshot, while the
database serves. Writers go on and are not held up, and the script
holds each transaction committed before it began and no other. A
sequence value taken after that by a transaction the script does not
see is not in the copy, which goes on after the value the script read.
That gap is as a sequence leaves when a transaction is rolled back.

## RULES

1. Each schema SCHEMA names is in the database, and named once.
2. Its user is the database's owner, or holds the role BACKUP.
3. It is run as a statement that gives rows, directly or by a cursor.

## PRIVILEGES

The database's owner's, or a user's granted the role BACKUP, as for
[BACKUP DATABASE](backup-database.md). The rows of every table are read
whoever's they are.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -104 | Its user is neither the database's owner nor a holder of BACKUP |
| 42000 | -103 | A schema is named twice |
| 3F000 | -103 | A schema named is not in the database |
| 42000 | -103 | It is run as a statement that gives no rows |
| 0A000 | -900 | A grant of SELECT on a table/method pair, which GRANT names by the method's name and types, the catalog keeping its specific name alone |
| 0A000 | -900 | A role no identifier holds by the system's grant that made it, which CREATE ROLE would give to whoever runs it |
| 0A000 | -900 | A domain constraint that is no CHECK, which no statement makes |

## EXAMPLES

Run by ANN, the database's owner, beside the user BOB:

```sql
CREATE SCHEMA SHOP;
CREATE TABLE SHOP.ITEMS (ID INTEGER PRIMARY KEY, NAME VARCHAR(20) NOT NULL);
CREATE TABLE SHOP.ORDERS (N INTEGER PRIMARY KEY, ITEM INTEGER REFERENCES SHOP.ITEMS);
CREATE VIEW SHOP.ORDERED AS SELECT NAME, COUNT(*) AS TIMES FROM SHOP.ORDERS JOIN SHOP.ITEMS ON ITEM = ID GROUP BY NAME;
INSERT INTO SHOP.ITEMS VALUES (1, 'pen'), (2, 'ink');
INSERT INTO SHOP.ORDERS VALUES (10, 1);
GRANT SELECT ON SHOP.ORDERED TO BOB;
COMMIT;
SCRIPT DATABASE SCHEMA SHOP WITH DATA;
```

```
OK
OK
OK
OK
OK
OK
OK
OK
        PHASE | OBJECT_KIND                                                  | OBJECT_SCHEMA                                                | OBJECT_NAME                                                  | STATEMENT
--------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
            1 | SCHEMA                                                       | SHOP                                                         | NULL                                                         | CREATE SCHEMA SHOP
            1 | TABLE                                                        | SHOP                                                         | ITEMS                                                        | CREATE TABLE SHOP.ITEMS (ID INTEGER, NAME CHARACTER VARYING(20) CONSTRAINT SHOP.ITEMS_NOTNULL1 NOT NULL, CONSTRAINT SHOP.ITEMS_PRIMARY1 PRIMARY KEY (ID)) USING "rowstore"
            1 | TABLE                                                        | SHOP                                                         | ORDERS                                                       | CREATE TABLE SHOP.ORDERS (N INTEGER, ITEM INTEGER, CONSTRAINT SHOP.ORDERS_PRIMARY1 PRIMARY KEY (N)) USING "rowstore"
            1 | SCHEMA                                                       | NULL                                                         | NULL                                                         | SET SCHEMA 'ANN'
            1 | VIEW                                                         | SHOP                                                         | ORDERED                                                      | CREATE VIEW SHOP.ORDERED (NAME, TIMES) AS SELECT NAME, COUNT(*) AS TIMES FROM SHOP.ORDERS JOIN SHOP.ITEMS ON ITEM = ID GROUP BY NAME
            1 | GRANT                                                        | SHOP                                                         | ORDERED                                                      | GRANT SELECT ON TABLE SHOP.ORDERED TO BOB
            2 | ROW                                                          | SHOP                                                         | ITEMS                                                        | INSERT INTO SHOP.ITEMS (ID, NAME) VALUES (1, 'pen')
            2 | ROW                                                          | SHOP                                                         | ITEMS                                                        | INSERT INTO SHOP.ITEMS (ID, NAME) VALUES (2, 'ink')
            2 | ROW                                                          | SHOP                                                         | ORDERS                                                       | INSERT INTO SHOP.ORDERS (N, ITEM) VALUES (10, 1)
            3 | CONSTRAINT                                                   | SHOP                                                         | ORDERS_FOREIGN1                                              | ALTER TABLE SHOP.ORDERS ADD CONSTRAINT SHOP.ORDERS_FOREIGN1 FOREIGN KEY (ITEM) REFERENCES SHOP.ITEMS (ID) ON UPDATE NO ACTION ON DELETE NO ACTION
            3 | COMMIT                                                       | NULL                                                         | NULL                                                         | COMMIT
(11 rows)
```

## STANDARD

An extension. No part of ISO/IEC 9075 has a statement that writes a
database's definitions back as SQL. Its parts describe them as the rows
of the Information Schema, which SCRIPT DATABASE writes as the
statements of ISO/IEC 9075-2 and Turborel's own that made them.

## SEE ALSO

[BACKUP DATABASE](backup-database.md),
[SET SESSION AUTHORIZATION](set-session-authorization.md),
[ALTER USER](alter-user.md),
[Database Scripts](../27-scripts.md),
[Working in the turborel Command](../../client/02-turborel-commands.md#importing-and-exporting)
