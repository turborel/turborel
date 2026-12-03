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

ANN's second session attaches to it, reads the procedure's text with
its lines numbered, and sets a breakpoint at line 4, its UPDATE. The
text and the breakpoint name the procedure by its specific name,
RAISE_PAY_1 here, as a routine's name may be overloaded.
INFORMATION_SCHEMA.ROUTINES.ROUTINE_TEXT holds the same text, and
TRIGGERS.TRIGGER_TEXT a trigger's, each shown only to a user who may
debug it.

```sql
\debug attach 2
\debug text procedure RAISE_PAY
\debug break procedure RAISE_PAY 4
```

```
Attached to connection 2.
ANN.RAISE_PAY_1:
  1  CREATE PROCEDURE RAISE_PAY(IN PCT INTEGER) MODIFIES SQL DATA
  2  BEGIN
  3    DECLARE N INTEGER DEFAULT 0;
  4    UPDATE STAFF SET SALARY = SALARY * (100 + PCT) / 100;
  5    SET N = (SELECT COUNT(*) FROM STAFF);
  6  END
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

The debugger waits for the pause and is shown the call stack, the
innermost frame first. Given seconds, as in `\debug wait 10`, it waits
at most that long and says so if no event came.

```sql
\debug wait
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
\debug wait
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
debugger detaches, and another may attach at once.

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

The session judges the condition itself, each time it comes to the
line, over the values its frame then holds. Where the condition is not
true the session goes on at once, and the debugger hears nothing. A
condition that cannot be judged there, as one that names a variable not
in scope or divides by zero, pauses the session all the same. The
stack then says why, with the error, so a wrong condition is seen
rather than never true. The condition is evaluated with the privileges
of the debugger's user, and pauses in nothing it invokes.

Each pause is numbered, from 1. A step or a continue goes to the pause
the session is in when it is sent, and one sent to a pause that has
ended, as one that timed out, is refused. So it never lets a later
pause go. The `turborel` command reads the stack before each step or
continue and resumes the pause it shows.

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
session go on at once, as if never debugged. A breakpoint whose
condition is not true makes no pause, so nothing waits and nothing
times out there. A session that ends detaches its
debugger, which is told so. Its `\debug detach` after that succeeds
all the same, as it cannot know whether the end came first.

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
