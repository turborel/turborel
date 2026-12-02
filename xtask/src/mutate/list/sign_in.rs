//! The mutations of how a user signs in (RULES.md R-TEST-9, D2730 to
//! D2736). Of the log and the image, a way replayed as none and an image's
//! ways left unread. Of the default, a user with no verifier taken as one
//! of passwords. Of the mechanisms, a certificate taken for any user, and
//! the mechanisms of passwords given a certificate user's verifier. Of the
//! statements, OR CERTIFICATE ignored, a certificate user keeping the
//! verifier given, SIGN IN BY CERTIFICATE keeping the password, SIGN IN BY
//! PASSWORD keeping an empty one, and a password given a certificate user.

use super::{Mutation, Package};

/// The file of how a user signs in.
const SIGN_IN: &str = "src/db/users/sign_in.rs";
/// The test of CREATE USER's ways.
const CREATED: &str = "users::sign_in::create_user_names_how_its_user_signs_in";
/// The test of SIGN IN BY's rules.
const CHANGED: &str = "users::sign_in::sign_in_by_changes_how_a_user_signs_in_by_its_rules";
/// The test of the ways kept across a crash and a checkpoint.
const KEPT: &str = "users::sign_in::how_users_sign_in_survives_a_crash_and_a_checkpoint";
/// The server's test of each mechanism over the wire.
const WIRE: &str = "sign_in::each_user_signs_in_only_by_its_own_mechanisms";

/// The mutations of how a user signs in.
pub const SIGN_INS: [Mutation; 10] = [
    Mutation {
        name: "sign-in-replayed-none",
        package: Package::Core,
        breaks: "how a user signs in is replayed from the log as nothing kept",
        file: "src/db/recovery.rs",
        original: "Change::UserSignIn { name, sign_in } => st.users.replay_sign_in(name, Some(*sign_in)),",
        replacement: "Change::UserSignIn { name, sign_in: _ } => st.users.replay_sign_in(name, None),",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "sign-in-image-unread",
        package: Package::Core,
        breaks: "the ways an image keeps at its end are not read",
        file: "src/db/image.rs",
        original: "snapshot.sign_ins = crate::db::users::sign_ins(&mut r)?;",
        replacement: "drop(crate::db::users::sign_ins(&mut r)?);",
        integration: &[KEPT],
        unit: &["db::image::tests::an_image_keeps_how_users_sign_in_and_their_default_roles_at_its_end"],
    },
    Mutation {
        name: "sign-in-default-password",
        package: Package::Core,
        breaks: "a user nothing says of, with no verifier, signs in by password",
        file: SIGN_IN,
        original: "if verifier.is_empty() { SignIn::Certificate } else { SignIn::Password }",
        replacement: "if verifier.is_empty() { SignIn::Password } else { SignIn::Password }",
        integration: &[KEPT],
        unit: &["db::users::sign_in::tests::ways_of_signing_in_are_kept_and_defaulted"],
    },
    Mutation {
        name: "sign-in-certificate-any-user",
        package: Package::Server,
        breaks: "a certificate signs in any user it names, one of passwords alone among them",
        file: "server/src/certificate.rs",
        original: "if named && self.db.signs_in_by_certificate(&self.user).unwrap_or(false) {",
        replacement: "if named && self.db.is_user(&self.user).unwrap_or(false) {",
        integration: &[WIRE],
        unit: &["certificate::tests::a_certificate_names_its_user"],
    },
    Mutation {
        name: "sign-in-verifier-of-any-way",
        package: Package::Core,
        breaks: "a mechanism of passwords is given the verifier of a user that signs in by certificate alone",
        file: SIGN_IN,
        original: "let by_password = self.sign_in_of(name).is_some_and(SignIn::by_password);",
        replacement: "let by_password = self.sign_in_of(name).is_some();",
        integration: &[],
        unit: &["db::users::sign_in::tests::only_users_of_passwords_have_a_verifier_to_check"],
    },
    Mutation {
        name: "sign-in-or-certificate-ignored",
        package: Package::Core,
        breaks: "OR CERTIFICATE is read but not taken",
        file: "src/parser/users.rs",
        original: "            return Err(self.syntax(\"expected CERTIFICATE\"));\n        }\n        Ok(true)",
        replacement: "            return Err(self.syntax(\"expected CERTIFICATE\"));\n        }\n        Ok(false)",
        integration: &[CREATED, CHANGED],
        unit: &[],
    },
    Mutation {
        name: "sign-in-certificate-keeps-given",
        package: Package::Core,
        breaks: "a user made to sign in by certificate keeps the verifier given",
        file: SIGN_IN,
        original: "let kept = if sign_in.by_password() { verifier } else { &[] };",
        replacement: "let kept = verifier;",
        integration: &[CREATED],
        unit: &[],
    },
    Mutation {
        name: "sign-in-certificate-keeps-password",
        package: Package::Core,
        breaks: "SIGN IN BY CERTIFICATE leaves the user's password kept",
        file: SIGN_IN,
        original: "(false, _) => Some(&[][..]),",
        replacement: "(false, _) => None,",
        integration: &[CHANGED],
        unit: &[],
    },
    Mutation {
        name: "sign-in-password-without-verifier",
        package: Package::Core,
        breaks: "SIGN IN BY PASSWORD without a literal is taken of a password user with no verifier",
        file: SIGN_IN,
        original: "if kept.is_none() && !(was.by_password() && has) {",
        replacement: "if kept.is_none() && !was.by_password() {",
        integration: &[CHANGED],
        unit: &[],
    },
    Mutation {
        name: "sign-in-password-to-certificate-user",
        package: Package::Core,
        breaks: "ALTER USER ... PASSWORD gives a password to a user that signs in by certificate alone",
        file: SIGN_IN,
        original: "if self.users.sign_in_of(name) == Some(SignIn::Certificate) {",
        replacement: "if false && self.users.sign_in_of(name) == Some(SignIn::Certificate) {",
        integration: &[CHANGED],
        unit: &[],
    },
];
