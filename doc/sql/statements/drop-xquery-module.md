# DROP XQUERY MODULE

[Statements](README.md)

## NAME

DROP XQUERY MODULE: drop a registered XQuery module *(extension)*

## SYNOPSIS

```
<drop XQuery module statement> ::=
    DROP XQUERY MODULE <XQuery module name> <drop behavior>

<drop behavior> ::= RESTRICT | CASCADE
```

## DESCRIPTION

DROP XQUERY MODULE drops an XQuery module
[CREATE XQUERY MODULE](create-xquery-module.md) registered, and the
privileges on it.

A registered XQuery module that imported it as it was registered
depends on it, and so on through each that depends on that. So does a
view, a CHECK, a domain's constraint, an assertion, a trigger or a
routine whose query imports one of them. With RESTRICT the drop is
refused while anything depends on the one named. With CASCADE each that
does is dropped too. Of modules of one namespace that import one another
([ALTER XQUERY MODULE](alter-xquery-module.md)), the whole cycle is.

A generated column whose query imports one of them keeps it from being
dropped, even with CASCADE, as dropping it would change no value of the
column. That is dropped or altered first.

A schema's registered XQuery modules go with it
([DROP SCHEMA](drop-schema.md)). Dropping a registered XML Schema with
CASCADE drops the modules that import it.

DROP XQUERY MODULE runs within the session's transaction, so ROLLBACK
undoes it.

## RULES

1. A registered XQuery module of its name exists.
2. With RESTRICT, nothing depends on it.
3. The transaction is not READ ONLY.

## PRIVILEGES

The registered XQuery module's schema is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -103 | There is none of its name, or, with RESTRICT, something depends on it |
| 42000 | -104 | Its user does not own its schema |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

```sql
CREATE XQUERY MODULE NOTES_LIB AS 'module namespace n = "urn:notes"; declare function n:shout($s) { fn:upper-case($s) };';
CREATE XQUERY MODULE LOUD_LIB AS 'module namespace l = "urn:loud"; import module namespace n = "urn:notes"; declare function l:twice($s) { n:shout($s) };';
DROP XQUERY MODULE NOTES_LIB RESTRICT;
DROP XQUERY MODULE NOTES_LIB CASCADE;
DROP XQUERY MODULE LOUD_LIB RESTRICT;
```

```
OK
OK
turborel: SQLCODE -103 (SQLSTATE 42000): registered XQuery module ANN.LOUD_LIB depends on registered XQuery module ANN.NOTES_LIB, so it is dropped only with CASCADE (at character 19)
OK
turborel: SQLCODE -103 (SQLSTATE 42000): there is no registered XQuery module ANN.LOUD_LIB (at character 19)
```

LOUD_LIB went with NOTES_LIB, as it imports it.

## STANDARD

An extension: [ISO/IEC 9075-14:2006 draft] has no statement of XQuery
modules. XQuery 1.0 §5.2.5 leaves where a module import finds its
modules to the implementation, and this statement is Turborel's. See
[CONFORMANCE.md](../../../CONFORMANCE.md#sqlxml).

## SEE ALSO

[CREATE XQUERY MODULE](create-xquery-module.md),
[ALTER XQUERY MODULE](alter-xquery-module.md),
[XML Values](../20-xquery.md#xquery-modules), [DROP SCHEMA](drop-schema.md)
