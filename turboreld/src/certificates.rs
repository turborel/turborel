//! \[DESIGN\] `turboreld --dir PATH tls init [--name NAME]...
//! [--valid-years N]` (RULES.md D3215, D3927). It makes a database a certificate authority of its own, and
//! a certificate that authority signs for the server, of this machine's
//! loopback by name and address and of each name given. It writes the
//! authority's certificate, the server's and the server's key into the
//! directory `tls` of the database's own, and the server takes them as it
//! starts, SERVER.TLS ON with them (`taken`). So a client that trusts the authority's file verifies the server
//! as `verify-full`, the client's default, asks (D3210), from its first
//! connection. The certificates hold for `--valid-years`, two by default
//! (`DEFAULT_VALID_YEARS`).
//!
//! Each certificate names its key by a Subject Key Identifier, and the
//! server's names the authority's key by an Authority Key Identifier, as
//! RFC 5280 §4.2.1.1 and §4.2.1.2 ask, so a client's TLS that checks
//! certificates strictly finds the chain (RULES.md D3512).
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
use turborel::db::Database;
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
/// The option giving the years the certificates hold (RULES.md D3927).
const YEARS_OPTION: &str = "--valid-years";
/// The directory of the files, within the database's. It is the node's
/// own, so an export leaves it behind, and no backup or member installing
/// one takes it (RULES.md D3510).
pub use turborel::db::export::TLS_DIRECTORY;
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
/// \[DESIGN\] The years the certificates hold from the day they are made,
/// unless `--valid-years` says (RULES.md D3927). The server's key is a
/// private authentication key, kept on the server's disk, and NIST SP
/// 800-57 Part 1 Rev. 5 §5.3.6 (Table 1) suggests a cryptoperiod of one
/// to two years for one. The authority's key signs once and is dropped,
/// so only the server's bounds the span, and two, the upper end, spares
/// the operator a yearly renewal of a database's own authority.
pub const DEFAULT_VALID_YEARS: u32 = 2;
/// The last year a certificate may hold to. RFC 5280 §4.1.2.5.2 writes a
/// GeneralizedTime's year in four digits.
const LAST_YEAR: i32 = 9999;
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
    /// The years the certificates hold, from 1 (RULES.md D3927).
    pub valid_years: u32,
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
    let mut init = TlsInit { names: Vec::new(), valid_years: DEFAULT_VALID_YEARS };
    let mut rest = rest.iter();
    while let Some(word) = rest.next() {
        let option = word.as_str();
        let value = rest.next().ok_or_else(|| match option {
            NAME_OPTION | YEARS_OPTION => format!("{option} needs a value"),
            _ => wrong_option(option),
        })?;
        match option {
            NAME_OPTION => init.names.push(value.clone()),
            YEARS_OPTION => init.valid_years = years(value)?,
            _ => return Err(wrong_option(option)),
        }
    }
    Ok(init)
}

/// The refusal of `word`, no option of `tls init`.
fn wrong_option(word: &str) -> String {
    format!("{TLS_COMMAND} {INIT} takes {NAME_OPTION} NAME and {YEARS_OPTION} N, not {word}")
}

/// The years `text` gives `--valid-years`, a whole number from 1.
fn years(text: &str) -> Result<u32, String> {
    text.parse().ok().filter(|&n: &u32| n > 0).ok_or_else(|| format!("{YEARS_OPTION} takes a whole number of years from 1, not {text}"))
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
    let made = made(&init.names, today(), init.valid_years)?;
    within(config, None, |_| {
        std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
        written(&authority, &made.authority, false)?;
        written(&chain, &made.chain, false)?;
        written(&key, &made.key, true)?;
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

/// \[DESIGN\] Gives `db`, kept in the directory `config` names, the files
/// `tls init` wrote there, if the server's chain and key are both there,
/// as the defaults of SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY, and
/// SERVER.TLS ON by default (RULES.md D4105). The three are the node's,
/// logged nowhere (D4103), so the files themselves carry them from one
/// start to the next. A value `--set` or the configuration file gives
/// stands over each, as over any default.
///
/// # Errors
///
/// What failed, for the operator. The directory may not be found, or a
/// default refused.
pub(crate) fn taken(db: &Database, config: &Config) -> Result<(), String> {
    let Store::Dir(dir) = &config.store else { return Ok(()) };
    let dir = std::path::absolute(dir).map_err(|e| format!("cannot find {}: {e}", dir.display()))?;
    let [_, chain, key] = files(&dir);
    if !(chain.is_file() && key.is_file()) {
        return Ok(());
    }
    let given =
        |name: &str, value: &str| db.set_setting_default(name, &Value::Char(value.into())).map_err(|e| format!("cannot set {name}: {e}"));
    given(TLS_CERTIFICATE, &chain.display().to_string())?;
    given(TLS_KEY, &key.display().to_string())?;
    given(TLS, ON)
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
/// `years`.
fn hold(params: &mut CertificateParams, (year, month, day): (i64, i64, i64), years: u32) -> Result<(), String> {
    let wrong = |_| "today is no day a certificate holds from".to_owned();
    let (year, month, day) = (i32::try_from(year).map_err(wrong)?, u8::try_from(month).map_err(wrong)?, u8::try_from(day).map_err(wrong)?);
    let past = || format!("{years} years from {year} is past {LAST_YEAR}, the last year a certificate can hold to");
    let last = i32::try_from(years).ok().and_then(|n| n.checked_add(year)).filter(|&last| last <= LAST_YEAR).ok_or_else(past)?;
    let last_day = u8::try_from(i64::from(day).min(LAST_COMMON_DAY)).map_err(wrong)?;
    params.not_before = rcgen::date_time_ymd(year, month, day);
    params.not_after = rcgen::date_time_ymd(last, month, last_day);
    Ok(())
}

/// The authority, the server's certificate of the loopback and `more`
/// signed by it, and the server's key, each held from `today` for
/// `years`.
fn made(more: &[String], today: (i64, i64, i64), years: u32) -> Result<Made, String> {
    let failed = |e: rcgen::Error| format!("cannot make the certificates: {e}");
    let mut params = CertificateParams::new(Vec::<String>::new()).map_err(failed)?;
    params.distinguished_name.push(DnType::CommonName, AUTHORITY_NAME);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    // A self-signed authority names its own key as its authority's too,
    // which RFC 5280 §4.2.1.1 allows (RULES.md D3512).
    params.use_authority_key_identifier_extension = true;
    hold(&mut params, today, years)?;
    let signing = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(failed)?;
    let issuer = CertifiedIssuer::self_signed(params, signing).map_err(failed)?;
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(failed)?;
    let mut server = CertificateParams::new(names(more)).map_err(failed)?;
    server.distinguished_name.push(DnType::CommonName, LOOPBACK[0]);
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    // An end entity's basic constraints say so, with its Subject Key
    // Identifier, and its Authority Key Identifier names the authority's
    // key, which a strict check asks of every certificate not self-signed
    // (RFC 5280 §4.2.1.1, §4.2.1.2, RULES.md D3512).
    server.is_ca = IsCa::ExplicitNoCa;
    server.use_authority_key_identifier_extension = true;
    hold(&mut server, today, years)?;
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

    /// Verifies: [DESIGN] RULES.md D3215, D3927. `tls init` takes `--name
    /// NAME` more than once and `--valid-years N`, two years when it names
    /// none, and nothing else, saying what is wrong. Years of 0, of a
    /// negative number or of no number are refused.
    #[test]
    fn tls_init_takes_names_and_years() {
        let words = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(parse_tls(&words("init")), Ok(TlsInit { names: Vec::new(), valid_years: DEFAULT_VALID_YEARS }));
        assert_eq!(DEFAULT_VALID_YEARS, 2);
        let named = parse_tls(&words("init --name db.example --valid-years 5 --name 10.0.0.5")).unwrap();
        assert_eq!((named.names.as_slice(), named.valid_years), (["db.example", "10.0.0.5"].map(str::to_owned).as_slice(), 5));
        assert_eq!(parse_tls(&words("")).unwrap_err(), "tls takes init");
        assert_eq!(parse_tls(&words("make")).unwrap_err(), "tls takes init, not make");
        assert_eq!(parse_tls(&words("init db")).unwrap_err(), "tls init takes --name NAME and --valid-years N, not db");
        assert_eq!(parse_tls(&words("init db x")).unwrap_err(), "tls init takes --name NAME and --valid-years N, not db");
        assert_eq!(parse_tls(&words("init --name")).unwrap_err(), "--name needs a value");
        assert_eq!(parse_tls(&words("init --valid-years")).unwrap_err(), "--valid-years needs a value");
        for wrong in ["0", "-1", "two", "4294967296"] {
            let refused = parse_tls(&words(&format!("init --valid-years {wrong}"))).unwrap_err();
            assert_eq!(refused, format!("--valid-years takes a whole number of years from 1, not {wrong}"));
        }
        assert_eq!(names(&named.names), ["localhost", "127.0.0.1", "::1", "db.example", "10.0.0.5"]);
    }

    /// Verifies: [DESIGN] RULES.md D3215, D3927. The certificates hold
    /// from the day given for the years given, to the 28th in the last
    /// year of one made later in a month, so a February's always has its
    /// day. Each certificate made says its last day as its notAfter, which
    /// moves with the years. A month no calendar has is refused, and so are
    /// years past 9999 and a name no certificate holds.
    #[test]
    fn the_certificates_hold_for_their_years() {
        let mut params = CertificateParams::default();
        hold(&mut params, (2026, 12, 4), 10).unwrap();
        assert_eq!((params.not_before, params.not_after), (rcgen::date_time_ymd(2026, 12, 4), rcgen::date_time_ymd(2036, 12, 4)));
        hold(&mut params, (2024, 1, 31), 2).unwrap();
        assert_eq!(params.not_after, rcgen::date_time_ymd(2026, 1, 28));
        assert!(hold(&mut params, (2026, 300, 1), 2).is_err());
        assert!(hold(&mut params, (2026, 12, 4), 7973).is_ok(), "to 9999");
        let past = hold(&mut params, (2026, 12, 4), 7974).unwrap_err();
        assert_eq!(past, "7974 years from 2026 is past 9999, the last year a certificate can hold to");
        assert!(hold(&mut params, (2026, 12, 4), u32::MAX).is_err(), "past any year");
        for (years, after) in [(2_u32, b"281204000000Z"), (3, b"291204000000Z")] {
            let pems = made(&["db.example".to_owned()], (2026, 12, 4), years).unwrap();
            for pem in [&pems.authority, &pems.chain] {
                assert!(der(pem).windows(after.len()).any(|w| w == after), "the notAfter of {years} years");
            }
        }
        let pems = made(&["db.example".to_owned()], (2026, 12, 4), DEFAULT_VALID_YEARS).unwrap();
        assert!(pems.authority.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(pems.chain.starts_with("-----BEGIN CERTIFICATE-----") && pems.key.contains("PRIVATE KEY"));
        assert!(made(&["ünicode.example".to_owned()], (2026, 12, 4), DEFAULT_VALID_YEARS).is_err());
        let (year, month, day) = today();
        assert!(year > 2000 && (1..=12).contains(&month) && (1..=31).contains(&day), "a day of the calendar");
    }

    /// The last arc of the OIDs of the Subject Key Identifier and the
    /// Authority Key Identifier, 2.5.29.14 and 2.5.29.35 (RFC 5280).
    const SKI: u8 = 14;
    const AKI: u8 = 35;

    /// The DER of the PEM certificate `pem`.
    fn der(pem: &str) -> Vec<u8> {
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        turborel::xml::base64(&body).unwrap()
    }

    /// The key identifier of the extension 2.5.29.`arc` of `der`, if it
    /// has it. Its value is an OCTET STRING, the identifier itself in a
    /// Subject Key Identifier, and in an Authority Key Identifier a
    /// SEQUENCE whose first field, \[0\], is the identifier. Neither is
    /// critical, so no BOOLEAN comes between.
    fn key_id(der: &[u8], arc: u8) -> Option<Vec<u8>> {
        let oid = [0x06, 0x03, 0x55, 0x1D, arc];
        let at = der.windows(oid.len()).position(|w| w == oid)?.saturating_add(oid.len());
        // Past the OCTET STRING's tag and length, and the SEQUENCE's.
        let value = &der[at.saturating_add(2)..];
        let (length, id) = if arc == SKI { (value[1], &value[2..]) } else { (value[3], &value[4..]) };
        Some(id[..usize::from(length)].to_vec())
    }

    /// Verifies: [DESIGN] RULES.md D3512. Each certificate `tls init`
    /// makes names its key by a Subject Key Identifier, and names the
    /// authority's key by an Authority Key Identifier, the server's that
    /// of the authority's Subject Key Identifier, as RFC 5280 §4.2.1.1 and
    /// §4.2.1.2 ask. The server's basic constraints, critical, say it is
    /// no authority. Regression test (R-TEST-7): the server's certificate
    /// had neither identifier, so a client's TLS that checks certificates
    /// strictly refused it.
    #[test]
    fn the_certificates_name_their_keys() {
        let pems = made(&[], (2026, 12, 4), DEFAULT_VALID_YEARS).unwrap();
        let (authority, server) = (der(&pems.authority), der(&pems.chain));
        let own = key_id(&authority, SKI).unwrap();
        assert_eq!(own.len(), 20, "a truncated SHA-256 of the key");
        assert_eq!(key_id(&authority, AKI).as_ref(), Some(&own));
        assert_eq!(key_id(&server, AKI).as_ref(), Some(&own));
        let server_own = key_id(&server, SKI).unwrap();
        assert_eq!(server_own.len(), 20);
        assert_ne!(server_own, own);
        let no_authority = [0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x02, 0x30, 0x00];
        assert!(server.windows(no_authority.len()).any(|w| w == no_authority));
    }
}
