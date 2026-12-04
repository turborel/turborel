//! The identities every kind built in beyond the standard declares, and
//! those of their families.

use std::collections::HashSet;

use super::{Builtin, FamilyIdentity, Identity};
use crate::geometry::support::{Support, support_kind};
use crate::spatial::lr::sql::of_data_type as lr_of;
use crate::value::types::family::{Family, assignable};
use crate::value::types::{ExtensionType, TypeParams};
use crate::value::{DataType, SqlType};

/// Every kind built in beyond the standard.
fn every_kind() -> Vec<&'static dyn SqlType> {
    let spatial = [crate::geometry::kinds(), crate::geometry::support::kinds(), crate::spatial::lr::sql::kinds()];
    let mut all: Vec<&'static dyn SqlType> = spatial.into_iter().flatten().map(|k| **k).collect();
    let more: [&'static dyn SqlType; 5] = [
        crate::vector::VECTOR_KIND,
        *crate::geometry::tin_element_kind(),
        &crate::value::types::uuid::UUID_TYPE,
        &crate::fulltext::types::FULLTEXT_TYPE,
        &crate::fulltext::types::FT_PATTERN_TYPE,
    ];
    all.extend(more);
    all
}

/// The data type of the kind `kind`.
fn typed(kind: &'static &'static dyn SqlType) -> DataType {
    DataType::Extension(ExtensionType { kind, params: TypeParams::default() })
}

/// Verifies: [DESIGN] RULES.md D3083. Each kind built in declares an
/// identity no other kind has, and none is known by its name alone, so no
/// lookup depends on where a static is placed. VECTOR is no spatial kind:
/// no support type, no geometry type and no linear referencing type, and
/// a value of it is assignable to none of theirs. The families are the
/// geometry types' and the two support types' of their own.
#[test]
fn every_kind_built_in_declares_an_identity_of_its_own() {
    let all = every_kind();
    let identities: HashSet<Identity<'_>> = all.iter().map(|k| k.identity()).collect();
    assert_eq!(identities.len(), all.len(), "an identity each");
    assert!(identities.iter().all(|i| matches!(i, Identity::Builtin(_))), "each declared");
    let vector = &crate::vector::VECTOR_KIND;
    assert_eq!(vector.identity(), Identity::Builtin(Builtin::Vector));
    assert_eq!(support_kind(*vector), None);
    assert_eq!(crate::geometry::of_data_type(&typed(vector)), None);
    assert_eq!(lr_of(&typed(vector)), None);
    let st_vector = crate::geometry::support::kind_of(Support::Vector);
    assert_eq!(support_kind(*st_vector), Some(Support::Vector));
    assert_eq!(assignable(&typed(st_vector), &typed(vector)), None, "VECTOR is of no family");
    let families: HashSet<FamilyIdentity> = all.iter().filter_map(|k| k.family()).map(Family::identity).collect();
    let expected = [FamilyIdentity::Geometries, FamilyIdentity::Support(Support::SpatialRefSys), FamilyIdentity::Support(Support::Vector)];
    assert_eq!(families, expected.into_iter().collect::<HashSet<_>>());
}
