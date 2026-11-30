# DROP VECTOR DISTANCE FUNCTION

[Statements](README.md)

## NAME

DROP VECTOR DISTANCE FUNCTION: drop a distance function *(extension)*

## SYNOPSIS

```
<drop distance function statement> ::=
    DROP VECTOR DISTANCE FUNCTION <schema qualified routine name> <drop behavior>

<drop behavior> ::= CASCADE | RESTRICT
```

## DESCRIPTION

DROP VECTOR DISTANCE FUNCTION drops a function
[CREATE VECTOR DISTANCE FUNCTION](create-vector-distance-function.md)
defined, as [DROP FUNCTION](drop-routine.md) drops it, with the
privileges on it. VECTOR_DISTANCE no longer names it. It runs within
the session's transaction, so ROLLBACK undoes it.

## RULES

1. The function exists, and its user owns its schema.
2. With RESTRICT, no view, constraint, trigger or routine calls
   VECTOR_DISTANCE by it. With CASCADE, what does is dropped too.
3. The transaction is not READ ONLY.

## PRIVILEGES

The function's schema is its user's.

## ERRORS

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 42000 | -102 | No `<drop behavior>` is written |
| 42000 | -103 | There is no such function, or a rule above is broken |
| 42000 | -104 | Its user does not own the function's schema |
| 25000 | -917 | The transaction is READ ONLY |

## EXAMPLES

The example continues
[CREATE VECTOR DISTANCE FUNCTION](create-vector-distance-function.md)'s:

```sql
DROP VECTOR DISTANCE FUNCTION CHESSBOARD RESTRICT;
SELECT VECTOR_DISTANCE(P, '[0, 0]', CHESSBOARD) FROM POINTS;
```

```
OK
turborel: SQLCODE -301 (SQLSTATE 22000): unknown metric or distance function CHESSBOARD
```

## STANDARD

An extension: no standard defines a distance function of vectors.

## SEE ALSO

[CREATE VECTOR DISTANCE FUNCTION](create-vector-distance-function.md),
[DROP ROUTINE](drop-routine.md), [Vectors](../14-vectors.md)
