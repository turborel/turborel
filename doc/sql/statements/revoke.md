# REVOKE

[Statements](README.md)

## NAME

REVOKE: take privileges, or roles, away

## SYNOPSIS

```
<revoke statement> ::= <revoke privilege statement> | <revoke role statement>
    | <revoke schema privilege statement>

<revoke privilege statement> ::=
    REVOKE [ GRANT OPTION FOR ] <privileges> ON <object name>
    FROM <grantee> [ { , <grantee> }... ]
    [ GRANTED BY <grantor> ] <drop behavior>

<revoke role statement> ::=
    REVOKE [ ADMIN OPTION FOR ] <role name> [ { , <role name> }... ]
    FROM <grantee> [ { , <grantee> }... ]
    [ GRANTED BY <grantor> ] <drop behavior>

<revoke schema privilege statement> ::=
    REVOKE [ GRANT OPTION FOR ] <privileges> ON <schema object set>
    FROM <grantee> [ { , <grantee> }... ]
    [ GRANTED BY <grantor> ] <drop behavior>

<drop behavior> ::= CASCADE | RESTRICT
```

The `<privileges>`, `<object name>`, `<schema object set>`, `<grantee>`
and `<grantor>` are those of [GRANT](grant.md).

## DESCRIPTION

REVOKE takes from each grantee the privileges its user granted it on
the object. GRANT OPTION FOR takes only the grant option, leaving the
privileges. A privilege another user granted the grantee is not taken.

What a privilege taken leaves without the privileges it needs is
abandoned. That is a privilege the grantee granted on, by the grant
option it loses. It is also a view, a constraint, an assertion, a domain
constraint or a trigger of the grantee's that needs the privilege. A
trigger needs TRIGGER on its table, SELECT on it if the trigger names a
transition variable or table, and those its action's statements need.
A function or procedure of a schema whose
owner loses a privilege its body needs, or EXECUTE on a routine its body
invokes, is abandoned too, with what invokes it. A routine of a module
goes with its module, and what invokes a module's routine needs EXECUTE
on the module ([CREATE MODULE](create-module.md)). RESTRICT refuses the
revoke (SQLSTATE 2B000) if anything would be abandoned. CASCADE
destroys what is abandoned, and what that abandons in turn.

A generated column whose generation expression names a domain or a
collation is lost when its table's schema's owner loses USAGE on it.
RESTRICT refuses the revoke, and CASCADE drops the column first, as ALTER
TABLE DROP COLUMN with CASCADE drops it. A revoke that would leave a
table no column is refused before it drops any. If the revoke fails after
one is dropped, the transaction can only roll back.

USAGE taken on a collation leaves some schemas' owners without it. A
column or domain of such a schema that is of the collation is impacted.
RESTRICT refuses the revoke (SQLSTATE 2B000), and CASCADE makes it of the
default collation, each table's rows copied and its indexes built again,
as ALTER TABLE does. That can take as long, and it fails if a constraint
no longer holds of the rows. A table whose foreign key references one
reverted is checked again. The schema's views and constraints that name
the collation in COLLATE are abandoned.

USAGE taken on a distinct type, or EXECUTE on one of its functions,
abandons what needs it. A column of a schema whose owner is left without
USAGE on the type is lost if it is of the type, an array of it, or a type
based on it, and so is a generated column that names the type or invokes
one of its functions. A view, constraint or assertion that does is
abandoned. RESTRICT refuses the revoke (SQLSTATE 2B000), and CASCADE
drops each lost column first, as ALTER TABLE DROP COLUMN with CASCADE
drops it, then what is abandoned. A revoke that would drop every column
of a table is refused before it drops any.

USAGE taken on a registered XML Schema abandons the grants the grantee
made by the grant option it loses, and, of a schema whose owner it
leaves without USAGE, what [DROP XML SCHEMA](drop-xml-schema.md) with
CASCADE would drop. RESTRICT refuses the revoke (SQLSTATE 2B000), and
CASCADE drops them as DROP XML SCHEMA with CASCADE does. A column,
domain or user-defined type of an XML type of XMLSCHEMA of it is
dropped by nothing, so it refuses the revoke even with CASCADE
(SQLSTATE 2B000).

USAGE taken on a registered XQuery module abandons, as on a registered
XML Schema, the grants the grantee made by the grant option it loses,
and, of a schema whose owner it leaves without USAGE, what
[DROP XQUERY MODULE](drop-xquery-module.md) with CASCADE would drop.
RESTRICT refuses the revoke (SQLSTATE 2B000), and CASCADE drops them as
DROP XQUERY MODULE with CASCADE does.

USAGE on the character set SQL_TEXT is never taken. PUBLIC holds it
without grant option, of the grantor "_SYSTEM", so no user has granted
it, and a REVOKE of it finds nothing to take and completes with the
warning SQLSTATE 01006.

A privilege named that its user had not granted the grantee is not
taken, and the statement completes with the warning SQLSTATE 01006.

The revoker is the grantor GRANT would be, the session's user or, with
GRANTED BY CURRENT_ROLE, its role.

REVOKE of roles takes each role from each grantee, as the revoker
granted it. ADMIN OPTION FOR takes only the admin option, leaving the
role. The revoker holds each role WITH ADMIN OPTION. A grant of the role
the grantee made by the admin option it loses is abandoned, unless the
grantee holds the admin option another way. So is a privilege a role
granted that it held only through a role it no longer has, and what
needs that privilege, as for privileges taken. RESTRICT refuses the
revoke (SQLSTATE 2B000) if a privilege or an object would be abandoned,
and leaves an abandoned grant of a role as it is. CASCADE destroys what
is abandoned, grants of roles among them.

USER_ADMIN *(extension)* is revoked by the database's owner alone, as no
one holds it WITH ADMIN OPTION. The owner's REVOKE takes the grant
whichever owner made it, so a new owner revokes what the former owner
granted. OPERATOR is revoked so too, and MONITOR and BACKUP by the owner
and by a holder of USER_ADMIN from the users it manages, whoever granted
them. The holder's power ends at its next statement ([Managing users
without the owner](../../operator/05-users.md#managing-users-without-the-owner)).
REPLICATION_ADMIN *(extension)* is revoked so too, and its holder's next
change of the replica group is refused ([Managing replication without
the owner](../../operator/05-users.md#managing-replication-without-the-owner)).

REVOKE on a schema object set *(extension)* names the tables, views or
sequence generators of a schema. ON ALL revokes on each the schema
holds now, as a REVOKE naming it does. ON FUTURE takes the grants on
the schema's future objects the revoker made, or their grant option
alone, so objects created after it take those privileges no more. It
leaves the privileges objects already took, which REVOKE ON ALL or a
REVOKE naming the object takes. A grant on future objects made by the
grant option lost is abandoned, so RESTRICT refuses and CASCADE takes
it too. IN ALL SCHEMAS and IN SCHEMAS OWNED BY take the grants on every
schema's future objects, or on those of the schemas an identifier owns,
in the same way, and leave what objects took. A user whose schemas'
future objects are granted on is dropped only once those grants are
revoked, and a role dropped takes the grants on its schemas' with it.

REVOKE runs within the session's transaction, so ROLLBACK undoes it.

## RULES

1. The object exists, as for [GRANT](grant.md), and each role named exists.
2. With RESTRICT, nothing is abandoned, and no column or domain is impacted.
3. Of GRANTED BY CURRENT_USER, the session has a current user. Of
   GRANTED BY CURRENT_ROLE, it has set a role.
4. The transaction is not READ ONLY.
5. Of a schema object set, the schema exists, if it names one, and the
   privileges are those GRANT takes of one.

## PRIVILEGES

None of privileges, as a user revokes only what it granted. Of roles, the
revoker holds each WITH ADMIN OPTION. Of USER_ADMIN, REPLICATION_ADMIN
and OPERATOR it is the database's owner, and of MONITOR and BACKUP the
owner or a holder of USER_ADMIN.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | No `<drop behavior>` is written, or the statement is not written as the synopsis shows |
| 42000 | -103 | A rule above is broken |
| 42000 | -104 | The revoker holds a role named not WITH ADMIN OPTION, or revokes USER_ADMIN, REPLICATION_ADMIN or OPERATOR and is not the database's owner, or MONITOR or BACKUP and is neither the owner nor a holder of USER_ADMIN |
| 42T01 | -104 | A holder of USER_ADMIN revokes MONITOR or BACKUP from a user it does not manage |
| 2B000 | -103 | RESTRICT, and a privilege, view, constraint, assertion, trigger or routine would be abandoned, a column or domain of a schema left without USAGE is of the collation, a grant of USAGE on the sequence generator, the registered XML Schema or the registered XQuery module, or a registered XML Schema or XQuery module using it, would be abandoned, or a column, view, constraint, generated column or grant would be lost or abandoned with a privilege on a distinct type or its function |
| 23000 | -201 | A constraint no longer holds of the rows of a table reverted |
| 25000 | -917 | The transaction is READ ONLY |
| 3F000 | -103 | The schema of a schema object set does not exist |
| 2B000 | -103 | RESTRICT, and a grant on future objects, of one schema or of many, would be abandoned |
| 01006 | 0 | Not an error: a privilege named was not granted, and is not taken |

## EXAMPLES

The examples go on from the privileges of [GRANT](grant.md). BOB holds
SELECT on STAFF with grant option, granted SELECT to CAROL, and has a
view STAFF_NAMES of STAFF. Run by ANN:

```sql
REVOKE SELECT ON STAFF FROM BOB RESTRICT;
REVOKE GRANT OPTION FOR SELECT ON STAFF FROM BOB CASCADE;
SELECT GRANTOR, GRANTEE, PRIVILEGE_TYPE, IS_GRANTABLE FROM INFORMATION_SCHEMA.TABLE_PRIVILEGES
    WHERE TABLE_NAME = 'STAFF' AND PRIVILEGE_TYPE = 'SELECT' AND GRANTEE <> 'ANN' ORDER BY 2;
REVOKE SELECT ON STAFF FROM BOB CASCADE;
SELECT COUNT(*) FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_NAME = 'STAFF_NAMES';
REVOKE DELETE ON STAFF FROM BOB RESTRICT;
```

```
turborel: SQLCODE -103 (SQLSTATE 2B000): REVOKE ... RESTRICT would abandon a privilege BOB granted CAROL on ANN.STAFF [ISO/IEC 9075-2:2023 §12.7 GR12q; ISO/IEC 9075:1992 §11.37 SR18]
OK
 GRANTOR                                                      | GRANTEE                                                      | PRIVILEGE_TYPE                                               | IS_GRANTABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 ANN                                                          | BOB                                                          | SELECT                                                       | NO
(1 row)
OK

----------------------
                    0
(1 row)
OK, with a warning: SQLSTATE 01006
```

Taking BOB's grant option took CAROL's SELECT, which BOB had granted.
Taking BOB's SELECT took BOB's view. ANN had granted BOB no DELETE.

Of a collation, ANN made FOLD, `FOR SQL_TEXT FROM CASE_INSENSITIVE NO
PAD`, and granted BOB USAGE on it. BOB's table FRIENDS has a column N of
it, unique, holding Bob. Run by ANN:

```sql
REVOKE USAGE ON COLLATION ANN.FOLD FROM BOB RESTRICT;
REVOKE USAGE ON COLLATION ANN.FOLD FROM BOB CASCADE;
COMMIT;
```

```
turborel: SQLCODE -103 (SQLSTATE 2B000): revoking USAGE on ANN.FOLD impacts BOB.FRIENDS, which is of it: revoke it with CASCADE [ISO/IEC 9075-2:2023 §12.7 GR12q]
OK
OK
```

Then by BOB:

```sql
SELECT COLLATION FOR (N) FROM FRIENDS;
SELECT COUNT(*) FROM FRIENDS WHERE N = 'BOB';
INSERT INTO FRIENDS VALUES ('bob');
```

```

--------------------------------------------------------------
 SQL_TEXT
(1 row)

----------------------
                    0
(1 row)
OK
```

N compares by the default collation now, so 'bob' is not Bob.

Of roles, ANN granted SENIOR to BOB WITH ADMIN OPTION, and BOB granted
it to CAROL by that option ([GRANT](grant.md)). Run by ANN:

```sql
REVOKE SENIOR FROM BOB CASCADE;
COMMIT;
```

```
OK
OK
```

CAROL's grant, made by the admin option BOB lost, was abandoned and
destroyed with it:

```sql
SET ROLE 'SENIOR';
```

```
turborel: SQLCODE -104 (SQLSTATE 0P000): no role SENIOR is granted to CAROL or to PUBLIC [ISO/IEC 9075-2:2023 §19.3 GR3, GR4]
```

### USAGE on the character set

Run by ANN, who granted USAGE on SQL_TEXT to no one, as no one can:

```sql
REVOKE GRANT OPTION FOR USAGE ON CHARACTER SET SQL_TEXT FROM BOB RESTRICT;
REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM CAROL CASCADE;
REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM PUBLIC RESTRICT;
COMMIT;
SELECT GRANTOR, GRANTEE, IS_GRANTABLE FROM INFORMATION_SCHEMA.USAGE_PRIVILEGES
    WHERE OBJECT_TYPE = 'CHARACTER SET' ORDER BY 1, 2;
```

```
OK, with a warning: SQLSTATE 01006
OK, with a warning: SQLSTATE 01006
OK, with a warning: SQLSTATE 01006
OK
 GRANTOR                                                      | GRANTEE                                                      | IS_GRANTABLE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 _SYSTEM                                                      | PUBLIC                                                       | NO
(1 row)
```

PUBLIC's USAGE stays, so every user still uses SQL_TEXT.

### Privileges on a schema's future objects

The examples go on from those of GRANT on ANN's future tables. ANN
granted BOB SELECT on them WITH GRANT OPTION, and BOB granted CAROL
SELECT by it. PROJECTS took both. Run by ANN *(extension)*:

```sql
REVOKE SELECT ON FUTURE TABLES IN SCHEMA ANN FROM BOB RESTRICT;
REVOKE SELECT ON FUTURE TABLES IN SCHEMA ANN FROM BOB CASCADE;
CREATE TABLE MILESTONES (ID INTEGER);
COMMIT;
SELECT COUNT(*) FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES;
```

```
turborel: SQLCODE -103 (SQLSTATE 2B000): it abandons a privilege BOB granted CAROL on schema ANN's future tables: revoke it with CASCADE (at character 41)
OK
OK
OK

----------------------
                    0
(1 row)
```

Then by CAROL:

```sql
SELECT TITLE FROM ANN.PROJECTS;
SELECT ID FROM ANN.MILESTONES;
```

```
 TITLE
------------------------------------------
 Atlas
(1 row)
turborel: SQLCODE -104 (SQLSTATE 42000): CAROL has no SELECT privilege on ANN.MILESTONES [X3.135-1986 §5.25 SR1; X3.135-1986 §6.6 SR3] (at character 15)
```

PROJECTS keeps the privileges it took. MILESTONES came after the revoke,
so it took none.

### Privileges on every schema's future objects

The examples go on from those of GRANT on every schema's future tables.
ANN granted CAROL SELECT on them, and INSERT on those of BOB's schemas,
and ORDERS, in BOB's schema LEDGER made after, took both. Run by ANN
*(extension)*:

```sql
REVOKE INSERT ON FUTURE TABLES IN SCHEMAS OWNED BY BOB FROM CAROL RESTRICT;
COMMIT;
```

```
OK
OK
```

Then by BOB:

```sql
CREATE TABLE LEDGER.RETURNS (ID INTEGER);
COMMIT;
```

```
OK
OK
```

Then by CAROL:

```sql
INSERT INTO LEDGER.ORDERS VALUES (2, 'Desk');
INSERT INTO LEDGER.RETURNS VALUES (1);
SELECT COUNT(*) FROM LEDGER.RETURNS;
```

```
OK
turborel: SQLCODE -104 (SQLSTATE 42000): CAROL has no INSERT(ID) privilege on LEDGER.RETURNS [X3.135-1986 §8.7 SR1; X3.135-1986 §6.6 SR3] (at character 12)

----------------------
                    0
(1 row)
```

ORDERS keeps the INSERT it took. RETURNS came after the revoke, so it
took SELECT alone, from the grant on every schema's future tables.

## STANDARD

ISO/IEC 9075:1992 §11.37. Of a collation or a character set it is
ISO/IEC 9075-2:2023 §12.7, as SQL-92 has no rule for a column of one.
Of a sequence generator, which SQL-92 lacks, it is the same. Of a
registered XML Schema, whose USAGE ISO/IEC 9075-14:2006 draft leaves to
the implementation [ISO/IEC 9075-14:2006 draft §4.7.1], it is as of a
sequence generator. Of a registered XQuery module, an extension, it is
as of a registered XML Schema. SQL-86 has no REVOKE. ISO/IEC
9075-2:2023 §12.7 GR12h loses a generated column only when its generation expression loses
EXECUTE on a routine. Losing it over USAGE on a domain or collation is
Turborel's reading, as the expression would no longer bind. REVOKE of
roles is ISO/IEC 9075-2:2023 §12.7 (Feature T331), and GRANTED BY §12.8
(T332). The roles of every database, USER_ADMIN, REPLICATION_ADMIN,
OPERATOR, MONITOR and BACKUP, and their revoke whoever granted them, are
an extension, and so is REVOKE on a schema object set (RULES.md D3030), with its scopes of many schemas
(RULES.md D3250).

## SEE ALSO

[GRANT](grant.md), [GRANT DEBUG](grant-debug.md), [DROP USER](drop-user.md),
[DROP ROLE](drop-role.md), [DROP COLLATION](drop-collation.md),
[DROP XML SCHEMA](drop-xml-schema.md), [DROP XQUERY MODULE](drop-xquery-module.md)
