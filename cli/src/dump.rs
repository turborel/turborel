//! \[EXTENSION\] `\dump FILE [inserts | csv | text] [schema NAME...]`
//! (RULES.md D4169) writes the script SCRIPT DATABASE gives to a file,
//! each statement ended so the command-line client runs it back. With
//! `inserts` the script holds an INSERT of each row. With `csv` or `text`
//! each table's rows go to a file of their own beside it, written as
//! `\export` writes them with a header, and the script imports each with
//! `\import`. `schema` names the schemas written, as SCRIPT DATABASE's
//! SCHEMA does.
//!
//! The script and the files are read in one transaction, REPEATABLE READ
//! and READ ONLY, so they are of one snapshot of the database however
//! long the files take (RULES.md D29). A statement that holds a semicolon,
//! as a routine's body does, is ended by a delimiter it does not hold,
//! set by `\delimiter` and set back after it.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use turborel::storage::Row;
use turborel::value::Value;
use turborel_client::Column;
use turborel_client::connection::{Sink, Streamed};

use crate::export::{self, Export, Form};
use crate::run::Statements;

/// What ends a statement written whole.
const SEMICOLON: &str = ";";
/// The delimiters a statement holding a semicolon is ended by, the first
/// it does not hold.
const DELIMITERS: [&str; 4] = ["//", "$$", "@@", "##"];
/// The kind of a row of the script that names the query of a table's rows.
const ROWS: &str = "ROWS";
/// The columns of the script: its kind, schema and name, and statement.
const KIND: usize = 1;
/// The column of the object's schema.
const SCHEMA: usize = 2;
/// The column of the object's name.
const NAME: usize = 3;
/// The column of the statement.
const STATEMENT: usize = 4;

/// What `\dump` writes of the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    /// None.
    None,
    /// An INSERT of each row, in the script.
    Inserts,
    /// A file of each table's rows, in the form given.
    Files(Form),
}

/// What `\dump` writes, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dump {
    /// The script's file.
    pub file: PathBuf,
    /// What of the rows.
    pub rows: Rows,
    /// The schemas written, all if none.
    pub schemas: Vec<String>,
}

impl Dump {
    /// What `args` ask for, a file then options.
    ///
    /// # Errors
    ///
    /// What is wrong with them.
    pub fn parse(args: &[String]) -> Result<Dump, String> {
        let [file, options @ ..] = args else { return Err("\\dump FILE [inserts | csv | text] [schema NAME...]".to_owned()) };
        let mut how = Dump { file: PathBuf::from(file), rows: Rows::None, schemas: Vec::new() };
        let mut each = options.iter();
        while let Some(option) = each.next() {
            match option.as_str() {
                "inserts" => how.rows = Rows::Inserts,
                "csv" => how.rows = Rows::Files(Form::Csv),
                "text" => how.rows = Rows::Files(Form::Text),
                "schema" => {
                    how.schemas.extend(each.by_ref().cloned());
                    if how.schemas.is_empty() {
                        return Err("\\dump: schema needs a name".to_owned());
                    }
                }
                other => return Err(format!("\\dump: {other} is no option")),
            }
        }
        Ok(how)
    }

    /// The SCRIPT DATABASE it runs.
    pub fn statement(&self) -> String {
        let mut sql = "SCRIPT DATABASE".to_owned();
        if !self.schemas.is_empty() {
            sql.push_str(" SCHEMA ");
            sql.push_str(&self.schemas.join(", "));
        }
        sql.push_str(match self.rows {
            Rows::None => "",
            Rows::Inserts => " WITH DATA",
            Rows::Files(_) => " WITH DATA FILES",
        });
        sql
    }

    /// The file of the rows of the `n`th table, `schema`.`name`, beside the
    /// script's, named as the script's was.
    fn rows_file(&self, n: usize, (schema, name): (&str, &str)) -> PathBuf {
        let plain = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>();
        let extension = if self.rows == Rows::Files(Form::Text) { "tsv" } else { "csv" };
        let stem = self.file.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        self.file.with_file_name(format!("{stem}.{n}.{}.{}.{extension}", plain(schema), plain(name)))
    }
}

/// Writes `sql`, one statement, to `out`, ended so the client runs it.
///
/// # Errors
///
/// The write's.
pub fn write_statement(out: &mut dyn Write, sql: &str) -> io::Result<()> {
    if !sql.contains(SEMICOLON) {
        return writeln!(out, "{sql}{SEMICOLON}");
    }
    let Some(end) = DELIMITERS.iter().find(|d| !sql.contains(**d)) else {
        return Err(io::Error::other("a statement holds every delimiter the script may end it with"));
    };
    writeln!(out, "\\delimiter {end}\n{sql}\n{end}\n\\delimiter {SEMICOLON}")
}

/// The rows of the script as they come, written to the file unless they
/// are kept to write once the rows' files are.
struct Script<'a> {
    /// The script's file.
    out: &'a mut dyn Write,
    /// The rows kept, of WITH DATA FILES.
    kept: Option<Vec<Row>>,
    /// The first failure to write.
    failed: Option<io::Error>,
    /// How many statements were written or kept.
    count: u64,
}

impl Sink for Script<'_> {
    fn columns(&mut self, _columns: &[Column]) {}

    fn rows(&mut self, rows: &[Row]) {
        self.count = self.count.saturating_add(u64::try_from(rows.len()).unwrap_or(u64::MAX));
        if let Some(kept) = self.kept.as_mut() {
            kept.extend(rows.iter().cloned());
            return;
        }
        for row in rows {
            if self.failed.is_none() {
                self.failed = write_statement(self.out, &text(row, STATEMENT)).err();
            }
        }
    }
}

/// The text of `row`'s column `at`, empty if null.
fn text(row: &Row, at: usize) -> String {
    match row.get(at) {
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}

/// Writes what `how` asks over `connection`, in one transaction of one
/// snapshot, and returns how many statements the script holds.
///
/// # Errors
///
/// A statement fails, or a file cannot be written.
pub fn dump<S: Statements + ?Sized>(connection: &mut S, how: &Dump) -> Result<u64, String> {
    if connection.in_transaction() {
        return Err("\\dump runs outside a transaction: commit or roll back first".to_owned());
    }
    connection.set_autocommit(false);
    let done = snapshot(connection, how);
    let ended = connection.query_into(if done.is_ok() { "COMMIT" } else { "ROLLBACK" }, &mut Discard).map(drop);
    let count = done?;
    ended.map_err(|f| f.to_string())?;
    Ok(count)
}

/// `dump`'s work, in the transaction it ends.
fn snapshot<S: Statements + ?Sized>(connection: &mut S, how: &Dump) -> Result<u64, String> {
    let failed = |f: turborel_client::Failure| f.to_string();
    connection.query_into("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY", &mut Discard).map_err(failed)?;
    let file = File::create(&how.file).map_err(|e| format!("cannot write {}: {e}", how.file.display()))?;
    let mut out = BufWriter::new(file);
    let files = matches!(how.rows, Rows::Files(_));
    let mut script = Script { out: &mut out, kept: files.then(Vec::new), failed: None, count: 0 };
    let streamed = connection.query_into(&how.statement(), &mut script).map_err(failed)?;
    if !matches!(streamed, Streamed::Rows(_)) {
        return Err("SCRIPT DATABASE gave no rows".to_owned());
    }
    let (kept, count) = (script.kept.take(), script.count);
    if let Some(e) = script.failed.take() {
        return Err(format!("cannot write {}: {e}", how.file.display()));
    }
    if let Some(rows) = kept {
        written(connection, how, &rows, &mut out)?;
    }
    out.flush().map_err(|e| format!("cannot write {}: {e}", how.file.display()))?;
    Ok(count)
}

/// Writes `rows`, the script of WITH DATA FILES, to `out`, each query of
/// a table's rows exported to its file and imported by `\import`.
fn written<S: Statements + ?Sized>(connection: &mut S, how: &Dump, rows: &[Row], out: &mut dyn Write) -> Result<(), String> {
    let cannot = |e: io::Error| format!("cannot write {}: {e}", how.file.display());
    let form = if let Rows::Files(form) = how.rows { form } else { Form::Csv };
    for (n, row) in rows.iter().enumerate() {
        if text(row, KIND) != ROWS {
            write_statement(out, &text(row, STATEMENT)).map_err(cannot)?;
            continue;
        }
        let (schema, name) = (text(row, SCHEMA), text(row, NAME));
        let path = how.rows_file(n, (&schema, &name));
        // Text has no quotes, so its null is written TEXT_NULL, not the
        // empty field an empty string is.
        let (delimiter, null, option) = if form == Form::Text { ('\t', TEXT_NULL, "tsv") } else { (',', "", "csv") };
        let export = Export { query: text(row, STATEMENT), file: path.clone(), form, header: true, delimiter, null: null.to_owned() };
        export::export(connection, &export)?;
        let table = format!("{}.{}", quoted(&schema), quoted(&name));
        let nulled = if null.is_empty() { String::new() } else { format!(" null '{null}'") };
        writeln!(out, "\\import {table} {} {option} header{nulled}", path_word(&path)).map_err(cannot)?;
    }
    Ok(())
}

/// \[DESIGN\] What a null is written as in a text file of `\dump`, apart
/// from the empty field of an empty string (RULES.md D4169).
const TEXT_NULL: &str = "\\N";

/// `name` as a delimited identifier, as `\import` reads a word.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `path` as one word of a command, quoted.
fn path_word(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// A sink that keeps nothing, of a statement whose rows are none.
struct Discard;

impl Sink for Discard {
    fn columns(&mut self, _columns: &[Column]) {}

    fn rows(&mut self, _rows: &[Row]) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words of `text`, split at each space.
    fn args(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    /// Verifies: [EXTENSION] RULES.md D4169. `\dump` takes a file, what of
    /// the rows, and schemas, and runs SCRIPT DATABASE of them; wrong
    /// options are refused.
    #[test]
    fn dumps_are_read_from_their_arguments() {
        let plain = Dump::parse(&args("out.sql")).unwrap();
        assert_eq!(plain.statement(), "SCRIPT DATABASE");
        let inserts = Dump::parse(&args("out.sql inserts schema A B")).unwrap();
        assert_eq!(inserts.statement(), "SCRIPT DATABASE SCHEMA A, B WITH DATA");
        let files = Dump::parse(&args("dir/out.sql text")).unwrap();
        assert_eq!(files.statement(), "SCRIPT DATABASE WITH DATA FILES");
        assert_eq!(files.rows_file(3, ("S", "my t")), PathBuf::from("dir/out.sql.3.S.my_t.tsv"));
        assert!(Dump::parse(&[]).is_err());
        assert!(Dump::parse(&args("f nope")).is_err());
        assert!(Dump::parse(&args("f schema")).is_err());
    }

    /// Verifies: [EXTENSION] RULES.md D4169. A statement without a
    /// semicolon ends with one, and one holding a semicolon is ended by a
    /// delimiter it does not hold, the semicolon set back after.
    #[test]
    fn statements_are_ended_so_they_run_back() {
        let written = |sql: &str| {
            let mut out = Vec::new();
            write_statement(&mut out, sql).map(|()| String::from_utf8(out).unwrap())
        };
        assert_eq!(written("CREATE SCHEMA S").unwrap(), "CREATE SCHEMA S;\n");
        assert_eq!(written("BEGIN RETURN 1; END").unwrap(), "\\delimiter //\nBEGIN RETURN 1; END\n//\n\\delimiter ;\n");
        assert_eq!(written("VALUES ';//'").unwrap(), "\\delimiter $$\nVALUES ';//'\n$$\n\\delimiter ;\n");
        assert!(written("';//$$@@##'").is_err());
    }
}
