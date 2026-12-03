//! \[DESIGN\] The names of TLS's versions and key exchange groups, as a
//! server's settings and a client's connection settings write them
//! (RULES.md D2756 to D2758). Both ends name them alike, so they are kept
//! here, below both and without rustls, and each end maps them to rustls's
//! own.
//!
//! A version is the least a connection takes, TLS 1.2 or TLS 1.3 [RFC
//! 8446]. A group is one TLS 1.3 agrees its keys by [RFC 8446 §4.2.7],
//! named as the IANA registry of TLS's supported groups names it, upper
//! case. Three are hybrids of an elliptic curve and ML-KEM, two are ML-KEM
//! alone (FIPS 203), and three are elliptic curves alone. The groups of
//! ML-KEM serve TLS 1.3 alone.

/// \[DESIGN\] The name of TLS 1.2 [RFC 5246].
pub const TLS_1_2: &str = "1.2";
/// \[DESIGN\] The name of TLS 1.3 [RFC 8446].
pub const TLS_1_3: &str = "1.3";
/// \[DESIGN\] The versions a connection may take at least, oldest first.
pub const LEAST_VERSIONS: &[&str] = &[TLS_1_2, TLS_1_3];

/// \[DESIGN\] The least version of TLS a connection takes (RULES.md D2756).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeastVersion {
    /// TLS 1.2 and TLS 1.3.
    Tls12,
    /// TLS 1.3 alone, the default, as the newest needs no older one.
    #[default]
    Tls13,
}

impl LeastVersion {
    /// The version `text` names, `TLS_1_2` or `TLS_1_3`, its ends trimmed,
    /// or none.
    pub fn parse(text: &str) -> Option<LeastVersion> {
        match text.trim() {
            TLS_1_2 => Some(LeastVersion::Tls12),
            TLS_1_3 => Some(LeastVersion::Tls13),
            _ => None,
        }
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            LeastVersion::Tls12 => TLS_1_2,
            LeastVersion::Tls13 => TLS_1_3,
        }
    }
}

/// \[DESIGN\] X25519 with ML-KEM-768, a hybrid.
pub const X25519MLKEM768: &str = "X25519MLKEM768";
/// \[DESIGN\] P-256 with ML-KEM-768, a hybrid.
pub const SECP256R1MLKEM768: &str = "SECP256R1MLKEM768";
/// \[DESIGN\] ML-KEM-768 alone.
pub const MLKEM768: &str = "MLKEM768";
/// \[DESIGN\] ML-KEM-1024 alone, the one CNSA 2.0 names.
pub const MLKEM1024: &str = "MLKEM1024";
/// \[DESIGN\] X25519 [RFC 8446 §4.2.7].
pub const X25519: &str = "X25519";
/// \[DESIGN\] P-256 [RFC 8446 §4.2.7].
pub const SECP256R1: &str = "SECP256R1";
/// \[DESIGN\] P-384 [RFC 8446 §4.2.7].
pub const SECP384R1: &str = "SECP384R1";

/// \[DESIGN\] A key exchange group TLS may agree its keys by (RULES.md
/// D2757).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// `X25519MLKEM768`.
    X25519Mlkem768,
    /// `SECP256R1MLKEM768`.
    Secp256r1Mlkem768,
    /// `MLKEM768`.
    Mlkem768,
    /// `MLKEM1024`.
    Mlkem1024,
    /// `X25519`.
    X25519,
    /// `SECP256R1`.
    Secp256r1,
    /// `SECP384R1`.
    Secp384r1,
}

/// \[DESIGN\] Every group, by its name, as a setting of words takes them.
pub const GROUP_NAMES: &[&str] = &[X25519MLKEM768, SECP256R1MLKEM768, MLKEM768, MLKEM1024, X25519, SECP256R1, SECP384R1];

/// \[DESIGN\] The groups offered unless told otherwise, in order. They are
/// rustls's own with its feature `prefer-post-quantum`, the hybrid of
/// X25519 and ML-KEM-768 first, then the curves alone for a peer without
/// it, as a test of each end holds them to rustls's (RULES.md D2757).
pub const DEFAULT_GROUPS: [Group; 4] = [Group::X25519Mlkem768, Group::X25519, Group::Secp256r1, Group::Secp384r1];

impl Group {
    /// Every group, in the order of `GROUP_NAMES`.
    pub const ALL: [Group; 7] = [
        Group::X25519Mlkem768,
        Group::Secp256r1Mlkem768,
        Group::Mlkem768,
        Group::Mlkem1024,
        Group::X25519,
        Group::Secp256r1,
        Group::Secp384r1,
    ];

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Group::X25519Mlkem768 => X25519MLKEM768,
            Group::Secp256r1Mlkem768 => SECP256R1MLKEM768,
            Group::Mlkem768 => MLKEM768,
            Group::Mlkem1024 => MLKEM1024,
            Group::X25519 => X25519,
            Group::Secp256r1 => SECP256R1,
            Group::Secp384r1 => SECP384R1,
        }
    }

    /// The group `name` names, whatever its case, its ends trimmed, or none.
    pub fn named(name: &str) -> Option<Group> {
        let name = name.trim();
        Group::ALL.into_iter().find(|g| g.name().eq_ignore_ascii_case(name))
    }
}

/// `groups` by their names, joined by commas, as a setting holds them.
pub fn group_list(groups: &[Group]) -> String {
    groups.iter().map(|g| g.name()).collect::<Vec<_>>().join(",")
}

/// The groups `text` names, by commas, in its order.
///
/// # Errors
///
/// Why it names none, if it names none, a name of no group, or a group
/// twice.
pub fn groups(text: &str) -> Result<Vec<Group>, String> {
    let mut found: Vec<Group> = Vec::new();
    for name in text.split(',') {
        let group =
            Group::named(name).ok_or_else(|| format!("{:?} is no key exchange group: one of {}", name.trim(), GROUP_NAMES.join(", ")))?;
        if found.contains(&group) {
            return Err(format!("{} is named twice", group.name()));
        }
        found.push(group);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2756, D2757. A least version is 1.2 or
    /// 1.3, 1.3 by default. Groups are named in any case, by commas, kept
    /// in their order. A list of none, of an unknown name or of a group
    /// twice is refused, saying why. Each name is its group's, and the
    /// default order lists the hybrid of X25519 and ML-KEM-768 first.
    #[test]
    fn versions_and_groups_are_read_by_their_names() {
        assert_eq!((LeastVersion::parse(" 1.2"), LeastVersion::parse("1.3")), (Some(LeastVersion::Tls12), Some(LeastVersion::Tls13)));
        assert_eq!((LeastVersion::parse("1.1"), LeastVersion::default().name()), (None, TLS_1_3));
        assert_eq!(groups(" mlkem1024 ,X25519"), Ok(vec![Group::Mlkem1024, Group::X25519]));
        assert_eq!(
            groups("").unwrap_err(),
            "\"\" is no key exchange group: one of X25519MLKEM768, SECP256R1MLKEM768, MLKEM768, MLKEM1024, X25519, SECP256R1, SECP384R1"
        );
        assert!(groups("X448").unwrap_err().starts_with("\"X448\" is no key exchange group"));
        assert_eq!(groups("X25519,x25519").unwrap_err(), "X25519 is named twice");
        assert!(Group::ALL.iter().zip(GROUP_NAMES).all(|(g, n)| g.name() == *n && Group::named(n) == Some(*g)));
        assert_eq!(group_list(&DEFAULT_GROUPS), "X25519MLKEM768,X25519,SECP256R1,SECP384R1");
    }
}
