//! Tests of reading backslash commands.

use super::*;

fn vars() -> Variables {
    let mut vars = Variables::default();
    vars.set("T", "staff");
    vars.set("Q", "it's \"x\"");
    vars
}

fn read(line: &str) -> Result<Command, String> {
    let (name, rest) = split_name(line);
    parse(name, arguments(rest, &vars())?, rest)
}

/// Verifies: [DESIGN] RULES.md D210, D212. A command's arguments are
/// words apart by spaces. A word in single quotes is taken as written, its
/// doubled quotes one, and one in double quotes keeps them. `:NAME`,
/// `:'NAME'` and `:"NAME"` read a variable as text, a literal and an
/// identifier, and `:{?NAME}` whether it is set. A variable not set, or a
/// colon that begins none, is kept as written.
#[test]
fn arguments_read_quotes_and_variables() {
    let v = vars();
    assert_eq!(arguments("a  'b c' \"D e\"", &v).unwrap(), ["a", "b c", "\"D e\""]);
    assert_eq!(arguments("'it''s'", &v).unwrap(), ["it's"]);
    assert_eq!(arguments(":T x:T :'Q' :\"Q\"", &v).unwrap(), ["staff", "xstaff", "'it''s \"x\"'", "\"it's \"\"x\"\"\""]);
    assert_eq!(arguments(":{?T} :{?NONE} :NONE :", &v).unwrap(), ["true", "false", ":NONE", ":"]);
    assert!(arguments("'open", &v).is_err());
    assert!(arguments("\"open", &v).is_err());
    assert_eq!(arguments("", &v).unwrap(), Vec::<String>::new());
}

/// Verifies: [DESIGN] RULES.md D210. Each command is read by its name,
/// short or long, with its arguments. A name no command has, or wrong
/// arguments, is refused.
#[test]
fn commands_are_read_by_name() {
    assert_eq!(read("q"), Ok(Command::Quit));
    assert_eq!(read("quit"), Ok(Command::Quit));
    assert_eq!(read("set A 1 2"), Ok(Command::Set(Some(("A".into(), "12".into())))));
    assert_eq!(read("set"), Ok(Command::Set(None)));
    assert_eq!(read("unset A"), Ok(Command::Unset("A".into())));
    assert_eq!(read("ir sub/x.sql"), Ok(Command::Include { path: "sub/x.sql".into(), relative: true }));
    assert_eq!(read("g out.txt"), Ok(Command::Go { target: Target::File("out.txt".into()), expanded: false }));
    assert_eq!(read("o | sort -r"), Ok(Command::Output(Target::Program(vec!["sort".into(), "-r".into()]))));
    assert_eq!(read("G"), Ok(Command::Go { target: Target::Default, expanded: true }));
    assert_eq!(read("watch 0.5 3"), Ok(Command::Watch { every: Duration::from_millis(500), count: Some(3) }));
    assert_eq!(read("watch"), Ok(Command::Watch { every: Duration::from_secs(2), count: None }));
}

/// Verifies: [DESIGN] RULES.md D210, D213. The commands of the layout and
/// of the session are read with their arguments. Wrong ones are refused.
#[test]
fn layout_and_session_commands_are_read() {
    assert_eq!(read("x auto"), Ok(Command::Expanded(Expansion::Auto)));
    assert_eq!(read("x"), Ok(Command::Expanded(Expansion::Toggle)));
    assert_eq!(read("x off"), Ok(Command::Expanded(Expansion::Set(false))));
    assert_eq!(read("t on"), Ok(Command::Tuples(Some(true))));
    assert_eq!(read("format border 2"), Ok(Command::Format(Some(("border".into(), Some("2".into()))))));
    assert_eq!(read("dt+ S*"), Ok(Command::Describe("dt+".into(), Some("S*".into()))));
    assert_eq!(read("c - BOB"), Ok(Command::Connect(None, Some("BOB".into()))));
    assert_eq!(
        read("export (SELECT 'a b' FROM T) out.csv csv"),
        Ok(Command::Export(vec!["(SELECT 'a b' FROM T)".into(), "out.csv".into(), "csv".into()]))
    );
    assert_eq!(read("h CREATE TABLE"), Ok(Command::Syntax(Some("CREATE TABLE".into()))));
}

/// Verifies: [DESIGN] RULES.md D210. A program `\o` or `\g` writes to
/// takes each argument as one word, so a quoted one keeps its spaces.
/// Regression test (R-TEST-7). The arguments were joined and split again
/// at spaces, so quoting was lost.
#[test]
fn a_program_target_keeps_its_quoted_words() {
    let program = |words: &[&str]| Ok(Command::Output(Target::Program(words.iter().map(|w| (*w).to_owned()).collect())));
    assert_eq!(read("o | grep 'a b'"), program(&["grep", "a b"]));
    assert_eq!(read("o |grep -v x"), program(&["grep", "-v", "x"]));
    assert_eq!(read("o |"), program(&[]));
}

/// Verifies: [DESIGN] RULES.md D210, D216. `\export`'s query in parentheses is
/// kept whole when a string or a delimited identifier in it holds a
/// parenthesis. Regression test (R-TEST-7). A `)` within quotes ended the
/// query there.
#[test]
fn an_export_query_keeps_quoted_parentheses() {
    assert_eq!(
        read("export (SELECT ')' AS \"(\" FROM T) out.csv"),
        Ok(Command::Export(vec!["(SELECT ')' AS \"(\" FROM T)".into(), "out.csv".into()]))
    );
    assert_eq!(
        read("export (SELECT 'it''s (' FROM T) out.csv"),
        Ok(Command::Export(vec!["(SELECT 'it''s (' FROM T)".into(), "out.csv".into()]))
    );
}

/// Verifies: [DESIGN] RULES.md D210. A name no command has, or wrong
/// arguments, is refused.
#[test]
fn wrong_commands_are_refused() {
    assert!(read("nope").is_err());
    assert!(read("q now").is_err());
    assert!(read("unset").is_err());
    assert!(read("timing").is_err(), "statement time has no command");
    assert!(read("t maybe").is_err());
    assert!(read("watch 1 2 3").is_err());
    assert!(read("watch x").is_err());
}

/// Verifies: [DESIGN] RULES.md D215. An interval is whole seconds and
/// at most three digits of fraction.
#[test]
fn intervals_are_read_in_seconds() {
    assert_eq!(seconds("2"), Ok(Duration::from_secs(2)));
    assert_eq!(seconds("1.25"), Ok(Duration::from_millis(1250)));
    assert_eq!(seconds(".5"), Ok(Duration::from_millis(500)));
    assert!(seconds("1.2345").is_err());
    assert!(seconds("-1").is_err());
    assert!(seconds("1.x").is_err());
}

/// Verifies: [EXTENSION] RULES.md D1036, D1475. `\debug` reads a word and
/// its arguments, each call's. It reads a breakpoint's kind, name and line,
/// its condition the rest of the line as typed, quotes and all. It reads a
/// step into unless over or out is given, a wait's seconds, and the kind
/// and name of a text. It refuses
/// no word, a word it does not know, a line not above 0, a kind it does not
/// know, and arguments where none are taken.
#[test]
fn debug_reads_its_words() {
    let debug = |line: &str| match read(line) {
        Ok(Command::Debug(asked)) => Ok(asked),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(e),
    };
    assert_eq!(debug("debug id"), Ok(DebugCommand::Id));
    assert_eq!(debug("debug attach 3"), Ok(DebugCommand::Attach(3)));
    assert_eq!(
        debug("debug BREAK procedure ann.raise 4  N = 'it''s' AND M > 1"),
        Ok(DebugCommand::Break {
            kind: turborel_client::debug::Kind::Procedure,
            name: "ann.raise".into(),
            line: 4,
            condition: Some("N = 'it''s' AND M > 1".into())
        })
    );
    let trigger = debug("debug break trigger T 1").unwrap();
    assert_eq!(trigger, DebugCommand::Break { kind: turborel_client::debug::Kind::Trigger, name: "T".into(), line: 1, condition: None });
    assert_eq!(debug("debug step"), Ok(DebugCommand::Resume(turborel_client::debug::Action::Into)));
    assert_eq!(debug("debug step out"), Ok(DebugCommand::Resume(turborel_client::debug::Action::Out)));
    assert_eq!(debug("debug continue"), Ok(DebugCommand::Resume(turborel_client::debug::Action::Continue)));
    assert_eq!(debug("debug wait 1.5"), Ok(DebugCommand::Wait(Some(Duration::from_millis(1500)))));
    assert_eq!(debug("debug wait"), Ok(DebugCommand::Wait(None)));
    assert_eq!(debug("debug clear 2"), Ok(DebugCommand::Clear(2)));
    let text = debug("debug text FUNCTION ann.f").unwrap();
    assert_eq!(text, DebugCommand::Text { kind: turborel_client::debug::Kind::Function, name: "ann.f".into() });
    for wrong in [
        "debug",
        "debug fly",
        "debug break procedure P 0",
        "debug break view V 1",
        "debug stack now",
        "debug step sideways",
        "debug attach x",
        "debug text procedure",
        "debug text view V",
        "debug text procedure P 1",
    ] {
        assert!(debug(wrong).is_err(), "{wrong}");
    }
}
