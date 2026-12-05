//! Unit tests of the configuration file's subset of TOML (RULES.md
//! R-TEST-1, R-TEST-2). They cover what it reads, each value as a
//! setting's, and what it refuses, where. Setting names are data to the
//! parser, so most are made up. Those checked against the registry are the
//! server's own, by their constants.

use super::*;
use std::path::PathBuf;

use turborel::value::Decimal;
use turborel_server::settings::{HOST, LISTEN, PORT, TLS_LEAST_VERSION, WORKERS};

/// The entries `text` sets, each `NAME=VALUE`, as a value is shown.
fn read_as_text(text: &str) -> Vec<String> {
    read(text).unwrap().iter().map(|e| format!("{}={}", e.name, e.value)).collect()
}

/// The refusal of `text`, by its line, its column, and its message.
fn refusal(text: &str) -> (usize, usize, String) {
    let refused = read(text).unwrap_err();
    (refused.at.line, refused.at.column, refused.message)
}

/// Verifies: [DESIGN] RULES.md D36. A file of nothing, blanks and
/// comments sets nothing, whatever its newlines, and a byte order mark
/// leading it is passed over.
#[test]
fn a_file_of_comments_sets_nothing() {
    for text in ["", "\n", "  \t\n", "# a comment\n\n   # another", "\r\n# x\r\n", "\u{feff}# marked\n"] {
        assert!(read(text).unwrap().is_empty(), "{text:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D36. A setting's name is the parts of its
/// header's key and its own joined by periods. This holds of bare, quoted
/// and dotted keys, blanks around the periods, and a header for the pairs
/// after it.
#[test]
fn keys_and_headers_name_settings() {
    let text = "TOP = 1\nA.B = 2\n\"C\" . 'D' = 3\n[ G ]\nX = 4 # after\nY.Z = 5\n[G2.\"H-I\"]\nk_1 = 6\n";
    let read_names: Vec<String> = read(text).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(read_names, ["TOP", "A.B", "C.D", "G.X", "G.Y.Z", "G2.H-I.k_1"]);
    let entries = read(text).unwrap();
    let at: Vec<(usize, usize)> = entries.iter().map(|e| (e.at.line, e.at.column)).collect();
    assert_eq!(at, [(1_usize, 1_usize), (2, 1), (3, 1), (5, 1), (6, 1), (8, 1)]);
    assert_eq!(read("  \tIndented = 1").unwrap()[0].at, At { line: 1_usize, column: 4_usize });
}

/// Verifies: [DESIGN] RULES.md D36. Each value is read as a setting's.
/// They are strings basic and literal, integers with underscores and
/// signs, floats, booleans as the words ON and OFF, and arrays of strings
/// joined by commas.
#[test]
fn values_are_settings_values() {
    let text = "S = \"a b\"\nL = 'C:\\dir'\nI = 1_000_000\nN = -42\nP = +7\nZ = 0\nF = 0.5\nE = 1e3\nG = -2.5E-2\nU = 1_0.0_1e0_1\nT = true\nO = false\nA = [\"x\", 'y' ]\nM = []\n";
    let read_values = read_as_text(text);
    let expected = [
        "S=a b",
        "L=C:\\dir",
        "I=1000000",
        "N=-42",
        "P=7",
        "Z=0",
        "F=5E-1",
        "E=1E3",
        "G=-2.5E-2",
        "U=1.001E2",
        "T=ON",
        "O=OFF",
        "A=x,y",
        "M=",
    ];
    assert_eq!(read_values, expected);
    let entries = read("I = 9_223_372_036_854_775_807\n").unwrap();
    let Value::Exact(most) = &entries[0].value else { panic!("an exact number") };
    assert_eq!(most.to_string(), i64::MAX.to_string());
    assert!(matches!(read("F = 1.5").unwrap()[0].value, Value::Approx(_)));
}

/// Verifies: [DESIGN] RULES.md D36. A basic string's escapes, each of
/// TOML 1.0's, are the characters they stand for. A literal string's
/// reverse solidus is itself. A tab is taken as it is.
#[test]
fn escapes_are_read_in_basic_strings() {
    let entries = read("E = \"\\b\\t\\n\\f\\r\\\"\\\\\\u00E9\\U0001F600\ttab\"\nL = '\\n'").unwrap();
    let (Value::Char(basic), Value::Char(literal)) = (&entries[0].value, &entries[1].value) else { panic!("strings") };
    assert_eq!(basic, "\u{8}\t\n\u{c}\r\"\\\u{e9}\u{1f600}\ttab");
    assert_eq!(literal, "\\n");
}

/// Verifies: [DESIGN] RULES.md D36. An array may span lines, with
/// comments and a comma after its last string, and lines may end CR LF.
#[test]
fn an_array_spans_lines() {
    let text = "HOSTS = [\r\n  \"127.0.0.1\", # here\r\n  '::1',\n]\r\nNEXT = 1\r\n";
    assert_eq!(read_as_text(text), ["HOSTS=127.0.0.1,::1", "NEXT=1"]);
}

/// Verifies: [DESIGN] RULES.md D36. What TOML has beyond the subset is
/// refused, its line and column said. That is multi-line strings, other
/// bases, infinite and not-a-number floats, dates and times, inline
/// tables, arrays of tables, and arrays of other than strings.
#[test]
fn what_is_beyond_the_subset_is_refused() {
    let cases: [(&str, usize, usize, &str); 12] = [
        ("A = \"\"\"x\"\"\"", 1, 5, "multi-line strings"),
        ("\nA = '''x'''", 2, 5, "multi-line strings"),
        ("A = 0x1F", 1, 5, "0x, 0o and 0b"),
        ("A = 0o7", 1, 5, "0x, 0o and 0b"),
        ("A = inf", 1, 5, "infinite and not-a-number"),
        ("A = -nan", 1, 5, "infinite and not-a-number"),
        ("A = 1979-05-27", 1, 5, "dates and times"),
        ("A = 07:32:00", 1, 5, "dates and times"),
        ("A = { B = 1 }", 1, 5, "inline tables"),
        ("[[T]]", 1, 1, "arrays of tables"),
        ("A = [1, 2]", 1, 6, "strings only"),
        ("A = [[\"x\"]]", 1, 6, "strings only"),
    ];
    for (text, line, column, message) in cases {
        let (at_line, at_column, said) = refusal(text);
        assert_eq!((at_line, at_column), (line, column), "{text}: {said}");
        assert!(said.contains(message), "{text}: {said}");
    }
}

/// Verifies: [DESIGN] RULES.md D36. A malformed key, value, string,
/// number or line is refused where it is, saying what was expected.
#[test]
fn malformed_lines_are_refused_where_they_are() {
    let cases: [(&str, usize, usize, &str); 20] = [
        ("A", 1, 2, "followed by ="),
        ("= 1", 1, 1, "a key is expected"),
        ("A. = 1", 1, 4, "a key is expected"),
        ("\"\" = 1", 1, 1, "not empty"),
        ("A = ", 1, 5, "a value is expected"),
        ("A = .5", 1, 5, "a value is expected"),
        ("A = word", 1, 5, "a string is quoted"),
        ("A = 1 2", 1, 7, "only a comment"),
        ("A = 1\r", 1, 7, "line feed"),
        ("A = \"open", 1, 5, "not closed"),
        ("A = 'open\n'", 1, 5, "not closed"),
        ("A = \"\\q\"", 1, 6, "\\q is not an escape"),
        ("A = \"\\u12\"", 1, 6, "4 hexadecimal digits"),
        ("A = \"\\uD800\"", 1, 6, "not a Unicode scalar value"),
        ("A = \"\u{7}\"", 1, 6, "U+0007 is a control character"),
        ("A = 1__0", 1, 5, "single underscores"),
        ("A = 01", 1, 5, "single underscores"),
        ("A = 1.", 1, 5, "not a number"),
        ("A = 9_223_372_036_854_775_808", 1, 5, "64 bits"),
        ("A = 1e999", 1, 5, "past the floats"),
    ];
    for (text, line, column, message) in cases {
        let (at_line, at_column, said) = refusal(text);
        assert_eq!((at_line, at_column), (line, column), "{text}: {said}");
        assert!(said.contains(message), "{text}: {said}");
    }
}

/// Verifies: [DESIGN] RULES.md D36. A header is a key in brackets, an
/// array's strings are separated by commas, hold none themselves, and
/// close. A comment holds no control character.
#[test]
fn headers_arrays_and_comments_are_refused_when_malformed() {
    let cases: [(&str, usize, usize, &str); 8] = [
        ("[G", 1, 3, "key in brackets"),
        ("[]", 1, 2, "a key is expected"),
        ("A = [\"x\" \"y\"]", 1, 10, "separated by commas"),
        ("A = [\"x,y\"]", 1, 6, "holds no comma"),
        ("A = [\"x\",\n", 1, 5, "not closed"),
        ("A = [\"x\"", 1, 5, "not closed"),
        ("A = [\r]", 1, 7, "line feed"),
        ("# \u{1b}", 1, 3, "control character"),
    ];
    for (text, line, column, message) in cases {
        let (at_line, at_column, said) = refusal(text);
        assert_eq!((at_line, at_column), (line, column), "{text}: {said}");
        assert!(said.contains(message), "{text}: {said}");
    }
}

/// Verifies: [DESIGN] RULES.md D36. A setting given twice, in any case,
/// by a dotted key or under a header, and a header given twice, are
/// refused at the second, the first's line said.
#[test]
fn a_setting_or_header_given_twice_is_refused() {
    assert_eq!(refusal("A.B = 1\n[A]\nb = 2"), (3_usize, 1_usize, "A.b is given twice, first at line 1".to_owned()));
    assert_eq!(refusal("[G]\nX = 1\n[g]"), (3_usize, 1_usize, "the table [g] is given twice, first at line 1".to_owned()));
    assert_eq!(refusal("[A.B]\n[\"A\".B]"), (2_usize, 1_usize, "the table [A.B] is given twice, first at line 1".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D36. A refusal is shown as
/// `LINE:COLUMN: message`, which the program prefixes with the file's path.
#[test]
fn a_refusal_is_shown_with_its_place() {
    assert_eq!(read("\n  A").unwrap_err().to_string(), "2:4: a key is followed by = and its value");
}

/// A configuration of a database kept nowhere, with `file` and `set`.
fn config(file: &str, set: &[(&str, i128)]) -> Config {
    let settings = set.iter().map(|(name, n)| ((*name).to_owned(), Value::Exact(Decimal::new(*n, 0)))).collect();
    Config {
        store: crate::Store::Memory,
        settings,
        file: Some(PathBuf::from(file)),
        log: None,
        keys: None,
        owner: None,
        password_file: None,
        checksum_key: None,
    }
}

/// Verifies: [DESIGN] RULES.md D36, D42. The settings given are the
/// file's, each where it is, but those `--set` gives too, then `--set`'s,
/// so the command line wins. A file's name of no setting declared in a
/// group of the database's or a server's is refused with its path and
/// line, and one of another group is left to a plug-in (D281).
#[test]
fn the_command_line_wins_over_the_file() {
    let db = Database::new();
    let text = format!("{PORT} = 1\n{} = 2\n", WORKERS.to_lowercase());
    let kept = given(&db, &config("f.toml", &[(&format!(" {WORKERS} "), 3_i128)]), read(&text).unwrap()).unwrap();
    let shown: Vec<String> = kept.iter().map(|g| format!("{}={} {:?}", g.name, g.value, g.from)).collect();
    assert_eq!(shown, [format!("{PORT}=1 Some(\"f.toml:1:1\")"), format!(" {WORKERS} =3 None")]);
    let unknown = given(&db, &config("f.toml", &[]), read(&format!("{HOST} = []\nSERVER.NO_SUCH = 1")).unwrap()).unwrap_err();
    assert_eq!(unknown, "f.toml:2:1: no setting is named SERVER.NO_SUCH");
    let plugin = given(&db, &config("f.toml", &[]), read("VAULT.KEEP_PAGES = 64").unwrap()).unwrap();
    assert_eq!(plugin.len(), 1_usize, "a group no built-in setting has may be a plug-in's");
    let own = &db.settings().unwrap()[0].definition.name;
    let core = read(&format!("{own} = 1")).unwrap();
    assert_eq!(given(&db, &config("f.toml", &[]), core).unwrap().len(), 1_usize, "the database's own");
}

/// Verifies: [EXTENSION] RULES.md D2489. DATABASE.HOLD is given after its
/// message and after every other setting, wherever the file or `--set`
/// names it, so the database is never held REFUSED without the message.
/// The others keep their order.
#[test]
fn the_hold_is_given_after_its_message() {
    let db = Database::new();
    let text = "[DATABASE]\nHOLD = 'REFUSED'\nHOLD_MESSAGE = 'moved'\n[SERVER]\nPORT = 1\n";
    let kept = given(&db, &config("f.toml", &[(&format!(" {WORKERS} "), 3_i128)]), read(text).unwrap()).unwrap();
    let names: Vec<&str> = kept.iter().map(|g| g.name.trim()).collect();
    assert_eq!(names, ["DATABASE.HOLD_MESSAGE", PORT, WORKERS, "DATABASE.HOLD"]);
}

/// A database with the server's settings, and those of replication and the
/// cluster, declared.
fn declared() -> Database {
    let db = Database::new();
    turborel_server::settings::declare(&db).unwrap();
    turborel_server::settings::declare_replication(&db).unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md D3110. A whole number `--set` or the file
/// gives a text setting is its digits, as `--set REPLICATION.LISTEN=7423`
/// says.
#[test]
fn a_whole_number_given_a_text_setting_is_its_digits() {
    let db = declared();
    let (name, value) = crate::setting("REPLICATION.LISTEN=7423").unwrap();
    assert!(matches!(value, Value::Exact(d) if d.units == 7423_i128 && d.scale == 0_u32), "--set reads digits as a number: {value:?}");
    Given { name, value, from: None }.set(&db).unwrap();
    let set = db.setting(LISTEN).unwrap();
    assert!(matches!(&set, Value::Char(s) if s.as_str() == "7423"), "{set:?}");
    let filed = Given { name: LISTEN.to_owned(), value: Value::Exact(Decimal::new(7424, 0)), from: Some("f.toml:2:1".into()) };
    filed.set(&db).unwrap();
    let from_file = db.setting(LISTEN).unwrap();
    assert!(matches!(&from_file, Value::Char(s) if s.as_str() == "7424"), "{from_file:?}");
}

/// Verifies: [EXTENSION] RULES.md D3110. A number's setting given a whole
/// number keeps it a number, and a choice given one is refused as before,
/// so no setting takes a number for another meaning.
#[test]
fn a_whole_number_keeps_its_meaning_for_every_other_setting() {
    let db = declared();
    Given { name: WORKERS.to_owned(), value: Value::Exact(Decimal::new(3, 0)), from: None }.set(&db).unwrap();
    let workers = db.setting(WORKERS).unwrap();
    assert!(matches!(workers, Value::Exact(d) if d.units == 3_i128 && d.scale == 0_u32), "{workers:?}");
    let choice = Given { name: "JOBS.POLICY".to_owned(), value: Value::Exact(Decimal::new(1, 0)), from: None };
    let refused = choice.set(&db).unwrap_err();
    assert!(refused.starts_with("cannot set JOBS.POLICY"), "{refused}");
    let policy = db.setting("JOBS.POLICY").unwrap();
    assert!(matches!(&policy, Value::Char(s) if s.as_str() == "AUTOMATIC"), "{policy:?}");
}

/// Verifies: [EXTENSION] RULES.md D3513, D3110. A number of digits and a
/// period `--set` gives is exact, of its text as written. So a choice
/// whose word it is takes it, as `--set SERVER.TLS_LEAST_VERSION=1.2`
/// says, and a text setting takes the text, its last zero kept. A word
/// of no choice's is refused.
/// Regression test (R-TEST-7): 1.2 was read as the approximate number
/// 1.2E0, which the choice refused, SQLCODE -910.
#[test]
fn a_decimal_given_a_choice_or_a_text_setting_is_its_text() {
    let db = declared();
    let set = |text: &str| {
        let (name, value) = crate::setting(text).unwrap();
        Given { name, value, from: None }.set(&db)
    };
    let (_, value) = crate::setting("SERVER.TLS_LEAST_VERSION=1.2").unwrap();
    assert!(matches!(value, Value::Exact(d) if d.units == 12_i128 && d.scale == 1_u32), "{value:?}");
    set("SERVER.TLS_LEAST_VERSION=1.2").unwrap();
    let least = db.setting(TLS_LEAST_VERSION).unwrap();
    assert!(matches!(&least, Value::Char(s) if s.as_str() == "1.2"), "{least:?}");
    set("REPLICATION.LISTEN=1.50").unwrap();
    let listen = db.setting(LISTEN).unwrap();
    assert!(matches!(&listen, Value::Char(s) if s.as_str() == "1.50"), "{listen:?}");
    assert!(set("SERVER.TLS_LEAST_VERSION=1.4").unwrap_err().starts_with("cannot set SERVER.TLS_LEAST_VERSION"));
}

/// Verifies: [EXTENSION] RULES.md D3513. A whole-number setting given a
/// decimal by `--set` takes one of no fraction and refuses another. A
/// negative decimal is exact too, and a number with an exponent, or a
/// period with no digit on a side, is approximate as before.
#[test]
fn a_decimal_given_a_number_s_setting_keeps_its_meaning() {
    let db = declared();
    let set = |text: &str| {
        let (name, value) = crate::setting(text).unwrap();
        Given { name, value, from: None }.set(&db)
    };
    set("SERVER.WORKERS=3.0").unwrap();
    let workers = db.setting(WORKERS).unwrap();
    assert!(matches!(workers, Value::Exact(d) if d.units == 3_i128 && d.scale == 0_u32), "{workers:?}");
    assert!(set("SERVER.WORKERS=3.5").unwrap_err().starts_with("cannot set SERVER.WORKERS"));
    let (_, negative) = crate::setting("x=-0.5").unwrap();
    assert!(matches!(negative, Value::Exact(d) if d.units == -5_i128 && d.scale == 1_u32), "{negative:?}");
    for approximate in ["x=1e3", "x=.5", "x=1."] {
        assert!(matches!(crate::setting(approximate).unwrap().1, Value::Approx(_)), "{approximate}");
    }
}
