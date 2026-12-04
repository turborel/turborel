# SET DATABASE

[Statements](README.md)

## NAME

SET DATABASE: change a database setting *(extension)*

## SYNOPSIS

```
<set database statement> ::=
    SET DATABASE <setting name> { = | TO } { <value specification> | DEFAULT }

<setting name> ::= <identifier> [ { . <identifier> }... ]
```

The `<value specification>` is a literal, USER, CURRENT_USER,
SESSION_USER or SYSTEM_USER, or, in a statement prepared, a `?`.

## DESCRIPTION

SET DATABASE sets the database's value of a setting, for every session,
and keeps it with the database's definitions, so it holds when the
database is opened again. DEFAULT gives the setting its default value
again. A setting's name is taken in any case. A session that set its own
value keeps it, over the database's.

When a change takes effect depends on the setting
(INFORMATION_SCHEMA.SETTINGS, TAKES_EFFECT). It is one of these:

- for each statement or transaction that begins after it
- for each connection the server takes after it
- when the server starts next or the database is next opened, which
  IS_PENDING then shows waiting
- for a few, only as the database is created in its directory, after
  which they are fixed, and never of a database kept in memory

[Appendix C](../../appendix/c-settings.md) lists every setting.

A node setting, marked *node* in Appendix C, is the node's own. It is
kept with the database but never logged, so each member of a group of
replicas has its own value. STORAGE.MAX_BYTES, the limit of the
database's bytes on disk, is one. DATABASE.READ_ONLY, which makes the
database refuse every change, is the database's, logged so every member
follows it, and SET DATABASE still runs while it is ON, so it is turned
off again, by the owner or a holder of OPERATOR
([Databases](../../operator/03-databases.md#a-read-only-database)).

## RULES

1. Its user is the database's owner, or holds the role OPERATOR and the
   setting is one of the operator's, DATABASE.READ_ONLY among them.
2. No transaction is active.
3. The setting exists, and is not one fixed once the database is
   created, nor one fixed at creation of a database kept in memory that
   holds a schema.
4. The value is of the setting's kind and range. A name it gives, of an
   engine, an index method, a hash function or encodings, is registered.
5. The setting is not one the host alone gives, as DATABASE.HOLD,
   DATABASE.HOLD_MESSAGE, BACKUP.TARGETS and USERS.PINNED are, whoever
   its user is
   ([Appendix C](../../appendix/c-settings.md#the-databases-settings)).
6. An ARCHIVE.TARGET given is empty, or a location the node's
   BACKUP.TARGETS allows, while it lists any
   ([Where backups may go](../../operator/10-backups.md#where-backups-may-go)).

## PRIVILEGES

The database's owner's, and of the operator's settings a user's granted
the role OPERATOR ([Running the database without the owner](../../operator/05-users.md#running-the-database-without-the-owner)).

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -104 | Its user is neither the database's owner nor a holder of OPERATOR |
| 42T01 | -104 | Its user holds OPERATOR, and the setting is neither one of the operator's nor one the host alone gives |
| 25000 | -917 | A transaction is active |
| 42000 | -103 | There is no such setting, or it is fixed once the database is created |
| 22000 | -301 | The value is not of the setting's kind or range, or names what is not registered |
| 42000 | -104 | The setting is one the host alone gives, and its user is the owner or holds OPERATOR |
| 42T02 | -104 | The setting is ARCHIVE.TARGET, and the node's BACKUP.TARGETS does not allow the location |

## EXAMPLES

Run by the database's owner, ANN:

```sql
SET DATABASE STATEMENT.TIMEOUT_MS = 60000;
SELECT SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'STATEMENT.TIMEOUT_MS';
COMMIT;
SET DATABASE STATEMENT.TIMEOUT_MS TO DEFAULT;
```

```
OK
 SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------
 60000                                                        | DATABASE
(1 row)
OK
OK
```

The SELECT began a transaction, so COMMIT ends it before SET DATABASE
runs again.

Run by BOB, who does not own the database:

```sql
SET DATABASE STATEMENT.TIMEOUT_MS = 1;
```

```
turborel: SQLCODE -104 (SQLSTATE 42000): only the database's owner runs SET DATABASE, and BOB is not it
```

## STANDARD

An extension: the standards define no settings.

## SEE ALSO

[SET](set-setting.md), [CREATE USER](create-user.md),
[Appendix C: Settings](../../appendix/c-settings.md),
[Settings](../../operator/04-settings.md)
