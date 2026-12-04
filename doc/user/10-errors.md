# Errors and Diagnostics

[Contents](README.md)

## SQLCODE and SQLSTATE

Every statement completes with an SQLCODE and an SQLSTATE. The client
shows a warning or an error with both, what is wrong, and, in brackets,
the rule of the standard that says so.

```
turborel: SQLCODE -103 (SQLSTATE 42000): table ANN.NOPE is not defined [X3.135-1986 §5.4 SR5] (at character 14)
```

The SQLCODE says the kind of failure. These are the common ones.

- -101 to -103, a statement not written right.
- -104, a privilege not held.
- -201, a constraint broken.
- -301, a value that does not fit.
- -900, valid SQL that Turborel does not process.
- -911, a conflict with another transaction
  ([Conflicts](06-transactions.md#conflicts)).
- -917, a statement the transaction's state refuses, as a change in a
  READ ONLY transaction or in a database made read only (SQLSTATE 25006).
- -918, a resource spent, the memory budget or the storage limit of the
  database or of a member of its group (SQLSTATE 53100), so the change
  is refused while queries go on
  ([A storage limit](../operator/03-databases.md#a-storage-limit)).

The SQLSTATE is the standard's code of the condition.
[Appendix A](../appendix/a-sqlstate.md) lists them all.

A statement that completes with a warning, SQLSTATE class 01, did its
work, and its SQLCODE is 0. The client shows the warning after the OK,
as `OK, with a warning: SQLSTATE 01007`, or after a query's count of
rows. An UPDATE or DELETE of no row, or a FETCH past the last row,
completes with no data, SQLCODE 100 and SQLSTATE 02000, and the client
shows `no data`.

A statement that fails is undone, and the transaction goes on, unless
the failure rolls it back, as a COMMIT refused does (SQLSTATE class 40).
A COMMIT in doubt (SQLCODE -922, SQLSTATE 08007) is neither. The
database could not make it durable, or could not tell whether its log
holds it, and decides it when it is opened again from its log.

## Where an error is placed

An error of a statement's text gives where in it the error is. `(at
character 14)` counts from 0 at the statement's first character, so the
15th is the one meant. Here that is NOPE, of `SELECT * FROM NOPE`.

## GET DIAGNOSTICS

A program reads a statement's outcome, as its SQLSTATE, the message and
the constraint broken, by [GET
DIAGNOSTICS](../sql/statements/get-diagnostics.md).

## See also

[Appendix A: SQLSTATE and SQLCODE](../appendix/a-sqlstate.md), [GET
DIAGNOSTICS](../sql/statements/get-diagnostics.md) and
[Transactions](06-transactions.md).

Next, [Debugging Routines](11-debugging.md).
