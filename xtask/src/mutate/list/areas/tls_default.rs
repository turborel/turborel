//! The mutations of TLS verified by default (RULES.md R-TEST-9, D3210 to
//! D3215, D3927). A client that names no mode verifies the server fully, a local
//! socket takes no TLS, channel binding is required over verified TLS,
//! a refusal says how to trust the server, the command line follows the
//! library, and `turboreld tls init` makes its files once, the key its
//! owner's alone, for the years `--valid-years` gives.

use super::super::{Mutation, Package};

/// The settings' defaults, tested alone.
const MODE_DEFAULT: &str = "settings::tests::tls_mode_is_verify_full_unless_a_weaker_mode_is_named";
/// The binding a connection takes, tested alone.
const BINDING_DEFAULT: &str = "settings::tests::channel_binding_is_required_over_verified_tls_unless_named";
/// The library's default against servers.
const SERVED_DEFAULT: &str = "client::tls_modes::verify_full_is_the_default";
/// The command line's options of TLS.
const CLI_MODE: &str = "args::the_tls_mode_is_verify_full_unless_named";
/// `tls init` run as a process.
const INIT: &str = "subcommands::tls_init_lets_the_first_connection_verify_the_server";
/// The years the certificates hold, tested alone.
const YEARS: &str = "certificates::tests::the_certificates_hold_for_their_years";
/// The options of `tls init`, tested alone.
const OPTIONS: &str = "certificates::tests::tls_init_takes_names_and_years";

/// Each mechanism taken away, which its test must then fail.
pub const TLS_DEFAULT: [Mutation; 11] = [
    Mutation {
        name: "tls-default-prefer",
        package: Package::Client,
        breaks: "a client that names no tls_mode takes prefer, so plain TCP from a server in the middle",
        file: "client/src/settings/values.rs",
        original: "    Prefer,\n    /// TLS or no connection. The server's certificate is not checked.\n    Require,\n    /// TLS, the server's \
                   certificate signed by an authority trusted, its\n    /// name not checked.\n    VerifyCa,\n    /// TLS, the \
                   server's certificate signed by an authority trusted and\n    /// of the server's name.\n    #[default]\n",
        replacement: "    #[default]\n    Prefer,\n    Require,\n    VerifyCa,\n",
        integration: &[],
        unit: &[MODE_DEFAULT],
    },
    Mutation {
        name: "binding-default-without-tls",
        package: Package::Client,
        breaks: "a binding is required by default where no TLS carries the login",
        file: "client/src/settings.rs",
        original: "        if binds && over_tls && self.tls_mode.verifies() {",
        replacement: "        if binds && self.tls_mode.verifies() {",
        integration: &[],
        unit: &[BINDING_DEFAULT],
    },
    Mutation {
        name: "tls-config-for-sockets",
        package: Package::Server,
        breaks: "settings of a local socket alone need an authority trusted, as TLS is built for them",
        file: "client/src/failover.rs",
        original: "let tls = if hosts.iter().any(|host| matches!(host, Host::Tcp(..))) || self.range.is_some() {",
        replacement: "let tls = if !hosts.is_empty() || self.range.is_some() {",
        integration: &["client::tls_modes::a_local_socket_takes_no_tls_whatever_the_default"],
        unit: &[],
    },
    Mutation {
        name: "tls-certificate-unadvised",
        package: Package::Server,
        breaks: "a certificate that does not verify is refused without saying how to trust it",
        file: "client/src/tls.rs",
        original: "    if matches!(refused, Some(rustls::Error::InvalidCertificate(_))) {",
        replacement: "    if refused.is_none() {",
        integration: &[SERVED_DEFAULT],
        unit: &[],
    },
    Mutation {
        name: "cli-tls-default-plain",
        package: Package::Cli,
        breaks: "the command line takes plain TCP unless a mode is named",
        file: "cli/src/args.rs",
        original: "    let mode = named.mode.or(given).unwrap_or_default();",
        replacement: "    let mode = named.mode.or(given).unwrap_or(TlsMode::Disable);",
        integration: &[CLI_MODE],
        unit: &[],
    },
    Mutation {
        name: "cli-disable-takes-tls-options",
        package: Package::Cli,
        breaks: "options of TLS named with --tls-mode disable are ignored, not refused",
        file: "cli/src/args.rs",
        original: "        if of_tls.contains(&true) {",
        replacement: "        if of_tls.is_empty() {",
        integration: &["args::a_wrong_command_line_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "tls-init-key-shared",
        package: Package::Turboreld,
        breaks: "the server's key tls init writes is readable by others",
        file: "turboreld/src/certificates.rs",
        original: "        written(&key, &made.key, true)?;",
        replacement: "        written(&key, &made.key, false)?;",
        integration: &[INIT],
        unit: &[],
    },
    Mutation {
        name: "tls-init-unchecked",
        package: Package::Turboreld,
        breaks: "tls init run again fails half done, not refused before it begins",
        file: "turboreld/src/certificates.rs",
        original: ".find(|file| file.exists())",
        replacement: ".find(|file| file.is_symlink())",
        integration: &[INIT],
        unit: &[],
    },
    Mutation {
        name: "tls-init-years-ignored",
        package: Package::Turboreld,
        breaks: "the server's certificate holds for the default years whatever --valid-years gives (RULES.md D3927)",
        file: "turboreld/src/certificates.rs",
        original: "    hold(&mut server, today, years)?;",
        replacement: "    hold(&mut server, today, DEFAULT_VALID_YEARS)?;",
        integration: &[],
        unit: &[YEARS],
    },
    Mutation {
        name: "tls-init-no-years",
        package: Package::Turboreld,
        breaks: "tls init takes certificates of no years, which expire as they are made (RULES.md D3927)",
        file: "turboreld/src/certificates.rs",
        original: ".filter(|&n: &u32| n > 0)",
        replacement: ".filter(|&n: &u32| n < u32::MAX)",
        integration: &[INIT],
        unit: &[OPTIONS],
    },
    Mutation {
        name: "tls-init-past-the-calendar",
        package: Package::Turboreld,
        breaks: "a certificate is asked to hold past 9999, which no GeneralizedTime writes (RULES.md D3927)",
        file: "turboreld/src/certificates.rs",
        original: ".filter(|&last| last <= LAST_YEAR)",
        replacement: ".filter(|&last| last <= i32::MAX)",
        integration: &[],
        unit: &[YEARS],
    },
];
