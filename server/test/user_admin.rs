//! USER_ADMIN over the wire (RULES.md D2740 to D2749). A holder signs in by
//! its own password, which the owner's new one leaves as it was, makes a
//! user that signs in by certificate, grants it a role, sees and ends its
//! connection and drops it, all without the owner's password, and is
//! refused the owner and the grant of USER_ADMIN.

use turborel::db::{Database, SignIn, UserLimits};
use turborel_client::connection::{Certificate, Password};
use turborel_client::tls;
use turborel_server::password::Pbkdf2;

use crate::common::{FEW_ITERATIONS, client_certificate, pki, rows, state};
use crate::sign_in::{by_certificate, served};

/// The ID of the connection of `user` the server serves, by its operator.
fn id_of(server: &crate::common::Running, user: &str) -> u64 {
    server.operator.connections().into_iter().find(|(_, u)| u.as_deref() == Some(user)).unwrap().0
}

/// Verifies: [EXTENSION] RULES.md D2742, D2743, D2746, D2747, D2748. The
/// owner changes its own password, and the holder ADM then signs in by its
/// own. ADM makes SVC, a user that signs in by certificate, and grants it
/// CLERK, which SVC's certificate then sets. ADM sees in CONNECTIONS its own
/// connection and SVC's and not the owner's, ends SVC's (SQLSTATE 08006 to
/// SVC) and drops SVC, whose certificate then signs in no more. ADM is
/// refused the owner's connection, the owner's password and the grant of
/// USER_ADMIN, with SQLSTATE 42T01, 42T01 and 0P000, each SQLCODE -104.
#[test]
fn a_holder_manages_a_certificate_user_over_the_wire() {
    let pki = pki("user-admin-wire");
    let db = Database::new();
    let credentials = Pbkdf2::new(FEW_ITERATIONS);
    for (user, password) in [("OWNER", "owner's"), ("ADM", "adm's")] {
        db.create_user_signing_in(user, (credentials.make(password).unwrap().as_bytes(), SignIn::Password), UserLimits::default()).unwrap();
    }
    let setup = db.session("OWNER");
    for sql in ["GRANT USER_ADMIN TO adm", "CREATE ROLE clerk", "GRANT clerk TO adm WITH ADMIN OPTION"] {
        setup.run(sql).unwrap();
    }
    setup.commit().unwrap();
    drop(setup);
    let server = served(&db, &pki);
    let config = tls::trusting(&pki.authority).unwrap();
    let mut owner = tls::connect(server.address, ("localhost", &config), "owner", &mut Password("owner's".into())).unwrap();
    owner.query("ALTER USER owner PASSWORD 'renewed'").unwrap();
    owner.terminate().unwrap();
    let mut owner = tls::connect(server.address, ("localhost", &config), "owner", &mut Password("renewed".into())).unwrap();
    let mut adm = tls::connect(server.address, ("localhost", &config), "adm", &mut Password("adm's".into())).unwrap();
    adm.query("CREATE USER svc CERTIFICATE").unwrap();
    adm.query("GRANT clerk TO svc").unwrap();
    adm.query("COMMIT").unwrap();
    let identity = client_certificate(&pki, "svc");
    let presenting = tls::presenting(&pki.authority, (&identity.chain, &identity.key)).unwrap();
    let mut svc = tls::connect(server.address, ("localhost", &presenting), "svc", &mut Certificate).unwrap();
    svc.query("SET ROLE 'CLERK'").unwrap();
    let seen = rows(&adm.query("SELECT TRIM(USER_NAME) FROM INFORMATION_SCHEMA.CONNECTIONS ORDER BY 1").unwrap());
    adm.query("COMMIT").unwrap();
    assert_eq!(seen, ["ADM", "SVC"], "its own and SVC's, not the owner's");
    let refused = adm.query(&format!("END CONNECTION {}", id_of(&server, "OWNER"))).unwrap_err();
    assert_eq!(state(&refused), ("42T01", -104), "{refused}");
    adm.query(&format!("END CONNECTION {}", id_of(&server, "SVC"))).unwrap();
    assert_eq!(state(&svc.query("VALUES 1").unwrap_err()).0, "08006", "SVC's connection ended");
    adm.query("DROP USER svc").unwrap();
    assert!(by_certificate(&server, &pki, ("svc", "svc")).is_err(), "SVC signs in no more");
    let refused = adm.query("ALTER USER owner PASSWORD 'taken'").unwrap_err();
    assert_eq!(state(&refused), ("42T01", -104), "{refused}");
    let refused = adm.query("GRANT USER_ADMIN TO clerk").unwrap_err();
    assert_eq!(state(&refused), ("0P000", -104), "{refused}");
    adm.query("ROLLBACK").unwrap();
    owner.query("VALUES 1").unwrap();
    adm.terminate().unwrap();
    owner.terminate().unwrap();
    server.stop();
}
