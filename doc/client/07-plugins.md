# Plug-ins

[Contents](README.md)

An external plug-in is a program of another party that the database runs
as processes of its own and speaks to over their standard input and
output, in the plug-in protocol. Its manifest declares the objects it
brings, and [CREATE EXTENSION](../sql/statements/create-extension.md)
makes them the database's as an installed extension ([Kinds of
Plug-in](10-plugins-kinds.md)). They are of twenty-one kinds.

- Functions, aggregates, table functions and procedures.
- Vector metrics, vector quantizers and embedding models.
- Authentication mechanisms, credentials and sinks of events.
- Backup targets and partition strategies.
- Full-text rankings and languages of full-text search.
- Collations, system tables, XQuery functions and data types.
- Storage engines and index methods.
- Optimizer rules.

A plug-in may be written in any language. One that crashes, hangs or
misbehaves fails its call and nothing else, as it shares no memory with
the database.

A program that embeds the database may instead register plug-ins of
Rust in its own process ([The Embedded Library](06-embedding.md)).
[Writing a Plug-in](08-plugins-sdk.md) walks through a plug-in's project
from start to call, and [Packages](09-plugins-packages.md) tells how a
plug-in is packed, signed, licensed and installed.

## Loading an extension

The operator chooses the directories plug-ins may be in, by the node's
setting PLUGINS.DIRECTORIES, given as the server starts
(`--set PLUGINS.DIRECTORIES=/srv/turborel/plugins`) or by the program
embedding the database before it opens it. SQL may not set it. A
package installed there is a directory `<NAME>/<version>/` that holds
the manifest, `turborel-plugin.manifest`, and the program. The examples
of this chapter run with EXAMPLE installed, the example plug-in of the
source, `plugin/examples/plugin_example`, which serves an object of
every kind.

```sql
CREATE EXTENSION EXAMPLE;
VALUES (TWICE(21));
```

```
OK

--------------
           42
(1 row)
```

Only the database's owner, or any user of a database with none, loads
an extension, as its program runs with the server's rights, but any user
calls its objects. CREATE EXTENSION, [ALTER EXTENSION ...
UPDATE](../sql/statements/alter-extension.md) and [DROP
EXTENSION](../sql/statements/drop-extension.md) run within a
transaction, so ROLLBACK undoes them. They are logged with the manifest
read, so recovery and replicas make the extension again.

## The manifest

A manifest is a list of items, each ended by a semicolon, read by SQL's
own tokens, so names and data types are written as in SQL and a NAME is
folded to upper case as an identifier is.

```
<manifest item> ::= NAME <identifier> | VERSION <character string literal>
    | PROTOCOL 1
    | EXECUTABLE [ FOR <character string literal> ] <character string literal>
    | REQUIRES <identifier> <character string literal>
    | TURBOREL <character string literal>
    | UPGRADE FROM <character string literal> SCRIPT <character string literal>
    | LICENSE [ FILE ] <character string literal>
    | FUNCTION <identifier> ( <data type>, ... ) RETURNS <data type>
          [ [ NOT ] DETERMINISTIC ] [ BATCH <unsigned integer> ]
    | AGGREGATE <identifier> ( <data type> ) RETURNS <data type> [ BATCH <unsigned integer> ]
    | TABLE FUNCTION <identifier> ( <data type>, ... )
          RETURNS TABLE ( <column name> <data type>, ... ) [ READS SQL DATA ]
    | PROCEDURE <identifier> ( <data type>, ... ) [ MODIFIES SQL DATA ]
    | METRIC <identifier> [ FORMATS ( <format>, ... ) ]
          [ PROPERTIES ( SYMMETRIC | NON_NEGATIVE | TRIANGLE, ... ) ] [ BATCH <unsigned integer> ]
    | EMBEDDING MODEL <identifier> DIMENSIONS <unsigned integer> [ ELEMENT <format> ]
          [ [ NOT ] DETERMINISTIC ] [ BATCH <unsigned integer> ]
    | AUTHENTICATOR <character string literal>
    | TARGET <character string literal>
    | PARTITION STRATEGY <identifier>
    | RANKING <identifier> | QUANTIZER <identifier>
    | COLLATION <identifier> VERSION <character string literal>
    | SYSTEM TABLE <identifier> ( <column name> <data type>, ... )
    | XQUERY FUNCTION <character string literal> ( <data type>, ... ) RETURNS <data type>
    | TYPE <identifier> [ ORDERED ]
    | STORAGE ENGINE <identifier> [ BATCH <unsigned integer> ]
    | INDEX METHOD <identifier> SUPPORTS ( EQUALITY | RANGE | NEAREST | EXPRESSIONS | HOLDS, ... ) [ BATCH <unsigned integer> ]
    | CREDENTIALS <identifier>
    | DIAGNOSTICS <identifier> [ BATCH <unsigned integer> ]
    | LANGUAGE <identifier> SERVES ( SEGMENT | STEM | STOP, ... ) [ LIKE <identifier> ]
          [ BATCH <unsigned integer> ]
    | OPTIMIZER RULE <identifier> [ PHASE BOUND | REWRITTEN ] [ PASSES <unsigned integer> ]
    | HOST <host kind> <identifier> [ ( <option> = <number or 'text'>, ... ) ]
    | SETTING <identifier> TYPE <setting type>
          [ MIN <literal> ] [ MAX <literal> ] [ CHOICES ( <identifier>, ... ) ]
          [ DEFAULT <literal> ] [ SCOPE SESSION | DATABASE | NODE ]
          [ DESCRIPTION <character string literal> ]
    | READS SETTINGS ( <character string literal>, ... )
<setting type> ::= INTEGER | NUMBER | CHOICE | SWITCH | TEXT | IDENTIFIER
```

NAME, VERSION, PROTOCOL and an EXECUTABLE are required. EXECUTABLE names
the program, a path inside the directory. One written FOR a platform
(`linux`, `macos`, `windows`) is taken there before one written for any.
VERSION is a semantic version. REQUIRES, TURBOREL, UPGRADE and LICENSE
are a package's ([Packages](09-plugins-packages.md)).

BATCH is how many rows, candidates or texts one call carries. If it is
not written, it is 1,024 for a function or aggregate, 4,096 for a metric
and 64 for a model. A function DETERMINISTIC may generate a column and
be folded, and one NOT DETERMINISTIC, the default, may not. A table
function that READS SQL DATA names the queries it reads, which the
statement runs with its user's privileges and sends it the rows of. A
procedure that MODIFIES SQL DATA may run statements in its caller's
transaction, and one that does not may only query. An XQuery function is
named by one literal, its namespace's URI in braces before its local
name, as `'{http://example.com/fn}twice'`. [Kinds of
Plug-in](10-plugins-kinds.md) tells what each of the later kinds
declares, and [Optimizer Rules and Statistics](11-plugins-planner.md)
what an optimizer rule declares. A HOST item is a host plug-in's, whose
manifest declares nothing else ([Host Plug-ins](12-plugins-host.md)).
SETTING and READS SETTINGS are the program's settings, which the next
section describes.

## Settings

A manifest may declare settings of its own. Each is named after the
extension, `EXAMPLE.DEPTH` for the item `SETTING DEPTH` of EXAMPLE, so
two extensions never share one. Its TYPE is one of the built-in
settings' kinds. MIN and MAX bound an INTEGER or NUMBER, MAX alone the
length of a TEXT, and CHOICES lists a CHOICE's words. DEFAULT is the
value it starts with, the least value allowed if it is not written, and
an IDENTIFIER must write one. SCOPE is DATABASE if it is not written.
The manifest of the example this chapter installs declares two.

```
SETTING DEPTH TYPE INTEGER MIN 1 MAX 10 DEFAULT 3 SCOPE SESSION DESCRIPTION 'How deep a search goes.';
SETTING MODE TYPE CHOICE CHOICES (FAST, SAFE) DEFAULT 'SAFE';
READS SETTINGS ('SESSION.TIME_ZONE');
FUNCTION SETTING_OF(VARCHAR(200)) RETURNS VARCHAR(200);
```

CREATE EXTENSION declares them, and from then on they are set and shown
as built-in settings are, with the same scopes, privileges and checks
([Settings](../operator/04-settings.md)). A SESSION setting is set by
any session for itself, and a DATABASE one by the owner, with SET
DATABASE, for every session.

```sql
SET EXAMPLE.DEPTH = 7;
SELECT SETTING_NAME, SETTING_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME LIKE 'EXAMPLE.%';
```

```
OK
 SETTING_NAME                                                 | SETTING_VALUE                                                | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------
 EXAMPLE.DEPTH                                                | 7                                                            | SESSION
 EXAMPLE.MODE                                                 | SAFE                                                         | DEFAULT
(2 rows)
```

A value out of range, not of the setting's type or no choice of it is
refused as a built-in setting's is.

```sql
SET EXAMPLE.DEPTH = 11;
```

```
turborel: SQLCODE -301 (SQLSTATE 22000): EXAMPLE.DEPTH takes INTEGER FROM 1 TO 10, not 11
```

The program reads the values each call runs with. Those are its
caller's session's values, the session's own over the database's, of
the settings its manifest declares and of the built-in ones READS
SETTINGS names, which it may read and never write. The example's
SETTING_OF gives the value its call was told of the setting it names,
and a setting it neither declares nor reads is NULL to it.

```sql
VALUES (SETTING_OF('EXAMPLE.DEPTH'), SETTING_OF('STATEMENT.TIMEOUT_MS'));
```

```
                                                              |
--------------------------------------------------------------+--------------------------------------------------------------
 7                                                            | NULL
(1 row)
```

The values cost no call of their own. A SETTINGS frame goes before a
CALL only when the values that call runs with differ from those last
sent to the same process, so a program whose settings do not change is
sent them once. A program that runs SQL may set its own settings, and a
SET of any other is refused before it runs. ALTER EXTENSION ... UPDATE
declares the new manifest's settings, keeping the value of each it
keeps while that is still of its type, and DROP EXTENSION retires them
all. INFORMATION_SCHEMA.EXTENSION_OBJECTS lists each, of type SETTING,
and each built-in setting read, of type READS SETTING. A host plug-in's
settings are the node's ([Host Plug-ins](12-plugins-host.md)).

## The plug-in protocol

The plug-in protocol is of version 1. Each message is a frame. It
begins with its length in four bytes, which counts what follows, then
its type in one byte, then its body. Numbers are little-endian, and a
string or bytes are their length in four bytes, then them.

| Type | Message | From | Body |
|---|---|---|---|
| 1 | HELLO | database | protocol u32, extension str, capabilities (count u32, strs), max_message_bytes u64, max_call_bytes u64, memory_bytes u64 |
| 2 | WELCOME | plug-in | protocol u32, name str, version str, capabilities, kinds (count u32, each u8) |
| 3 | CALL | database | call u64, kind u8, op u8, object str, payload |
| 4 | RESULT | plug-in | call u64, payload |
| 5 | ERROR | either | call u64, SQLSTATE (5 bytes), message str |
| 6 | CANCEL | database | call u64 |
| 7 | SHUTDOWN | database | nothing |
| 8 | SQL | plug-in | call u64, rows u8, text str, values |
| 9 | SQL_DONE | database | call u64, rows (count u32, each values) |
| 10 | SETTINGS | database | names (count u32, strs), values |
| 11 | STATISTICS | plug-in | call u64, what is asked ([Optimizer Rules and Statistics](11-plugins-planner.md)) |
| 12 | STATISTICS_DONE | database | call u64, the statistics asked |

The database begins with HELLO, and the program answers WELCOME, naming
the extension HELLO named and every kind its manifest declares. Then the
database sends a CALL at a time and waits for its RESULT or ERROR. While
a procedure's call runs, its program may send SQL, a query if rows is 1,
and is answered SQL_DONE or ERROR. CANCEL asks the program to end a call
early, and SHUTDOWN, or the end of its input, asks it to exit. A program
whose WELCOME takes the capability `settings` is sent SETTINGS as
[Settings](#settings) tells.

A value is a tag and its body. Values are counted, with a count u32
before them. The tags are these.

| Tag | Value | Body |
|---|---|---|
| 0 | null | none |
| 1 | truth value | a byte |
| 2 | exact number | units i128 and scale u32 |
| 3 | approximate number | the bits of a DOUBLE in u64 |
| 4 | character string | str |
| 5 | binary string | bytes |
| 6 | a value of another type, as a datetime or JSON | its text form |
| 7 | array | values |
| 8 | row | values |
| 9 | dense vector | dims u32 and as many DOUBLEs |
| 10 | sparse vector | dims u32, then count u32 pairs of index u32 and DOUBLE |

Each kind's operations are these, each written as its CALL payload and
its RESULT payload.

| Kind | Operations: CALL payload → RESULT payload |
|---|---|
| 1 function | 1 call: rows → values, one a row |
| 2 aggregate | 1 step: state bytes, values → state bytes; 2 merge: state, state → state; 3 finish: state → value |
| 3 table function | 1 rows: values, the rows of each query read → rows; 2 reads: values, null where not known → strs |
| 4 procedure | 1 call: values → nothing |
| 5 metric | 1 distances: a vector, vectors (count u32) → values, a DOUBLE or null each |
| 6 embedding model | 1 embed: strs → values, a vector each |
| 7 authenticator | 1 begin: user, peer, local u8, secure u8 → exchange u64; 2 step: exchange, bytes → outcome u8 (0 a challenge's bytes, 1 accepted, 2 refused and why) |
| 8 backup target | 1 open: location → target u64; 2 begin: target, object → upload u64; 3 abandon, 4 write (bytes), 5 finish: target, upload; 6 read: target, object, offset u64, max u32 → bytes; 7 list: target, prefix → strs; 8 remove: target, object |
| 9 partition strategy | 1 check key: types; 2 bound: types, bound → bound; 3 overlaps; 4 contains; 5 route; 6 admits |
| 10 ranking | 1 weights; 2 bounds |
| 11 quantizer | 1 train |
| 12 collation | 1 keys |
| 13 system table | 1 rows |
| 14 XQuery function | 1 call |
| 15 type | 1 input; 2 receive |
| 16 storage engine | 1 create; 2 open; 3 scan; 4 get; 5 apply; 6 checkpoint; 7 drop; 8 statistics |
| 17 index method | 1 create; 2 open; 3 write; 4 search; 5 rows; 6 nearest; 7 checkpoint; 8 drop; 9 statistics; 10 holds |
| 18 credentials | 1 verifier |
| 19 sink of events | 1 events |
| 37 optimizer rule | 1 rewrite: plan form → u8 0, or u8 1 and the plan form rewritten |
| 39 language | 1 segment; 2 stem; 3 stop words |

Kinds 20 to 36 and 38 are the host kinds, which no extension serves
([Host Plug-ins](12-plugins-host.md), [Replication and Archive
Plug-ins](13-plugins-replication.md)).

An aggregate's state is the program's own bytes, which the database
keeps, so a program holds nothing between calls. The state starts empty.
An exchange, a target and an upload are the program's, so the database
keeps one process for each until it ends. The payloads of kinds 10 to 19
and 39 are in [Kinds of Plug-in](10-plugins-kinds.md), a section each,
and statistics and kind 37 are in [Optimizer Rules and
Statistics](11-plugins-planner.md).

## The plug-in SDK

A program written in Rust serves its objects through the plug-in SDK,
the crate `turborel-plugin`. It builds a
`Plugin` of its objects, each an implementation of its kind's trait
under the name its manifest declares, and hands it to `serve`, which
reads its standard input and writes its standard output until the
database shuts it down. The SDK answers HELLO, reads each CALL's batch
and calls the trait once for each of its rows, values or texts, writes
the RESULT, and turns an error into an ERROR. Here are a manifest and
its program.

```
NAME DOUBLING; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE 'doubling';
FUNCTION TWICE(INTEGER) RETURNS INTEGER DETERMINISTIC BATCH 100;
```

```rust
use turborel::value::{Decimal, Value};
use turborel_plugin::{Answer, Cx, Plugin, Scalar, serve};

struct Twice;

impl Scalar for Twice {
    fn call(&mut self, _cx: &mut Cx<'_>, args: &[Value]) -> Answer<Value> {
        match args.first() {
            Some(Value::Exact(d)) => Ok(Value::Exact(d.checked_mul(Decimal::new(2, 0))?)),
            Some(_) | None => Ok(Value::Null),
        }
    }
}

fn main() {
    if serve(Plugin::new("1.0.0").scalar("TWICE", Twice)).is_err() {
        std::process::exit(1);
    }
}
```

An object's name is as the database writes it in a CALL, an identifier
in upper case unless delimited, and an XQuery function's expanded name
as written. A `PluginError` is a SQLSTATE and a message, and an error
of the database's own, as a decimal overflow, converts into one with its
SQLSTATE kept. Each call that may run long is given a `Cx`.
`cx.check()` fails with SQLSTATE 57014 once the database has sent
CANCEL for the call, `cx.query` and `cx.run` run SQL in the call's
transaction, and `cx.limits()` gives the limits HELLO gave.
`cx.setting(name)`, `cx.integer(name)` and `cx.text(name)` read the
settings the call runs with, by name in any case, and `cx.settings()`
gives them all. An answer
longer than those limits is an ERROR of 38T04 and is not sent. A thread
of the SDK reads the input while a call runs, so a CANCEL is heard.

`Harness` runs a `Plugin` in a test's own process, each call made as the
database makes it, its payload written and its answer read, so objects
are tested with no database and no process.

```rust
use turborel_plugin::{Answer, Collation, Harness, Plugin};

struct Lower;

impl Collation for Lower {
    fn sort_key(&mut self, text: &str, _pad: bool) -> Answer<Vec<u8>> {
        Ok(text.to_lowercase().into_bytes())
    }
}

let mut h = Harness::new(Plugin::new("1.0.0").collation("LOWER", Lower));
assert_eq!(h.sort_keys("LOWER", &["B", "a"], false).unwrap(), [b"b".to_vec(), b"a".to_vec()]);
```

The example in the source, `plugin/examples/plugin_example`, is
built on the SDK and serves an object of every kind, the tests' plug-in.
Each kind has its trait, and a `Plugin` method that adds an object of
it. The crate's documentation gives each trait in full.

| Kind | Trait | Added by | Told of in |
|---|---|---|---|
| 1 function | `Scalar` | `Plugin::scalar` | [The manifest](#the-manifest) |
| 2 aggregate | `Aggregate` | `Plugin::aggregate` | [The manifest](#the-manifest) |
| 3 table function | `TableFunction` | `Plugin::table_function` | [The manifest](#the-manifest) |
| 4 procedure | `Procedure` | `Plugin::procedure` | [The manifest](#the-manifest) |
| 5 metric | `Metric` | `Plugin::metric` | [Kinds of Plug-in](10-plugins-kinds.md#metrics-models-authenticators-targets-and-strategies) |
| 6 embedding model | `Embedder` | `Plugin::embedder` | [Kinds of Plug-in](10-plugins-kinds.md#metrics-models-authenticators-targets-and-strategies) |
| 7 authenticator | `Authenticator` and `Exchange` | `Plugin::authenticator` | [Kinds of Plug-in](10-plugins-kinds.md#metrics-models-authenticators-targets-and-strategies) |
| 8 backup target | `Target`, `TargetStore` and `Upload` | `Plugin::target` | [Kinds of Plug-in](10-plugins-kinds.md#metrics-models-authenticators-targets-and-strategies) |
| 9 partition strategy | `PartitionStrategy` | `Plugin::partition_strategy` | [Kinds of Plug-in](10-plugins-kinds.md#metrics-models-authenticators-targets-and-strategies) |
| 10 ranking | `Ranking` | `Plugin::ranking` | [Rankings](10-plugins-kinds.md#rankings) |
| 11 quantizer | `Quantizer` | `Plugin::quantizer` | [Quantizers](10-plugins-kinds.md#quantizers) |
| 12 collation | `Collation` | `Plugin::collation` | [Collations](10-plugins-kinds.md#collations) |
| 13 system table | `SystemTable` | `Plugin::system_table` | [System tables](10-plugins-kinds.md#system-tables) |
| 14 XQuery function | `XQueryFunction` | `Plugin::xquery_function` | [XQuery functions](10-plugins-kinds.md#xquery-functions) |
| 15 type | `Type` | `Plugin::data_type` | [Types](10-plugins-kinds.md#types) |
| 16 storage engine | `Engine` | `Plugin::engine` | [Storage engines](10-plugins-kinds.md#storage-engines) |
| 17 index method | `IndexMethod` | `Plugin::index_method` | [Index methods](10-plugins-kinds.md#index-methods) |
| 18 credentials | `Credentials` | `Plugin::credentials` | [Credentials and sinks of events](10-plugins-kinds.md#credentials-and-sinks-of-events) |
| 19 sink of events | `Diagnostics` | `Plugin::diagnostics` | [Credentials and sinks of events](10-plugins-kinds.md#credentials-and-sinks-of-events) |
| 37 optimizer rule | `Rule` | `Plugin::rule` | [Optimizer Rules and Statistics](11-plugins-planner.md) |
| 39 language | `Language` | `Plugin::language` | [Languages of full-text search](10-plugins-kinds.md#languages-of-full-text-search) |

An aggregate steps a state the database keeps, the program's own bytes,
empty at first. The SDK keeps an exchange, a target's store and an
upload by its number, and a system table's rows, which it gives the
database a page at a time. A partition strategy's `route` and `admits`
have defaults built of its other methods. Each of a language's three
methods has a default, no word, the word itself and none, so a program
implements only what its manifest SERVES.

## A plug-in by hand

A program in another language speaks the protocol itself. This one, in
Rust with no SDK, is a whole plug-in of one function, SHOUT, its
argument in upper case. Here is its manifest, then its program.

```
NAME SHOUTING; VERSION '1.0.0'; PROTOCOL 1; EXECUTABLE 'shouting';
FUNCTION SHOUT(VARCHAR(200)) RETURNS VARCHAR(200) DETERMINISTIC;
```

```rust
use std::io::{Read, Write};

/// The next frame's type and body, or none at the end of input.
fn read(input: &mut impl Read) -> Option<(u8, Vec<u8>)> {
    let mut length = [0u8; 4];
    input.read_exact(&mut length).ok()?;
    let mut body = vec![0u8; u32::from_le_bytes(length) as usize];
    input.read_exact(&mut body).ok()?;
    let (&kind, rest) = body.split_first()?;
    Some((kind, rest.to_vec()))
}

/// Writes a frame of type `kind`.
fn write(output: &mut impl Write, kind: u8, body: &[u8]) -> std::io::Result<()> {
    output.write_all(&(body.len() as u32 + 1).to_le_bytes())?;
    output.write_all(&[kind])?;
    output.write_all(body)?;
    output.flush()
}

fn u32_at(b: &[u8], at: &mut usize) -> u32 {
    let n = u32::from_le_bytes(b[*at..*at + 4].try_into().unwrap());
    *at += 4;
    n
}

fn str_at(b: &[u8], at: &mut usize) -> String {
    let n = u32_at(b, at) as usize;
    let s = String::from_utf8_lossy(&b[*at..*at + n]).into_owned();
    *at += n;
    s
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u32).to_le_bytes());
    out.extend(s.as_bytes());
}

fn main() {
    let (mut input, mut output) = (std::io::stdin(), std::io::stdout());
    while let Some((kind, body)) = read(&mut input) {
        let mut at = 0;
        let mut out = Vec::new();
        match kind {
            1 => {
                // HELLO: answer WELCOME, of the name it gives, serving kind 1.
                u32_at(&body, &mut at);
                let name = str_at(&body, &mut at);
                out.extend(1u32.to_le_bytes());
                put_str(&mut out, &name);
                put_str(&mut out, "1.0.0");
                out.extend(0u32.to_le_bytes());
                out.extend([1, 0, 0, 0, 1]);
                write(&mut output, 2, &out).unwrap();
            }
            3 => {
                // CALL of SHOUT: rows of one argument, a value of each.
                let call = &body[..8];
                at = 8 + 2;
                str_at(&body, &mut at);
                let rows = u32_at(&body, &mut at);
                out.extend(call);
                out.extend(rows.to_le_bytes());
                for _ in 0..rows {
                    u32_at(&body, &mut at);
                    match body[at] {
                        4 => {
                            at += 1;
                            let s = str_at(&body, &mut at);
                            out.push(4);
                            put_str(&mut out, &s.to_uppercase());
                        }
                        _ => {
                            at += 1;
                            out.push(0);
                        }
                    }
                }
                write(&mut output, 4, &out).unwrap();
            }
            7 => return,
            _ => {}
        }
    }
}
```

The example in the source, `plugin/examples/plugin_example`, serves
the same through the SDK, with functions that fail as a program may.

## When a plug-in fails

A call fails, and the statement with it, as its program does, and the
database goes on.

| SQLSTATE | When |
|---|---|
| the program's | It answered ERROR of a class a routine may raise, which are 22, 23, 38, 39, 42 and 2F |
| 38000 | It answered ERROR of another class |
| 38T01 | Its process ended, crashed or closed a pipe. The next call starts another |
| 38T02 | The call ran past PLUGINS.CALL_TIMEOUT_MS, or a starting program gave no WELCOME in time. Its process is stopped |
| 38T03 | It broke the plug-in protocol. Its process is stopped |
| 38T04 | It sent more than PLUGINS.MAX_MESSAGE_BYTES in a message, or PLUGINS.MAX_CALL_BYTES in a call |
| 38T05 | It cannot be started, as its directory is under none of PLUGINS.DIRECTORIES, or its program is missing |
| 38T06 | Its manifest breaks a rule of format 1 |
| 38T10 | A table or index of it could not be told a change made or undone. It is damaged until the database opens again |
| 38T11 | A host plug-in failed, so the node stopped until it starts again ([Host Plug-ins](12-plugins-host.md)) |
| 40001 | A process of it stopped while the transaction wrote a table of its engine. The transaction is rolled back, to run again |

A statement canceled cancels its plug-in's call. The database sends
CANCEL and waits PLUGINS.CANCEL_GRACE_MS for an answer before it stops
the process. At most PLUGINS.PROCESSES processes of an extension run at
once. HELLO tells a program PLUGINS.MEMORY_BYTES, the memory it may use,
and what it sends is reserved of the database's memory budget as it is
read. A program starts in its directory with no environment but PATH,
SYSTEMROOT on Windows, the temporary directory's variables TMPDIR, TEMP
and TMP, and LLVM_PROFILE_FILE, which a coverage run sets.

```sql
VALUES (FAIL('no such thing'));
```

```
turborel: SQLCODE -301 (SQLSTATE 22012): FAIL failed: no such thing
```

## What is loaded

INFORMATION_SCHEMA.EXTENSIONS shows each extension, its version, the key
that signed its package, and its processes and calls since the database
opened. EXTENSION_OBJECTS shows each object it declares, and
EXTENSION_PACKAGES the database's lock of packages. EXPLAIN ends with a
line naming the plug-in calls a plan makes.

```sql
SELECT OBJECT_TYPE, OBJECT_NAME, IS_DETERMINISTIC FROM INFORMATION_SCHEMA.EXTENSION_OBJECTS
    WHERE OBJECT_NAME IN ('TWICE', 'TAXICAB') ORDER BY OBJECT_NAME;
```

```
 OBJECT_TYPE                                                  | OBJECT_NAME                                                  | IS_DETERMINISTIC
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 METRIC                                                       | TAXICAB                                                      | NO
 FUNCTION                                                     | TWICE                                                        | YES
(2 rows)
```

## See also

[Writing a Plug-in](08-plugins-sdk.md) walks through a project, and
[Packages](09-plugins-packages.md) tells how one is installed. [Kinds of
Plug-in](10-plugins-kinds.md), [Optimizer Rules and
Statistics](11-plugins-planner.md), [Host Plug-ins](12-plugins-host.md)
and [Replication and Archive Plug-ins](13-plugins-replication.md) give
the other kinds. The PLUGINS settings are in [Appendix
C](../appendix/c-settings.md), and the statements are [CREATE
EXTENSION](../sql/statements/create-extension.md), [ALTER
EXTENSION](../sql/statements/alter-extension.md) and [DROP
EXTENSION](../sql/statements/drop-extension.md).
