//! MC/DC of the checks that keep a part to what a member evaluates alone
//! (RULES.md D1509, R-TEST-1): a function goes as the one of its name it
//! is or was typed from, a collation as one built in and held, and a
//! structured value as its attributes and its key.

use std::sync::Arc;

use super::{Plain, database, projected};
use crate::exec::Db;
use crate::logical::Expr;
use crate::spread::fragment::encode;
use crate::value::collation::{Collation, CollationRef, Pad};
use crate::value::lob::{Lob, LobKind};
use crate::value::types::Structured;
use crate::value::types::structured::UdtName;
use crate::value::{CharUnits, DataType, Value};

/// A collation of a name no built-in one has, ordering by the text.
struct Mine;

impl Collation for Mine {
    fn name(&self) -> &'static str {
        "MINE"
    }
    fn version(&self) -> &'static str {
        "1"
    }
    fn sort_key(&self, text: &str, _: Pad, out: &mut Vec<u8>) {
        out.extend_from_slice(text.as_bytes());
    }
    fn fold(&self, c: char) -> Option<char> {
        Some(c)
    }
    fn weighs(&self, _: char) -> bool {
        true
    }
}

/// Whether a projection of `e` goes to a member, in `st`.
fn goes(st: &Db, e: Expr) -> bool {
    encode(&projected(vec![e]), st, &[]).is_some()
}

/// Verifies: [DESIGN] RULES.md D1509 (MC/DC). A function goes if it is
/// the registry's of its name, or was typed from it to the types it was
/// given. UPPER itself goes, as the same function (same, not typed). UPPER
/// typed to VARCHAR(10) goes, as typed (typed, not the same). A function
/// of the name the registry does not hold, and not typed from it, stays home
/// (neither). So each condition alone decides.
#[test]
fn a_function_goes_as_the_registrys_or_as_typed_from_it() {
    let (db, a) = database();
    let st = Db::from(db.snapshot().unwrap());
    let upper = st.functions.scalar("UPPER").unwrap();
    let call = |f: crate::functions::ScalarRef| Expr::Call(f, vec![Expr::Column(2)]);
    assert!(goes(&st, call(upper.clone())), "the same, not typed");
    let varying = DataType::Varying { length: 10, units: CharUnits::Characters };
    let typed = upper.0.typed(std::slice::from_ref(&varying)).unwrap();
    assert!(!Arc::ptr_eq(&typed.0, &upper.0) && typed.0.typed_by() == Some(vec![varying]), "a typed one is another");
    assert!(goes(&st, call(typed)), "typed, not the same");
    let elsewhere = crate::functions::ScalarRef(Arc::new(Plain { name: "UPPER", deterministic: true }));
    assert!(!goes(&st, call(elsewhere)), "neither the same nor typed");
    drop(a);
}

/// Verifies: [DESIGN] RULES.md D1509 (MC/DC). A collation goes if the
/// database holds it and it is built in. UCS_BASIC as held goes (held,
/// built in). UCS_BASIC made anew stays home (built in, not held). MINE,
/// held by the database but no built-in one, stays home (held, not built
/// in). So each condition alone decides.
#[test]
fn a_collation_goes_as_one_held_and_built_in() {
    let (db, a) = database();
    let mut own = (*db.snapshot().unwrap()).clone();
    let mine: Arc<dyn Collation> = Arc::new(Mine);
    own.collations.insert("MINE".to_owned(), Arc::clone(&mine));
    let st = Db::of(&Arc::new(own));
    let held = st.collations.get("UCS_BASIC").cloned().unwrap();
    let key = |collation: Arc<dyn Collation>| Expr::SortKey(Box::new(Expr::Column(2)), CollationRef { collation, pad: Pad::Space });
    assert!(goes(&st, key(held)), "held and built in");
    let anew: Arc<dyn Collation> = crate::value::collation::builtin().into_iter().find(|c| c.name() == "UCS_BASIC").unwrap();
    assert!(!goes(&st, key(anew)), "built in, not held");
    assert!(!goes(&st, key(mine)), "held, not built in");
    drop(a);
}

/// Verifies: [DESIGN] RULES.md D1509 (MC/DC). A structured value goes if
/// its attributes go and its key, if it has one, goes. Attributes and key
/// of values held whole go. A large object held elsewhere among the
/// attributes keeps it home with the key good, and one as the key keeps it
/// home with the attributes good. So each condition alone decides.
#[test]
fn a_structured_value_goes_as_its_attributes_and_key() {
    let (db, a) = database();
    let st = Db::from(db.snapshot().unwrap());
    let elsewhere = || Value::Lob(Lob::of_reference(LobKind::Binary, 3, (10, 10)));
    let of = Arc::new(UdtName { schema: "A".into(), name: "P".into() });
    let value = |attributes: Vec<Value>, key: Option<Value>| {
        Expr::Const(Value::Structured(Arc::new(Structured { of: of.clone(), attributes: Arc::<[Value]>::from(attributes), key })))
    };
    assert!(goes(&st, value(vec![Value::Null], Some(Value::Bool(true)))), "both go");
    assert!(!goes(&st, value(vec![elsewhere()], Some(Value::Bool(true)))), "the attributes keep it home");
    assert!(!goes(&st, value(vec![Value::Null], Some(elsewhere()))), "the key keeps it home");
    drop(a);
}
