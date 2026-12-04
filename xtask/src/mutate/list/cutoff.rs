//! The mutations of a user's certificate cutoff (RULES.md R-TEST-9, D3020
//! to D3024). Of the comparison, a certificate issued at the cutoff taken
//! as before it, and one unread taken while there is a cutoff. Of the
//! mechanism, the cutoff not asked. Of the log and the image, a cutoff
//! replayed as kept, a dropped user's cutoff left behind and an image's
//! cutoffs left unread. Of the statement, CURRENT_TIMESTAMP read as the
//! epoch, a timestamp string's zone ignored, and REFUSE NO CERTIFICATES
//! read as no change. Of the wire, the refusal told as SQLSTATE 28000.
//! Of the user's record that also gives what follows its verifier
//! (D2793), the cutoff's flags refused and the cutoff written unflagged.

use super::{Mutation, Package};

/// The file of the cutoff.
const CUTOFF: &str = "src/db/users/cutoff.rs";
/// The test of the cutoff set and taken away by SQL.
const REFUSED: &str = "users::cutoff::a_cutoff_refuses_the_certificates_issued_before_it";
/// The test of the cutoff kept across a crash and a checkpoint.
const KEPT: &str = "users::cutoff::a_cutoff_survives_a_crash_and_a_checkpoint";
/// The server's test of the cutoff over the wire.
const WIRE: &str = "certificate_cutoff::a_certificate_issued_before_the_cutoff_is_refused_at_sign_in";
/// The server's test of the cutoff on every replica.
const REPLICAS: &str = "cutoff_replicated::every_replica_refuses_certificates_issued_before_the_cutoff";
/// The test of an owner's record and its cutoff through the log.
const OWNER: &str = "users::logged::an_owner_with_a_cutoff_round_trips_through_the_log";
/// The file of what a user's record gives it.
const MADE: &str = "src/db/users/made.rs";
/// The unit test of a user's record's flags.
const FLAGS: &str = "log::record::tests::a_users_record_says_in_its_flags_what_it_does_to_the_cutoff";
/// The unit test of the comparison.
const IN_TIME: &str = "db::users::cutoff::tests::a_certificate_is_in_time_from_its_users_cutoff";

/// The mutations of a user's certificate cutoff.
pub const CUTOFFS: [Mutation; 12] = [
    Mutation {
        name: "cutoff-at-is-before",
        package: Package::Core,
        breaks: "a certificate issued at its user's cutoff exactly is refused as issued before it",
        file: CUTOFF,
        original: "seconds.saturating_mul(MICROS_PER_SECOND) >= cutoff)",
        replacement: "seconds.saturating_mul(MICROS_PER_SECOND) > cutoff)",
        integration: &[REFUSED],
        unit: &[IN_TIME],
    },
    Mutation {
        name: "cutoff-unread-taken",
        package: Package::Core,
        breaks: "a certificate whose notBefore is unread signs in a user that keeps a cutoff",
        file: CUTOFF,
        original: "issued.is_some_and(|seconds|",
        replacement: "issued.is_none_or(|seconds|",
        integration: &[REFUSED],
        unit: &[IN_TIME],
    },
    Mutation {
        name: "cutoff-not-asked",
        package: Package::Server,
        breaks: "the mechanism certificate signs a user in whatever its cutoff",
        file: "server/src/certificate.rs",
        original: "if !self.db.certificate_issued_in_time(&self.user, self.issued).unwrap_or(false) {",
        replacement: "if false && !self.db.certificate_issued_in_time(&self.user, self.issued).unwrap_or(false) {",
        integration: &[WIRE, REPLICAS],
        unit: &["certificate::tests::a_certificate_issued_before_its_users_cutoff_is_refused"],
    },
    Mutation {
        name: "cutoff-replayed-kept",
        package: Package::Core,
        breaks: "a user's record replayed from the log leaves its cutoff as it was",
        file: MADE,
        original: "        self.replay_cutoff(name, made.cutoff);\n",
        replacement: "",
        integration: &[KEPT, REPLICAS],
        unit: &[],
    },
    Mutation {
        name: "cutoff-kept-when-dropped",
        package: Package::Core,
        breaks: "a user dropped keeps its cutoff, which a user made again of its name takes",
        file: "src/db/users.rs",
        original: "            self.replay_cutoff(name, CutoffChange::Taken);\n",
        replacement: "",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "cutoff-image-unread",
        package: Package::Core,
        breaks: "the cutoffs an image keeps at its end are not read",
        file: "src/db/image.rs",
        original: "snapshot.cutoffs = crate::db::users::cutoffs(&mut r)?;",
        replacement: "drop(crate::db::users::cutoffs(&mut r)?);",
        integration: &[KEPT],
        unit: &["db::image::tests::an_image_keeps_how_users_sign_in_and_their_default_roles_at_its_end"],
    },
    Mutation {
        name: "cutoff-now-is-epoch",
        package: Package::Core,
        breaks: "CURRENT_TIMESTAMP as a cutoff is read as the epoch, not the clock's instant",
        file: CUTOFF,
        original: "Some(CutoffTime::Now) => Some(self.db.snapshot()?.clock.now()),",
        replacement: "Some(CutoffTime::Now) => Some(0),",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "cutoff-zone-ignored",
        package: Package::Core,
        breaks: "a timestamp string's time zone is ignored, so it is read as UTC",
        file: "src/db/backup/statements.rs",
        original: "let zone = i64::from(written.zone.unwrap_or(0)).saturating_mul(MICROS_PER_MINUTE);",
        replacement: "let zone = 0_i64.saturating_mul(MICROS_PER_MINUTE);",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "cutoff-none-kept",
        package: Package::Core,
        breaks: "REFUSE NO CERTIFICATES leaves the user's cutoff as it was",
        file: CUTOFF,
        original: "let change = cutoff.map_or(CutoffChange::Taken, CutoffChange::Set);",
        replacement: "let change = cutoff.map_or(CutoffChange::Kept, CutoffChange::Set);",
        integration: &[REFUSED, KEPT],
        unit: &[],
    },
    Mutation {
        name: "cutoff-told-as-28000",
        package: Package::Server,
        breaks: "a certificate refused by its user's cutoff is told SQLSTATE 28000, as any refusal",
        file: "server/src/native.rs",
        original: "Step::Superseded(why) => Some(refused(why).with_state(SqlState::CERTIFICATE_BEFORE_CUTOFF)),",
        replacement: "Step::Superseded(why) => Some(refused(why)),",
        integration: &[WIRE],
        unit: &[],
    },
    Mutation {
        name: "cutoff-flags-refused",
        package: Package::Core,
        breaks: "a user's record that sets or takes away a cutoff is refused as corrupt, its flags unknown",
        file: MADE,
        original: "if flags & !(VERIFIER | OWNS | LIMITS | SIGN_IN | ROLE | CutoffChange::FLAGS) != 0 ||",
        replacement: "if flags & !(VERIFIER | OWNS | LIMITS | SIGN_IN | ROLE) != 0 ||",
        integration: &[OWNER],
        unit: &[FLAGS],
    },
    Mutation {
        name: "cutoff-written-unflagged",
        package: Package::Core,
        breaks: "a user's record writes its cutoff without the flag that says it follows, so it reads as kept",
        file: MADE,
        original: ".fold(made.cutoff.flag(), |all, (_, bit)| all | bit)",
        replacement: ".fold(0, |all, (_, bit)| all | bit)",
        integration: &[OWNER],
        unit: &["log::record::tests::every_kind_of_record_reads_back_as_written"],
    },
];
