//! \[EXTENSION\] A client's asks of followers (RULES.md D3740 to D3742).
//! A follower tells the group's primary where it takes a part's links,
//! and learns how long ago the writer was heard. The writer learns the
//! followers heard lately, its asking telling that it is alive. Each is
//! asked of the primary, as it alone notes them.

use std::time::Duration;

use turborel::error::Result;
use turborel_replication::service::{Answer, Request};

use super::{LogClient, unexpected};

impl LogClient {
    /// \[EXTENSION\] Tells the primary that the follower `holder` takes a
    /// part's links at `address`, and gives how long ago the writer of the
    /// claim in force was heard, as the primary knows (RULES.md D3740,
    /// D3742).
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn follow(&self, holder: u64, address: &str) -> Result<Duration> {
        let answer = self.ask(&Request::Follow { group: self.group(), holder, address: address.to_owned() }, true)?;
        let Answer::Heard(ms) = answer else { return Err(unexpected("a follow", &answer)) };
        Ok(Duration::from_millis(ms))
    }

    /// \[EXTENSION\] The addresses of the followers the primary heard
    /// lately, asked as the writer `nonce`, which tells the primary that
    /// the writer is alive (RULES.md D3741, D3742).
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -919 if the claim in force is another writer's.
    pub fn followers(&self, nonce: u64) -> Result<Vec<String>> {
        let answer = self.ask(&Request::Followers { group: self.group(), nonce }, true)?;
        let Answer::Names(addresses) = answer else { return Err(unexpected("the followers", &answer)) };
        Ok(addresses)
    }
}
