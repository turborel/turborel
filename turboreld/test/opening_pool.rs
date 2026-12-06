//! A pool given the server past its built-in budget, sized of the machine's
//! memory as the database opens.

use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::rows;

use crate::program::{config, running};

/// The pool given, 2 GiB, past the built-in budget of 1 GiB.
const POOL: u64 = 2 << 30;

/// Verifies: [DESIGN] RULES.md D3700, D3913. A server given
/// STORAGE.POOL_BYTES past the built-in budget and no budget opens its
/// database, made and opened again, the budget sized of the machine's
/// memory as it opens and the pool held to half of it at most. Regression
/// test (R-TEST-7). The server gave its databases the machine's limit only
/// once the default one was open, so the pool was reserved of the built-in
/// budget and refused (SQLCODE -918).
#[test]
fn a_pool_given_past_the_built_in_budget_opens() {
    let scratch = Scratch::new("server-opening-pool");
    let arguments = vec![
        "--dir".into(),
        scratch.path("db").display().to_string(),
        "--set".into(),
        "SERVER.PORT=0".into(),
        "--set".into(),
        "SERVER.TRUST_LOCAL=ON".into(),
        "--set".into(),
        format!("STORAGE.POOL_BYTES={POOL}"),
    ];
    for opening in ["made", "opened again"] {
        let mut node = config(&arguments);
        if opening == "made" {
            node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
        }
        let (addresses, stop, thread) = running(node);
        let mut client = connection::connect(addresses[0].parse::<std::net::SocketAddr>().unwrap(), "OWNER", &mut Trust).unwrap();
        let shown = rows(&client.query("SELECT MEMORY_BUDGET, POOL_BYTES FROM INFORMATION_SCHEMA.SERVER").unwrap());
        let [budget, pool]: [u64; 2] = shown[0].split(',').map(|n| n.parse().unwrap()).collect::<Vec<_>>().try_into().unwrap();
        assert!(budget > 1 << 30 && pool <= budget.min(POOL << 1) >> 1, "{budget} {pool}");
        client.terminate().unwrap();
        drop(stop);
        thread.join().unwrap().unwrap();
    }
}
