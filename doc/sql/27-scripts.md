# Database Scripts

[Contents](README.md)

A database's script is the SQL that makes it again, statement by
statement. [SCRIPT DATABASE](statements/script-database.md) gives it as
rows, which any client reads as a query's, and the command-line
client's `\dump` writes it to a file. Run by the owner of an empty
database, the script makes one that holds the same schemas, objects,
users, privileges and settings, and with its rows the same data. It is
read while the database serves, in one snapshot, as a backup is, and
unlike a backup it is text, read by people and by any release that
reads the statements it holds.

The examples run in order, as ANN, the database's owner, beside the
user BOB.

```sql
CREATE SCHEMA SHOP;
CREATE TABLE SHOP.ITEMS (ID INTEGER PRIMARY KEY, NAME VARCHAR(20) NOT NULL);
CREATE TABLE SHOP.ORDERS (N INTEGER PRIMARY KEY, ITEM INTEGER REFERENCES SHOP.ITEMS);
INSERT INTO SHOP.ITEMS VALUES (1, 'pen'), (2, 'ink');
INSERT INTO SHOP.ORDERS VALUES (10, 1);
COMMIT;
```

```
OK
OK
OK
OK
OK
OK
```

## What a script holds

Each row of a script is a statement, with the phase it runs in, what it
makes, and where. Phase 1 makes the database's users, roles and
settings, its schemas and every object a table's rows go in, and grants
the privileges on them. Phase 2 holds the rows. Phase 3 adds what checks
or reads the rows, as foreign keys, indexes, triggers and assertions,
what is made of the rows, as property graphs, and the comments.

```sql
SCRIPT DATABASE SCHEMA SHOP;
COMMIT;
```

```
        PHASE | OBJECT_KIND                                                  | OBJECT_SCHEMA                                                | OBJECT_NAME                                                  | STATEMENT
--------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
            1 | SCHEMA                                                       | SHOP                                                         | NULL                                                         | CREATE SCHEMA SHOP
            1 | TABLE                                                        | SHOP                                                         | ITEMS                                                        | CREATE TABLE SHOP.ITEMS (ID INTEGER, NAME CHARACTER VARYING(20) CONSTRAINT SHOP.ITEMS_NOTNULL1 NOT NULL, CONSTRAINT SHOP.ITEMS_PRIMARY1 PRIMARY KEY (ID)) USING "rowstore"
            1 | TABLE                                                        | SHOP                                                         | ORDERS                                                       | CREATE TABLE SHOP.ORDERS (N INTEGER, ITEM INTEGER, CONSTRAINT SHOP.ORDERS_PRIMARY1 PRIMARY KEY (N)) USING "rowstore"
            3 | CONSTRAINT                                                   | SHOP                                                         | ORDERS_FOREIGN1                                              | ALTER TABLE SHOP.ORDERS ADD CONSTRAINT SHOP.ORDERS_FOREIGN1 FOREIGN KEY (ITEM) REFERENCES SHOP.ITEMS (ID) ON UPDATE NO ACTION ON DELETE NO ACTION
            3 | COMMIT                                                       | NULL                                                         | NULL                                                         | COMMIT
(5 rows)
OK
```

A statement the database kept as written, as a view's query or a
routine's body, is written as it was, after a SET SCHEMA of the schema
its unqualified names were resolved in. Each other is written as a
user would write it, in the statements of the
[Statements](statements/README.md) pages.

## The order

The statements come in an order that runs. Each comes after those that
make what it needs, so a view follows the tables it reads, a routine
the routines it calls, and a table the types, domains and sequences of
its columns. Statements that need nothing of each other keep the order
the database made them in, so a script is the same each time it is
taken of the same database. A foreign key is added by ALTER TABLE after
every table and its rows, so tables that reference each other, as an
order and its lines may, are made in either order with their rows.

## Whose objects

The script is run by the owner of the database it makes. An object of
another user is made after `SET SESSION AUTHORIZATION` of that user, a
grant after that of its grantor, and a role's object after `SET ROLE`,
so each is owned and granted as it was. The owner is then set back by
its name, which is the name of whoever runs the script. A COMMIT comes
before each change, as a session's user changes between transactions.

## Users and passwords

A script writes no password, nor what a password is checked against. A
verifier in a file that is copied and kept could be guessed at away
from the server, which no password should allow. Each user is made
again with its other properties, and signs in by a certificate alone.
One that signed in by a password is given one again by the database's
owner, or a holder of USER_ADMIN that manages it, by SIGN IN BY.

```sql
ALTER USER BOB SIGN IN BY PASSWORD 'new secret';
```

```
OK
```

## Rows

WITH DATA writes each row of each table as an INSERT, in phase 2. A
generated column is left out, and computed again as the row goes in,
and an identity's value is kept by OVERRIDING SYSTEM VALUE. So is each
value the system drew, a node's or edge's identity and a typed table's
self-referencing column's, so the rows that refer to them still do. A
sequence's next value is set, and so is each identity's and each
generator's of drawn values, so the copy goes on from where the
database was.

```sql
SCRIPT DATABASE SCHEMA SHOP WITH DATA;
```

```
        PHASE | OBJECT_KIND                                                  | OBJECT_SCHEMA                                                | OBJECT_NAME                                                  | STATEMENT
--------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
            1 | SCHEMA                                                       | SHOP                                                         | NULL                                                         | CREATE SCHEMA SHOP
            1 | TABLE                                                        | SHOP                                                         | ITEMS                                                        | CREATE TABLE SHOP.ITEMS (ID INTEGER, NAME CHARACTER VARYING(20) CONSTRAINT SHOP.ITEMS_NOTNULL1 NOT NULL, CONSTRAINT SHOP.ITEMS_PRIMARY1 PRIMARY KEY (ID)) USING "rowstore"
            1 | TABLE                                                        | SHOP                                                         | ORDERS                                                       | CREATE TABLE SHOP.ORDERS (N INTEGER, ITEM INTEGER, CONSTRAINT SHOP.ORDERS_PRIMARY1 PRIMARY KEY (N)) USING "rowstore"
            2 | ROW                                                          | SHOP                                                         | ITEMS                                                        | INSERT INTO SHOP.ITEMS (ID, NAME) VALUES (1, 'pen')
            2 | ROW                                                          | SHOP                                                         | ITEMS                                                        | INSERT INTO SHOP.ITEMS (ID, NAME) VALUES (2, 'ink')
            2 | ROW                                                          | SHOP                                                         | ORDERS                                                       | INSERT INTO SHOP.ORDERS (N, ITEM) VALUES (10, 1)
            3 | CONSTRAINT                                                   | SHOP                                                         | ORDERS_FOREIGN1                                              | ALTER TABLE SHOP.ORDERS ADD CONSTRAINT SHOP.ORDERS_FOREIGN1 FOREIGN KEY (ITEM) REFERENCES SHOP.ITEMS (ID) ON UPDATE NO ACTION ON DELETE NO ACTION
            3 | COMMIT                                                       | NULL                                                         | NULL                                                         | COMMIT
(8 rows)
```

WITH DATA FILES writes, in place of each table's INSERTs, the query of
its rows, for a client to write to a file. `\dump` with `csv` or `text`
does that, and imports each file back in the script
([Working in the turborel Command](../client/02-turborel-commands.md#importing-and-exporting)).

## Taken while the database serves

A script is read in one snapshot, as one query is. Writers go on and
are not held up, and the script holds each transaction committed before
it began and no other, so its rows agree with each other as the
database's did at that moment. A sequence value taken after that moment
is not in the script, and the copy skips it, as a sequence skips a
value whose transaction rolled back.

## Rules

1. Only the database's owner, or a holder of the role BACKUP, takes a
   script.
2. The schemas SCHEMA names are in the database, each named once.
3. SCRIPT DATABASE gives rows, and runs where a query may.

## Standard

An extension. No part of ISO/IEC 9075 writes a database back as SQL.
The statements a script holds are those of ISO/IEC 9075-2, and of
Turborel where it adds objects of its own.

## See also

[SCRIPT DATABASE](statements/script-database.md),
[BACKUP DATABASE](statements/backup-database.md),
[Backups and Recovery](../operator/10-backups.md)
