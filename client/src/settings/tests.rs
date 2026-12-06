//! Unit tests of connection settings (RULES.md D202, D203). They cover the
//! URI, the service file, the password file, the environment, and the
//! order the layers are laid in.

use std::collections::BTreeMap;

use super::*;

/// An environment of `pairs`, as `Settings::resolve_in` reads one.
fn environment(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: BTreeMap<String, String> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |name| map.get(name).cloned()
}

/// A scratch file of `contents`, named for `test`, in the system's temporary
/// directory.
fn scratch(test: &str, contents: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("turborel-client-{test}-{}", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

/// Verifies: [DESIGN] RULES.md D202. A URI gives its user, password,
/// hosts each of its port, an IPv6 address in brackets, a local socket
/// percent-encoded, and its query's settings. Percent-encoding is decoded
/// in each part.
#[test]
fn a_uri_gives_its_user_hosts_and_settings() {
    let uri = "turborel://ann:p%40ss@db1:7000,[::1]:7001,db3,%2Frun%2Fs.sock/?tls_mode=verify-full&target=read-write&connect_timeout=5";
    let options = Options::from_uri(uri).unwrap();
    assert_eq!(options.get(USER), Some("ann"));
    assert_eq!(options.get(PASSWORD), Some("p@ss"));
    let settings = Settings::resolve_in(&options, environment(&[])).unwrap();
    assert_eq!(
        settings.hosts,
        [
            Host::Tcp("db1".to_owned(), 7000),
            Host::Tcp("::1".to_owned(), 7001),
            Host::Tcp("db3".to_owned(), DEFAULT_PORT),
            Host::Local(PathBuf::from("/run/s.sock"))
        ]
    );
    assert_eq!((settings.tls_mode, settings.target), (TlsMode::VerifyFull, TargetRole::ReadWrite));
    assert_eq!(settings.connect_timeout, Some(Duration::from_secs(5)));
    assert!(!format!("{options:?} {settings:?}").contains("p@ss"), "the password is never shown");
    let bare = Settings::resolve_in(&Options::from_uri("turborel://ann@/").unwrap(), environment(&[])).unwrap();
    assert_eq!(bare.hosts, [Host::Tcp(DEFAULT_HOST.to_owned(), DEFAULT_PORT)]);
}

/// Verifies: [DESIGN] RULES.md D202, D1550. A URI of another scheme, of a
/// path of two segments, of a key that names no setting, of a pair without
/// `=`, or of a `%` not followed by two hexadecimal digits is refused
/// (SQLSTATE 08001). So is a word no setting takes, a port that is no
/// number, and no user.
#[test]
fn a_malformed_uri_or_setting_is_refused() {
    for uri in ["other://a@b", "turborel://a@b/db/x", "turborel://a@b/?color=red", "turborel://a@b/?tls_mode", "turborel://a%4@b"] {
        assert_eq!(Options::from_uri(uri).unwrap_err().sqlstate, "08001", "{uri}");
    }
    for uri in ["turborel://a@b/?tls_mode=always", "turborel://a@b:port", "turborel://a@b/?connect_timeout=-1", "turborel://b"] {
        assert_eq!(Settings::resolve_in(&Options::from_uri(uri).unwrap(), environment(&[])).unwrap_err().sqlstate, "08001", "{uri}");
    }
}

/// Verifies: [DESIGN] RULES.md D202, D2758. A connection takes TLS 1.3
/// alone and offers rustls's groups unless its settings say otherwise.
/// `tls_least_version` 1.2 takes TLS 1.2 too, and `tls_key_exchange` names
/// the groups offered, by commas, in any case, in order. A version of
/// neither, or a list of no group, an unknown one or one twice, is refused
/// (SQLSTATE 08001), saying why.
#[test]
fn the_tls_offered_is_a_setting() {
    let offer = |query: &str| {
        let options = Options::from_uri(&format!("turborel://ann@db/?{query}")).unwrap();
        Settings::resolve_in(&options, environment(&[])).map(|s| s.tls.offer)
    };
    assert_eq!(offer("tls_mode=require").unwrap(), TlsOffer::default());
    assert_eq!(TlsOffer::default().least_version, LeastVersion::Tls13);
    let named = offer("tls_least_version=1.2&tls_key_exchange=mlkem1024,SECP384R1").unwrap();
    assert_eq!((named.least_version, named.key_exchange), (LeastVersion::Tls12, vec![Group::Mlkem1024, Group::Secp384r1]));
    let refused = offer("tls_least_version=1.1").unwrap_err();
    assert_eq!((refused.sqlstate.as_str(), refused.message.as_str()), ("08001", "tls_least_version is 1.1, not one of 1.2, 1.3"));
    for wrong in ["tls_key_exchange=", "tls_key_exchange=X448", "tls_key_exchange=X25519,x25519"] {
        assert_eq!(offer(wrong).unwrap_err().sqlstate, "08001", "{wrong}");
    }
}

/// Verifies: [DESIGN] RULES.md D202. A setting the program gives prevails
/// over the service's, which prevails over the environment's, which
/// prevails over the default. The environment names the service and its
/// file when the program does not. An empty variable gives nothing.
#[test]
fn settings_are_laid_program_service_environment_default() {
    let file = scratch("precedence", "# servers\n[prod]\nhost = prod-db\nport = 7500\ntls_mode = require\n\n[test]\nhost = test-db\n");
    let env = environment(&[
        ("TURBOREL_SERVICE", "prod"),
        ("TURBOREL_SERVICE_FILE", file.to_str().unwrap()),
        ("TURBOREL_USER", "env-user"),
        ("TURBOREL_PORT", "7600"),
        ("TURBOREL_TLS_MODE", "disable"),
        ("TURBOREL_APPLICATION_NAME", ""),
    ]);
    let mut explicit = Options::new();
    explicit.set(TLS_MODE, "verify-ca").unwrap();
    let settings = Settings::resolve_in(&explicit, &env).unwrap();
    assert_eq!(settings.hosts, [Host::Tcp("prod-db".to_owned(), 7500)], "the service over the environment");
    assert_eq!(settings.tls_mode, TlsMode::VerifyCa, "the program over the service");
    assert_eq!(settings.user, "env-user", "the environment where the service says nothing");
    assert_eq!(settings.application_name, None);
    assert_eq!(settings.channel_binding, None, "none named, so binding_for's default");
    explicit.set(SERVICE, "test").unwrap();
    let chosen = Settings::resolve_in(&explicit, &env).unwrap();
    assert_eq!(chosen.hosts, [Host::Tcp("test-db".to_owned(), 7600)], "the program names the service");
    std::fs::remove_file(file).unwrap();
}

/// Verifies: [DESIGN] RULES.md D203. A service file's section is its
/// lines' settings. A section that is not there, a setting before any
/// section, a line without `=`, a key that names no setting, and a
/// service or service file set by a service are refused, naming the line.
#[test]
fn a_service_file_is_read_by_section() {
    let file = Path::new("services.conf");
    let options = files::service("[a]\nuser=ann\n[b]\nuser = bob\n  host =  h  \n", "b", file).unwrap();
    assert_eq!((options.get(USER), options.get(HOST)), (Some("bob"), Some("h")));
    assert!(files::service("[a]\nuser=ann\n", "b", file).unwrap_err().message.contains("has no service b"));
    for (text, why) in [
        ("user=ann\n", "line 1: a setting comes before any section"),
        ("[a]\nuser\n", "line 2: a setting is <key> = <value>"),
        ("[a]\ncolor=red\n", "line 2: color is no connection setting"),
        ("[a]\nservice=b\n", "line 2: a service cannot set service"),
        ("[a\n", "line 1: a section's name ends with ]"),
    ] {
        let refused = files::service(text, "a", file).unwrap_err();
        assert!(refused.message.contains(why), "{text:?}: {}", refused.message);
    }
}

/// Verifies: [DESIGN] RULES.md D203. The password file gives the password
/// of its first line matching host, port and user, `*` matching any,
/// `\:` and `\\` taken as they are, an escaped `\*` matching only `*`.
/// Comments and short lines are skipped. The settings' own password
/// prevails over it.
#[test]
fn a_password_file_matches_by_host_port_and_user() {
    let text = "# passwords\nshort:line\ndb1:7422:ann:first\n*:*:ann:any\\:host\ndb\\:2:*:bob:c:\\\\d\n\\*:1:carl:star\n";
    assert_eq!(files::password(text, ("db1", "7422", "ann")).as_deref(), Some("first"));
    assert_eq!(files::password(text, ("db9", "1", "ann")).as_deref(), Some("any:host"));
    assert_eq!(files::password(text, ("db:2", "7", "bob")).as_deref(), Some("c:\\d"));
    assert_eq!(files::password(text, ("x", "1", "carl")), None, "an escaped * is a star");
    assert_eq!(files::password(text, ("*", "1", "carl")).as_deref(), Some("star"));
    assert_eq!(files::password(text, ("db1", "7422", "nobody")), None);
    let file = scratch("passfile", text);
    let mut explicit = Options::new();
    explicit.set(USER, "ann").unwrap().set(PASSFILE, file.to_str().unwrap()).unwrap().set(HOST, "db1").unwrap();
    let settings = Settings::resolve_in(&explicit, environment(&[])).unwrap();
    assert_eq!(settings.password_for(&Host::Tcp("db1".to_owned(), 7422)).as_deref(), Some("first"));
    explicit.set(PASSWORD, "given").unwrap();
    let given = Settings::resolve_in(&explicit, environment(&[])).unwrap();
    assert_eq!(given.password_for(&Host::Tcp("db1".to_owned(), 7422)).as_deref(), Some("given"));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(settings.password_for(&Host::Tcp("db1".to_owned(), 7422)), None, "a file that cannot be read gives none");
}

/// Verifies: [DESIGN] RULES.md D202. Every variable of the environment
/// gives its setting, and the words of each kind are read as named.
#[test]
fn the_environment_and_words_are_read() {
    let pairs: Vec<(&str, &str)> = ENVIRONMENT.iter().map(|(name, _)| (*name, "v")).collect();
    let options = Options::environment(environment(&pairs));
    assert!(ENVIRONMENT.iter().all(|(_, key)| options.get(key) == Some("v")));
    assert_eq!(TlsMode::parse(TLS_MODE, "prefer").unwrap(), TlsMode::Prefer);
    assert!(TlsMode::VerifyCa.verifies() && !TlsMode::Require.verifies());
    assert_eq!(ChannelBinding::parse(CHANNEL_BINDING, "require").unwrap(), ChannelBinding::Require);
    assert_eq!(LoadBalance::parse(LOAD_BALANCE, "random").unwrap(), LoadBalance::Random);
    assert!(TargetRole::parse(TARGET, "primary").unwrap_err().message.contains("any, read-write, read-only"));
    let mut both = Options::new();
    both.set(HOST, "a,b").unwrap().set(PORT, "1,2").unwrap().set(USER, "u").unwrap().set(TLS_SYSTEM_ROOTS, "true").unwrap();
    let settings = Settings::resolve_in(&both, environment(&[])).unwrap();
    assert_eq!(settings.hosts, [Host::Tcp("a".to_owned(), 1), Host::Tcp("b".to_owned(), 2)]);
    assert!(settings.tls.system_roots);
}

/// Verifies: [DESIGN] RULES.md D202. A list of hosts with an empty one,
/// an IPv6 address whose bracket is not closed or whose port is no
/// number, a list of ports with one that is no number, and a word no
/// channel binding, target, load balance or truth takes are each refused
/// (SQLSTATE 08001). Several hosts of one port each take it. A service
/// file that cannot be read is refused.
#[test]
fn malformed_hosts_and_words_are_refused() {
    let refused = |pairs: &[(&str, &str)]| {
        let mut options = Options::new();
        options.set(USER, "u").unwrap();
        for (key, value) in pairs {
            options.set(key, value).unwrap();
        }
        Settings::resolve_in(&options, environment(&[])).map(|s| s.hosts).map_err(|e| e.sqlstate)
    };
    for host in ["a,,b", "[::1", "[::1]:x"] {
        assert_eq!(refused(&[(HOST, host)]), Err("08001".to_owned()), "{host}");
    }
    assert_eq!(refused(&[(HOST, "a"), (PORT, "1,x")]), Err("08001".to_owned()));
    for key in [CHANNEL_BINDING, TARGET, LOAD_BALANCE, TLS_SYSTEM_ROOTS] {
        assert_eq!(refused(&[(key, "sometimes")]), Err("08001".to_owned()), "{key}");
    }
    let one_port = vec![Host::Tcp("a".to_owned(), 9), Host::Tcp("b".to_owned(), 9), Host::Tcp("::1".to_owned(), 9)];
    assert_eq!(refused(&[(HOST, "a,b,[::1]"), (PORT, "9")]), Ok(one_port));
    let missing = std::env::temp_dir().join(format!("turborel-client-no-service-{}", std::process::id()));
    assert_eq!(service(&missing, "s").unwrap_err().sqlstate, "08001");
}

/// Verifies: [DESIGN] RULES.md D203. The password file is matched for a
/// local socket by its path and the default port.
#[test]
fn a_password_file_matches_a_local_socket_by_its_path() {
    let file = scratch("passfile-local", &format!("/run/s.sock:{DEFAULT_PORT}:ann:local\n"));
    let mut explicit = Options::new();
    explicit.set(USER, "ann").unwrap().set(PASSFILE, file.to_str().unwrap()).unwrap();
    let settings = Settings::resolve_in(&explicit, environment(&[])).unwrap();
    assert_eq!(settings.password_for(&Host::Local(PathBuf::from("/run/s.sock"))).as_deref(), Some("local"));
    std::fs::remove_file(&file).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D1550, D202. A URI's path names the
/// database, percent-decoded, as the setting `database` and the variable
/// TURBOREL_DATABASE do, the program's over the environment's; a path
/// empty or `/` alone names none, the server's default.
#[test]
fn a_uri_path_names_the_database() {
    let named = |uri: &str, variables: &[(&str, &str)]| {
        Settings::resolve_in(&Options::from_uri(uri).unwrap(), environment(variables)).unwrap().database
    };
    assert_eq!(named("turborel://ann@h/sales", &[]).as_deref(), Some("sales"));
    assert_eq!(named("turborel://ann@h/%22Hr%20Db%22?tls_mode=disable", &[]).as_deref(), Some("\"Hr Db\""));
    assert_eq!(named("turborel://ann@h/", &[]), None);
    assert_eq!(named("turborel://ann@h", &[]), None);
    assert_eq!(named("turborel://ann@h/", &[("TURBOREL_DATABASE", "hr")]).as_deref(), Some("hr"));
    assert_eq!(named("turborel://ann@h/sales", &[("TURBOREL_DATABASE", "hr")]).as_deref(), Some("sales"), "the URI's first");
    assert_eq!(named("turborel://ann@h/?database=hr", &[]).as_deref(), Some("hr"));
}

/// Verifies: [EXTENSION] RULES.md D2605, D202. The setting `role` names
/// the role the session sets as it signs in, from a URI's query, the
/// program or TURBOREL_ROLE, the program's over the environment's; none
/// named is none.
#[test]
fn the_setting_role_names_the_role_set_at_sign_in() {
    let named = |uri: &str, variables: &[(&str, &str)]| {
        Settings::resolve_in(&Options::from_uri(uri).unwrap(), environment(variables)).unwrap().role
    };
    assert_eq!(named("turborel://ann@h/?role=clerk", &[]).as_deref(), Some("clerk"));
    assert_eq!(named("turborel://ann@h/sales?role=%22Mixed%20Case%22", &[]).as_deref(), Some("\"Mixed Case\""));
    assert_eq!(named("turborel://ann@h", &[("TURBOREL_ROLE", "auditor")]).as_deref(), Some("auditor"));
    assert_eq!(named("turborel://ann@h?role=clerk", &[("TURBOREL_ROLE", "auditor")]).as_deref(), Some("clerk"), "the URI's first");
    assert_eq!(named("turborel://ann@h", &[]), None);
}

/// Verifies: [DESIGN] RULES.md D3210, D3214. Settings that name no
/// `tls_mode`, from a URI, the program or the environment, take
/// `verify-full`. A weaker mode named is taken, from any layer, and so is
/// TURBOREL_TLS_ROOTS as the authorities trusted.
#[test]
fn tls_mode_is_verify_full_unless_a_weaker_mode_is_named() {
    let resolved =
        |uri: &str, variables: &[(&str, &str)]| Settings::resolve_in(&Options::from_uri(uri).unwrap(), environment(variables)).unwrap();
    assert_eq!(TlsMode::default(), TlsMode::VerifyFull);
    assert_eq!(resolved("turborel://ann@h", &[]).tls_mode, TlsMode::VerifyFull, "none named");
    for (word, mode) in
        [("disable", TlsMode::Disable), ("prefer", TlsMode::Prefer), ("require", TlsMode::Require), ("verify-ca", TlsMode::VerifyCa)]
    {
        assert_eq!(resolved(&format!("turborel://ann@h/?tls_mode={word}"), &[]).tls_mode, mode, "{word} in the URI");
        assert_eq!(resolved("turborel://ann@h", &[("TURBOREL_TLS_MODE", word)]).tls_mode, mode, "{word} in the environment");
        assert_eq!(mode.word(), word);
    }
    assert_eq!(TlsMode::VerifyFull.word(), "verify-full");
    let rooted = resolved("turborel://ann@h", &[("TURBOREL_TLS_ROOTS", "/etc/turborel/ca.pem")]);
    assert_eq!(rooted.tls.roots.as_deref(), Some(Path::new("/etc/turborel/ca.pem")));
    let named = resolved("turborel://ann@h/?tls_roots=mine.pem", &[("TURBOREL_TLS_ROOTS", "/etc/turborel/ca.pem")]);
    assert_eq!(named.tls.roots.as_deref(), Some(Path::new("mine.pem")), "the URI's over the environment's");
}

/// Verifies: [DESIGN] RULES.md D3212. Settings that name no
/// `channel_binding` require one where a mechanism that binds runs over
/// TLS the mode verifies, and prefer one elsewhere. MC/DC of the three
/// conditions, each flipped alone from the case of all three true:
/// (binds, over TLS, verified) is require, and (no, TLS, verified),
/// (binds, no TLS, verified) and (binds, TLS, unverified) are each
/// prefer. A binding named is taken whatever they are.
#[test]
fn channel_binding_is_required_over_verified_tls_unless_named() {
    let resolved =
        |query: &str| Settings::resolve_in(&Options::from_uri(&format!("turborel://ann@h/?{query}")).unwrap(), environment(&[])).unwrap();
    let verified = resolved("tls_mode=verify-full");
    assert_eq!(verified.binding_for((true, true)), ChannelBinding::Require);
    assert_eq!(verified.binding_for((false, true)), ChannelBinding::Prefer, "a mechanism that binds none");
    assert_eq!(verified.binding_for((true, false)), ChannelBinding::Prefer, "no TLS");
    assert_eq!(resolved("tls_mode=require").binding_for((true, true)), ChannelBinding::Prefer, "TLS unverified");
    assert_eq!(resolved("tls_mode=verify-ca").binding_for((true, true)), ChannelBinding::Require, "the authority verified");
    for (word, binding) in [("disable", ChannelBinding::Disable), ("prefer", ChannelBinding::Prefer), ("require", ChannelBinding::Require)]
    {
        let named = resolved(&format!("channel_binding={word}"));
        assert_eq!(named.channel_binding, Some(binding));
        assert_eq!(named.binding_for((true, true)), binding, "{word} named, over verified TLS");
        assert_eq!(named.binding_for((false, false)), binding, "{word} named, unbound");
    }
}

/// Verifies: [EXTENSION] RULES.md D3610, D202. The setting `range` names
/// the range of a cluster the session is of, from a URI's query, the
/// program or TURBOREL_RANGE, the program's over the environment's; none
/// named is none, and one that is no whole number from 1 is refused with
/// SQLSTATE 08001.
#[test]
fn the_setting_range_names_the_range_of_a_cluster() {
    let resolved = |uri: &str, variables: &[(&str, &str)]| Settings::resolve_in(&Options::from_uri(uri).unwrap(), environment(variables));
    assert_eq!(resolved("turborel://ann@h/?range=2", &[]).unwrap().range, Some(2));
    assert_eq!(resolved("turborel://ann@h", &[("TURBOREL_RANGE", "3")]).unwrap().range, Some(3));
    assert_eq!(resolved("turborel://ann@h?range=2", &[("TURBOREL_RANGE", "3")]).unwrap().range, Some(2), "the URI's first");
    assert_eq!(resolved("turborel://ann@h", &[]).unwrap().range, None);
    for wrong in ["0", "x", "-1"] {
        assert_eq!(resolved(&format!("turborel://ann@h?range={wrong}"), &[]).unwrap_err().sqlstate, "08001", "{wrong}");
    }
}
