# Debugging Routines *(extension)*

[Contents](README.md)

A procedure, a function or a trigger written in SQL can be
run under a debugger. The debugger is another connection to the same
server. It attaches to the session that runs the routine and sets
breakpoints at lines of the routine's text. Each time that session
pauses, the debugger reads its call stack and each frame's parameters,
variables and cursors, and tells it how to go on. The `turborel` command
drives a debugger in this way, and so can any program on the client
library.

## Who may debug what

A connection attaches to the session of another connection of its own
user. The database's owner, and a user granted the role MONITOR
([Monitoring](../operator/11-monitoring.md#who-sees-what)), attach
to any connection's session, as they see every connection in
INFORMATION_SCHEMA.CONNECTIONS.

Attaching shows nothing by itself. The debugger sets breakpoints in,
pauses in and sees the variables of only the routines its user owns or
holds DEBUG on ([GRANT DEBUG](../sql/statements/grant-debug.md)). A
frame of any other routine is shown by its name alone.

## Two sessions

The session to debug tells its connection's ID with `\debug id`. Here
ANN's first session defines a procedure and learns its ID.

```sql
CREATE TABLE STAFF (ID INTEGER PRIMARY KEY, SALARY INTEGER);
INSERT INTO STAFF VALUES (1, 50000), (2, 60000);
CREATE PROCEDURE RAISE_PAY(IN PCT INTEGER) MODIFIES SQL DATA
BEGIN
  DECLARE N INTEGER DEFAULT 0;
  UPDATE STAFF SET SALARY = SALARY * (100 + PCT) / 100;
  SET N = (SELECT COUNT(*) FROM STAFF);
END;
COMMIT;
\debug id
```

```
OK
OK
OK
OK
This is connection 2.
```

ANN's second session attaches to it and sets a breakpoint at line 4 of
the procedure's text, its UPDATE. The breakpoint names the procedure by
its specific name, RAISE_PAY_1 here, as a routine's name may be
overloaded.

```sql
\debug attach 2
\debug break procedure RAISE_PAY 4
```

```
Attached to connection 2.
Breakpoint 1 at ANN.RAISE_PAY_1 line 4.
```

The first session calls the procedure. The session pauses as it comes
to line 4, and its CALL completes only once the debugger lets it go
on.

```sql
CALL RAISE_PAY(10);
```

```
OK
```

The debugger waits for the pause, at most 10 seconds here, and is shown
the call stack, the innermost frame first.

```sql
\debug wait 10
```

```
Paused at breakpoint 1.
#1 PROCEDURE ANN.RAISE_PAY line 4, column 3
    PCT INTEGER = 10
    N INTEGER = 0
```

`\debug step over` runs the UPDATE and pauses at the next statement.

```sql
\debug step over
\debug wait 10
```

```
Going on.
Paused.
#1 PROCEDURE ANN.RAISE_PAY line 5, column 3
    PCT INTEGER = 10
    N INTEGER = 0
```

`\debug continue` lets the session run to its next breakpoint, or here
to the end of its CALL, which completes in the first session. The
debugger detaches.

```sql
\debug continue
\debug detach
```

```
Going on.
Detached.
```

## Stepping

`\debug step` or `\debug step into` pauses at the next statement,
within a routine the statement invokes too. `\debug step over` pauses
at the next statement of the same frame, or of the one it returns to.
`\debug step out` pauses at the next statement of the frame this one
returns to. `\debug continue` runs to a breakpoint, and `\debug
interrupt` pauses a running session at its next statement.

A breakpoint may carry a condition over the frame's parameters and
variables, written as the rest of its line. It then pauses only where
the condition is true.

```
\debug break procedure RAISE_PAY 5 PCT > 5
```

`\debug breakpoints` lists the breakpoints, `\debug clear N` clears one,
and `\debug stack` shows the paused session's frames again. Each command
is in [Working in the turborel
Command](../client/02-turborel-commands.md#debugging-routines).

## When a pause ends by itself

A paused session holds what it holds, its locks among them. It waits for
its debugger at most DEBUGGER.PAUSE_TIMEOUT_MS, five minutes unless set
([Appendix C](../appendix/c-settings.md)). It then goes on by itself,
and its debugger is told it timed out. A cancel of its statement ends a
pause too. A debugger that detaches, or whose connection ends, lets its
session go on as if never debugged. A session that ends detaches its
debugger, which is told so.

## In a program

The client library's connection has a call for each command
([The Client Library](../client/03-library.md#debugging-routines)). The
messages they send are in [The Native Protocol](../client/05-protocol.md).

## See also

[GRANT DEBUG](../sql/statements/grant-debug.md), [Working in the
turborel Command](../client/02-turborel-commands.md#debugging-routines),
[The Client Library](../client/03-library.md#debugging-routines) and
[Routines](14-routines.md).

Next, [Indexes and Storage Engines](12-indexes-and-engines.md).
