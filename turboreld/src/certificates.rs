//! \[DESIGN\] `turboreld --dir PATH tls init [--name NAME]...` (RULES.md
//! D3215). It makes a database a certificate authority of its own, and
//! a certificate that authority signs for the server, of this machine's
//! loopback by name and address and of each name given. It writes the
//! authority's certificate, the server's and the server's key into the
//! directory `tls` of the database's own, and turns SERVER.TLS ON with
//! them. So a client that trusts the authority's file verifies the server
//! as `verify-full`, the client's default, asks (D3210), from its first
//! connection.
//!
//! The authority's key signs once and is dropped, never written, so no
//! one can sign another certificate by it. The server's key is written
//! for its owner alone to read on Unix. Files already there are never
//! written over, so a database's certificates are made once, and made
//! again only once the operator removes the directory.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose};
use turborel::value::Value;
use turborel::value::datetime::{Datetime, Field, Moment, utc_of_unix};
use turborel_server::settings::{TLS, TLS_CERTIFICATE, TLS_KEY};

use crate::{Config, Store, within};

/// The word of the command, after the options.
pub const TLS_COMMAND: &str = "tls";
/// The word of its one action.
const INIT: &str = "init";
/// The option naming one more name of the server's certificate.
const NAME_OPTION: &str = "--name";
/// The directory of the files, within the database's.
pub const TLS_DIRECTORY: &str = "tls";
/// The authority's certificate, which a client trusts (`tls_roots`,
/// `--tls`).
pub const AUTHORITY_FILE: &str = "ca.pem";
/// The server's certificate chain (SERVER.TLS_CERTIFICATE).
pub const CHAIN_FILE: &str = "chain.pem";
/// The server's private key (SERVER.TLS_KEY).
pub const KEY_FILE: &str = "key.pem";
/// The names of this machine's loopback, by name and by address, which
/// the server's certificate is always of, so a client of this machine
/// verifies it however it names the server.
const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
/// The common name of the authority, which no client checks.
const AUTHORITY_NAME: &str = "Turborel database authority";
/// The years the certificates hold from the day they are made. A
/// database's own authority signs one server, so a span of years spares
/// its operator a renewal, while one not forever bounds a key lost.
const VALID_YEARS: i64 = 10;
/// The day of a month every month has, the last day a certificate made on
/// a later day holds to, in its last year.
const LAST_COMMON_DAY: i64 = 28;
/// The microseconds of a second, as the core counts time.
const MICROS_PER_SECOND: i64 = 1_000_000;
/// The mode of the key's file on Unix, read and written by its owner
/// alone.
#[cfg(unix)]
const KEY_MODE: u32 = 0o600;
/// What turns SERVER.TLS on.
const ON: &str = "ON";

/// What `tls init` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsInit {
    /// The names the server's certificate is of beside the loopback's.
    pub names: Vec<String>,
}

/// The command the words after `tls` name.
///
/// # Errors
///
/// What is wrong with them, for the operator.
pub fn parse_tls(words: &[String]) -> Result<TlsInit, String> {
    let Some((first, rest)) = words.split_first() else { return Err(format!("{TLS_COMMAND} takes {INIT}")) };
    if first != INIT {
        return Err(format!("{TLS_COMMAND} takes {INIT}, not {first}"));
    }
    let mut names = Vec::new();
    let mut rest = rest.iter();
    while let Some(word) = rest.next() {
        if word != NAME_OPTION {
            return Err(format!("{TLS_COMMAND} {INIT} takes {NAME_OPTION} NAME, not {word}"));
        }
        names.push(rest.next().ok_or_else(|| format!("{NAME_OPTION} needs a value"))?.clone());
    }
    Ok(TlsInit { names })
}

/// The certificates `tls init` makes, as PEM: the authority's, the
/// server's, and the server's key.
struct Made {
    authority: String,
    chain: String,
    key: String,
}

/// Does `tls init` for `config`'s database, as `init` asks, telling `out`
/// where the authority's file is, and how a client trusts it.
///
/// # Errors
///
/// What failed, for the operator. The database may not be kept in a
/// directory, or be held by a server, or have the files already, or a
/// name may be none a certificate can hold.
pub fn run_tls_init(config: &Config, init: &TlsInit, out: &mut dyn Write) -> Result<(), String> {
    let Store::Dir(dir) = &config.store else {
        return Err(format!("{TLS_COMMAND} {INIT} works on a database kept in a directory: name it with --dir"));
    };
    let dir = std::path::absolute(dir).map_err(|e| format!("cannot find {}: {e}", dir.display()))?;
    let folder = dir.join(TLS_DIRECTORY);
    let [authority, chain, key] = files(&dir);
    if let Some(there) = [&authority, &chain, &key].into_iter().find(|file| file.exists()) {
        return Err(format!(
            "{} is there already: {TLS_COMMAND} {INIT} makes a database's first certificates, so remove {} to make new ones",
            there.display(),
            folder.display()
        ));
    }
    let made = made(&init.names, today())?;
    within(config, None, |server| {
        std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
        written(&authority, &made.authority, false)?;
        written(&chain, &made.chain, false)?;
        written(&key, &made.key, true)?;
        let db = server.database();
        let set = |name: &str, value: &str| db.set_setting(name, &Value::Char(value.into())).map_err(|e| format!("cannot set {name}: {e}"));
        set(TLS_CERTIFICATE, &chain.display().to_string())?;
        set(TLS_KEY, &key.display().to_string())?;
        set(TLS, ON)?;
        writeln!(
            out,
            "SERVER.TLS is ON, by a certificate of {}. A client trusts the authority of {}, as by --tls {} or tls_roots.",
            names(&init.names).join(", "),
            authority.display(),
            authority.display()
        )
        .map_err(|e| format!("cannot write: {e}"))
    })
}

/// The names the server's certificate is of, the loopback's and then
/// `more`.
fn names(more: &[String]) -> Vec<String> {
    LOOPBACK.iter().map(|name| (*name).to_owned()).chain(more.iter().cloned()).collect()
}

/// Today's year, month and day, in UTC.
fn today() -> (i64, i64, i64) {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let micros = i64::try_from(since.as_secs()).unwrap_or(i64::MAX).saturating_mul(MICROS_PER_SECOND);
    let date = Datetime::of_local(Moment::Date, utc_of_unix(micros), 0, false, 0);
    let field = |f: Field| date.field(f).unwrap_or(1);
    (field(Field::Year), field(Field::Month), field(Field::Day))
}

/// `params` held from `(year, month, day)`, a day of the calendar, for
/// `VALID_YEARS`.
fn hold(params: &mut CertificateParams, (year, month, day): (i64, i64, i64)) -> Result<(), String> {
    let wrong = |_| "today is no day a certificate holds from".to_owned();
    let (year, month, day) = (i32::try_from(year).map_err(wrong)?, u8::try_from(month).map_err(wrong)?, u8::try_from(day).map_err(wrong)?);
    let last = i32::try_from(VALID_YEARS).map_err(wrong)?.checked_add(year).ok_or("the last year is past the calendar")?;
    let last_day = u8::try_from(i64::from(day).min(LAST_COMMON_DAY)).map_err(wrong)?;
    params.not_before = rcgen::date_time_ymd(year, month, day);
    params.not_after = rcgen::date_time_ymd(last, month, last_day);
    Ok(())
}

/// The authority, the server's certificate of the loopback and `more`
/// signed by it, and the server's key, each held from `today`.
fn made(more: &[String], today: (i64, i64, i64)) -> Result<Made, String> {
    let failed = |e: rcgen::Error| format!("cannot make the certificates: {e}");
    let mut params = CertificateParams::new(Vec::<String>::new()).map_err(failed)?;
    params.distinguished_name.push(DnType::CommonName, AUTHORITY_NAME);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    hold(&mut params, today)?;
    let signing = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(failed)?;
    let issuer = CertifiedIssuer::self_signed(params, signing).map_err(failed)?;
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(failed)?;
    let mut server = CertificateParams::new(names(more)).map_err(failed)?;
    server.distinguished_name.push(DnType::CommonName, LOOPBACK[0]);
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    hold(&mut server, today)?;
    let certificate = server.signed_by(&key, &issuer).map_err(failed)?;
    Ok(Made { authority: issuer.pem(), chain: certificate.pem(), key: key.serialize_pem() })
}

/// Writes `text` to `path`, a new file, for its owner alone to read if
/// `secret`, as a key is on Unix.
fn written(path: &Path, text: &str, secret: bool) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    if secret {
        private(&mut options);
    }
    let mut file = options.open(path).map_err(|e| format!("cannot make {}: {e}", path.display()))?;
    file.write_all(text.as_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// `options` making a file its owner alone reads and writes, on Unix.
#[cfg(unix)]
fn private(options: &mut OpenOptions) {
    std::os::unix::fs::OpenOptionsExt::mode(options, KEY_MODE);
}

/// `options` as they are, as elsewhere a file takes the permissions of its
/// directory, the database's.
#[cfg(not(unix))]
fn private(_: &mut OpenOptions) {}

/// The files `tls init` writes in the database's directory `dir`: the
/// authority's, the server's chain and its key.
pub fn files(dir: &Path) -> [PathBuf; 3] {
    [AUTHORITY_FILE, CHAIN_FILE, KEY_FILE].map(|name| dir.join(TLS_DIRECTORY).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3215. `tls init` takes `--name NAME`
    /// more than once, and nothing else, saying what is wrong.
    #[test]
    fn tls_init_takes_names() {
        let words = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(parse_tls(&words("init")), Ok(TlsInit { names: Vec::new() }));
        let named = parse_tls(&words("init --name db.example --name 10.0.0.5")).unwrap();
        assert_eq!(named.names, ["db.example", "10.0.0.5"]);
        assert_eq!(parse_tls(&words("")).unwrap_err(), "tls takes init");
        assert_eq!(parse_tls(&words("make")).unwrap_err(), "tls takes init, not make");
        assert_eq!(parse_tls(&words("init db")).unwrap_err(), "tls init takes --name NAME, not db");
        assert_eq!(parse_tls(&words("init --name")).unwrap_err(), "--name needs a value");
        assert_eq!(names(&named.names), ["localhost", "127.0.0.1", "::1", "db.example", "10.0.0.5"]);
    }

    /// Verifies: [DESIGN] RULES.md D3215. The certificates hold from the
    /// day given for ten years, to the 28th in the last year of one made
    /// later in a month, so a February's always has its day. A month no
    /// calendar has is refused, and so is a name no certificate holds.
    #[test]
    fn the_certificates_hold_for_their_years() {
        let mut params = CertificateParams::default();
        hold(&mut params, (2026, 12, 4)).unwrap();
        assert_eq!((params.not_before, params.not_after), (rcgen::date_time_ymd(2026, 12, 4), rcgen::date_time_ymd(2036, 12, 4)));
        hold(&mut params, (2024, 1, 31)).unwrap();
        assert_eq!(params.not_after, rcgen::date_time_ymd(2034, 1, 28));
        assert!(hold(&mut params, (2026, 300, 1)).is_err());
        let made = made(&["db.example".to_owned()], (2026, 12, 4)).unwrap();
        assert!(made.authority.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(made.chain.starts_with("-----BEGIN CERTIFICATE-----") && made.key.contains("PRIVATE KEY"));
        assert!(made(&["ünicode.example".to_owned()], (2026, 12, 4)).is_err());
        let (year, month, day) = today();
        assert!(year > 2000 && (1..=12).contains(&month) && (1..=31).contains(&day), "a day of the calendar");
    }
}
