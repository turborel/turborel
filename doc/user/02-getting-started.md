# Getting Started

[Contents](README.md)

## Connecting with `turborel`

With a server running ([Running the Server](../operator/02-turboreld.md)),
a user of the database connects to it with `turborel`, the command-line
client. A password is proved only over a Unix socket, a named pipe or
TLS, never over plain TCP, so a server of this machine is best reached
at its socket, and here it is started with one. The database is kept in
memory and owned by ANN. A program may instead embed the database and
run the same SQL in its own process
([The Embedded Library](../client/06-embedding.md)).

```
$ turboreld --memory --owner ann --set SERVER.SOCKET=/run/turborel/socket
password:
turboreld: listening at 127.0.0.1:7422, /run/turborel/socket
```

The client then connects at that socket.

```
$ turborel --socket /run/turborel/socket -U ann -W
password:
turborel 0.1.0, the command-line client
Copyright 2026, Turborel Inc.
Distributed under the BSD-2-Clause Plus Patent License.

Connected to turborel 0.1.0 at the socket /run/turborel/socket, as ANN.
End each statement with a semicolon; end of input (Ctrl-D) quits.

turborel>
```

On Windows the socket is a named pipe, as `\\.\pipe\turborel`. Over
TCP the client verifies the server's certificate by default. A database
kept in a directory gets a certificate authority of its own and TLS from
`turboreld --dir DB tls init`, and its server is then reached over TCP
trusting that authority, from this machine or another the certificate
names ([The turborel Command](../client/01-turborel.md#tls-by-mode),
[Connections](../operator/06-network.md#tls)).

```
$ turboreld --dir db tls init
$ turboreld --dir db
$ turborel -U ann -W --tls db/tls/ca.pem
```

Connecting with a password over plain TCP is refused before the password
is asked for.

`-W` asks for the password. Each statement runs once a semicolon ends
it, and it may go over many lines. The examples of this guide show a
null value as NULL, as the client shows it when run with `--null NULL`
([Conventions](../README.md#conventions)).

## A first schema

A user's tables are kept in a schema, named as the user.

```sql
CREATE SCHEMA AUTHORIZATION ANN;
CREATE TABLE DEPARTMENTS (CODE CHAR(3) PRIMARY KEY, NAME VARCHAR(30) NOT NULL);
CREATE TABLE EMPLOYEES (
    ID     INTEGER PRIMARY KEY,
    NAME   VARCHAR(30) NOT NULL,
    DEPT   CHAR(3) REFERENCES DEPARTMENTS,
    SALARY DECIMAL(9,2) CHECK (SALARY > 0));
INSERT INTO DEPARTMENTS VALUES ('ENG', 'Engineering'), ('OPS', 'Operations');
INSERT INTO EMPLOYEES VALUES (1, 'Ada', 'ENG', 7200), (2, 'Grace', 'ENG', 8100), (3, 'Edsger', 'OPS', 5400);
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

The tables say what they hold, and what they refuse
([Constraints](07-constraints.md)). Each employee has an ID of its own,
a name, a department that exists, and a salary above 0. COMMIT makes
the changes lasting.

## A first query

```sql
SELECT NAME, SALARY FROM EMPLOYEES WHERE DEPT = 'ENG' ORDER BY SALARY DESC;
SELECT D.NAME, COUNT(*) AS STAFF, AVG(E.SALARY) AS AVERAGE
  FROM DEPARTMENTS D JOIN EMPLOYEES E ON E.DEPT = D.CODE
 GROUP BY D.NAME ORDER BY D.NAME;
```

```
 NAME                           |      SALARY
--------------------------------+-------------
 Grace                          |     8100.00
 Ada                            |     7200.00
(2 rows)
 NAME                           |                STAFF |                                  AVERAGE
--------------------------------+----------------------+------------------------------------------
 Engineering                    |                    2 |                                7650.0000
 Operations                     |                    1 |                                5400.0000
(2 rows)
```

A column the query names, by a column of a table or by AS, is headed by
that name. One it does not name, as `COUNT(*)` written without AS, has an
empty heading. An exact number is shown to its type's scale. AVG of
DECIMAL(9,2) has four places after the point, so AVERAGE above shows
four, and a digit past them is dropped, not rounded. An approximate
number, REAL or DOUBLE PRECISION, is shown in E notation, 11 as 1.1E1
([Data Types](../sql/02-data-types.md)).

Here is what the tables refuse.

```sql
INSERT INTO EMPLOYEES VALUES (4, 'Barbara', 'XYZ', 6000);
```

```
turborel: SQLCODE -201 (SQLSTATE 23000): a row of ANN.EMPLOYEES references no row of ANN.DEPARTMENTS: FOREIGN KEY ANN.EMPLOYEES_FOREIGN1 [ISO/IEC 9075:1992 §11.8 GR2]
```

There is no department XYZ. An error gives its SQLCODE and SQLSTATE,
what is wrong, and the rule of the standard that says so
([Errors and Diagnostics](10-errors.md)).

## Ending a session

The end of input, Ctrl-D, ends the session. A transaction left open is
committed as the session ends, unless the setting SESSION.COMMIT_AT_END
is OFF ([Appendix C](../appendix/c-settings.md)). A transaction ended by
COMMIT or ROLLBACK leaves nothing to chance. A commit that fails as the
session ends is told, as any statement's failure is.

## See also

[The turborel Command](../client/01-turborel.md), [Running the
Server](../operator/02-turboreld.md), [CREATE
TABLE](../sql/statements/create-table.md) and
[SELECT](../sql/statements/select.md).

Next, [Concepts](03-concepts.md).
