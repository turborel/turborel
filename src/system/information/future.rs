//! \[EXTENSION\] RULES.md D3038 The view of the Information Schema of the
//! privileges on schemas' future objects, FUTURE_PRIVILEGES. It reads
//! DEFINITION_SCHEMA.FUTURE_PRIVILEGES (`definition/future.rs`) as
//! USAGE_PRIVILEGES reads its table [ISO/IEC 9075:1992 §21.2.12], so it
//! shows the rows of which an enabled authorization identifier, or PUBLIC,
//! is the grantee, or an enabled one the grantor, with the schemas each
//! is of (RULES.md D3253).

use super::SystemView;

/// The view.
pub(super) const VIEWS: &[SystemView] = &[SystemView {
    name: "FUTURE_PRIVILEGES",
    query: r"SELECT
       GRANTOR, GRANTEE, OBJECT_CATALOG, OBJECT_SCHEMA, SCHEMA_SCOPE,
         SCHEMA_OWNER, OBJECT_TYPE, PRIVILEGE_TYPE, IS_GRANTABLE
     FROM DEFINITION_SCHEMA.FUTURE_PRIVILEGES
         WHERE ( GRANTEE IN ( 'PUBLIC', CURRENT_USER )
              OR GRANTEE IN ( SELECT ROLE_NAME FROM ENABLED_ROLES )
              OR GRANTOR = CURRENT_USER
              OR GRANTOR IN ( SELECT ROLE_NAME FROM ENABLED_ROLES ) )
         AND OBJECT_CATALOG
           = ( SELECT CATALOG_NAME FROM INFORMATION_SCHEMA_CATALOG_NAME )",
}];
