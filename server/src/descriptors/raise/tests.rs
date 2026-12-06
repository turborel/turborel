//! Unit tests of the limits of open files a server tries and takes
//! (RULES.md R-TEST-1, D3708).

use std::io;

use turborel::value::Decimal;

use super::*;

/// A shell's limits, a soft limit of 1024 under a hard one of 1048576.
const SHELL: OpenFiles = OpenFiles { soft: Bound::Finite(1024), hard: Bound::Finite(1_048_576) };
/// macOS's, a soft limit of 256 under no hard limit, held to 24576.
const MAC: OpenFiles = OpenFiles { soft: Bound::Finite(256), hard: Bound::Unlimited };
/// macOS's `kern.maxfilesperproc` of `MAC`.
const MAC_MOST: u64 = 24_576;

/// The limits of `soft` and `hard`, finite.
fn finite(soft: u64, hard: u64) -> OpenFiles {
    OpenFiles { soft: Bound::Finite(soft), hard: Bound::Finite(hard) }
}

/// A refusal of the system's, as without privilege.
fn denied() -> io::Error {
    io::Error::from(io::ErrorKind::PermissionDenied)
}

/// Verifies: [DESIGN] RULES.md D3708. HARD raises the soft limit to the
/// hard one, on macOS to `kern.maxfilesperproc` under no hard limit, and
/// sets nothing where they are equal. UNLIMITED asks for no limit, then
/// the hard one. A number at most the hard limit is set, lower or higher
/// than now. One past it raises the hard limit too, then falls to the hard
/// one, and on macOS one past the bound falls to the bound. KEEP sets
/// nothing.
#[test]
fn each_value_tries_what_it_asks_then_the_nearest() {
    let hard = finite(1_048_576, 1_048_576);
    assert_eq!(tries(Asked::Hard, SHELL, None), [hard]);
    assert_eq!(tries(Asked::Hard, hard, None), [], "equal already");
    let mac_hard = OpenFiles { soft: Bound::Finite(MAC_MOST), hard: Bound::Unlimited };
    assert_eq!(tries(Asked::Hard, MAC, Some(MAC_MOST)), [mac_hard]);
    let unlimited = OpenFiles { soft: Bound::Unlimited, hard: Bound::Unlimited };
    assert_eq!(tries(Asked::Unlimited, SHELL, None), [unlimited, hard]);
    assert_eq!(tries(Asked::Unlimited, MAC, Some(MAC_MOST)), [unlimited, mac_hard]);
    assert_eq!(tries(Asked::Fixed(500), SHELL, None), [finite(500, 1_048_576)], "lower");
    assert_eq!(tries(Asked::Fixed(65_536), SHELL, None), [finite(65_536, 1_048_576)], "higher");
    assert_eq!(tries(Asked::Fixed(2_000_000), SHELL, None), [finite(2_000_000, 2_000_000), hard], "past the hard limit");
    let past_most = OpenFiles { soft: Bound::Finite(30_000), hard: Bound::Unlimited };
    assert_eq!(tries(Asked::Fixed(30_000), MAC, Some(MAC_MOST)), [past_most, mac_hard], "past macOS's bound");
    assert_eq!(tries(Asked::Fixed(1024), SHELL, None), [], "as it is");
    assert_eq!(tries(Asked::Keep, SHELL, None), []);
}

/// Verifies: [DESIGN] RULES.md D3708. The first limit the system takes is
/// held. One refused before it is told as why what was asked was not
/// taken, and if every one is refused the limit stays as it was, told so.
/// One taken at once tells nothing refused.
#[test]
fn what_the_system_refuses_is_told_and_the_nearest_taken() {
    let refuse_unlimited = |l: OpenFiles| if l.soft == Bound::Unlimited { Err(denied()) } else { Ok(()) };
    let (held, refused) = taken(Asked::Unlimited, (SHELL, None), refuse_unlimited);
    assert_eq!(held, finite(1_048_576, 1_048_576));
    assert!(refused.as_deref().is_some_and(|why| why.starts_with("the system refused UNLIMITED")), "{refused:?}");
    let (kept, all_refused) = taken(Asked::Fixed(2_000_000), (SHELL, None), |_| Err(denied()));
    assert_eq!(kept, SHELL, "as it was");
    assert!(all_refused.as_deref().is_some_and(|why| why.starts_with("the system refused 2000000")), "{all_refused:?}");
    let mut set = Vec::new();
    let (raised, none_refused) = taken(Asked::Hard, (SHELL, None), |l| {
        set.push(l);
        Ok(())
    });
    assert_eq!((raised, none_refused, set), (finite(1_048_576, 1_048_576), None, vec![finite(1_048_576, 1_048_576)]));
}

/// Verifies: [DESIGN] RULES.md D3708. The setting's values ask as their
/// words and numbers say, and one that is none of its, as of a database
/// it was never declared on, asks its default, HARD. It takes its words in
/// any case, a number from its least, and refuses one below.
#[test]
fn the_setting_asks_as_its_value_says() {
    assert_eq!(Asked::of(&Value::Char(KEEP.into())), Asked::Keep);
    assert_eq!(Asked::of(&Value::Char(UNLIMITED.into())), Asked::Unlimited);
    assert_eq!(Asked::of(&Value::Char(HARD.into())), Asked::Hard);
    assert_eq!(Asked::of(&Value::Exact(Decimal::new(4096, 0))), Asked::Fixed(4096));
    assert_eq!(Asked::of(&Value::Null), Asked::Hard);
    let db = Database::new();
    db.declare_setting(definition(100)).unwrap();
    assert!(matches!(db.setting(OPEN_FILES_LIMIT).unwrap(), Value::Char(w) if w.as_str() == HARD), "the default");
    db.set_setting(OPEN_FILES_LIMIT, &Value::Char("unlimited".into())).unwrap();
    assert_eq!(Asked::of(&db.setting(OPEN_FILES_LIMIT).unwrap()), Asked::Unlimited);
    db.set_setting(OPEN_FILES_LIMIT, &Value::Exact(Decimal::new(100, 0))).unwrap();
    assert_eq!(Asked::of(&db.setting(OPEN_FILES_LIMIT).unwrap()), Asked::Fixed(100));
    assert!(db.set_setting(OPEN_FILES_LIMIT, &Value::Exact(Decimal::new(99, 0))).is_err(), "below its least");
}
