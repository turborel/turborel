//! \[EXTENSION\] How a member makes a connection to another, its TCP
//! connection, its TLS handshake and its hello and offer, each step given
//! the time the round trips measured to that member allow (`net/paced.rs`,
//! RULES.md D1621, D4060). What each attempt measures is kept, a link
//! slow for the ticks told as it is found so (RULES.md D4061).

use std::future::Future;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use turborel::diagnostics::{Event, ReplicaChange};
use turborel_replication::{Capabilities, ReplicaId};

use super::paced::Slow;
use super::{Stream, TcpTransport, hello, host_and_port, sockets, within, write_frame};

impl TcpTransport {
    /// A connection to `member` at `address`, secured if the links are, its
    /// hello named `protocol` written and, if `offering`, its offer, with
    /// the set both have, none if it does not offer (RULES.md D1680). Its
    /// name is resolved now. Its connection, its TLS handshake and the
    /// answer to its offer each have the time of a step (RULES.md D4060).
    pub(super) async fn connect(
        &self,
        (address, member): (&str, ReplicaId),
        (protocol, offering): (&[u8; 8], bool),
    ) -> std::result::Result<(Box<dyn Stream>, Capabilities), String> {
        let began = Instant::now();
        let step = self.links.paced(member, |pace| pace.step(self.retry, self.tick));
        let (host, port) = host_and_port(address).map_err(|e| e.to_string())?;
        let stream = self.stepped((address, member), (began, step), sockets::connected(&self.names, (&host, port), self.tick)).await?;
        let mut stream: Box<dyn Stream> = match &self.security {
            Some(security) => {
                let name = ServerName::try_from(host.clone()).map_err(|e| format!("{address}: {e}"))?;
                let shaking = security.connector().connect(name, stream);
                let failed = |e: std::io::Error| std::io::Error::other(format!("TLS failed: {e}"));
                Box::new(self.stepped((address, member), (began, step), async { shaking.await.map_err(failed) }).await?)
            }
            None => Box::new(stream),
        };
        stream.write_all(&hello::hello(*protocol, self.me)).await.map_err(|e| format!("{address}: {e}"))?;
        if !offering {
            self.made(member, began.elapsed(), None);
            return Ok((stream, Capabilities::NONE));
        }
        let spoken = self.offered(&mut stream, (address, member), (began, step)).await?;
        Ok((stream, spoken))
    }

    /// Writes the offer on `stream`, a connection to `member` at `address`
    /// begun at `began`, and reads its answer for up to `step`, giving the
    /// set both have. The time from the offer to its answer is a round
    /// trip measured (RULES.md D4060).
    async fn offered<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        (address, member): (&str, ReplicaId),
        (began, step): (Instant, Duration),
    ) -> std::result::Result<Capabilities, String> {
        let shaken = began.elapsed();
        write_frame(stream, &self.offer().frame()).await.map_err(|e| format!("{address}: {e}"))?;
        let asked = Instant::now();
        let answered = hello::answered(stream, self.offer(), (member, step)).await;
        let round_trip = asked.elapsed();
        let answered = answered.map_err(|why| format!("{address}: {why}"))?;
        let spoken = answered.map(|(spoken, threads)| {
            self.linked.lock().unwrap_or_else(PoisonError::into_inner).state(member, threads);
            spoken
        });
        // An offer unanswered is of a member of a build before offers only
        // if that member's own connection here made none. Any other may be
        // one not yet listening behind an address that takes connections,
        // which a link speaking nothing would never find again.
        let elder = self.linked.lock().unwrap_or_else(PoisonError::into_inner).elders.contains(&member);
        match (spoken, elder) {
            (Some(spoken), _) => {
                self.made(member, began.elapsed(), Some(round_trip));
                Ok(spoken)
            }
            (None, true) => {
                self.made(member, shaken, None);
                Ok(Capabilities::NONE)
            }
            (None, false) => {
                self.ran_out(member, began);
                Err(format!("{address}: no answer to the offer within {step:?}"))
            }
        }
    }

    /// What `stepping`, a step of a connection to `member` at `address`
    /// begun at `began`, gives within `step`, or why not. One that fails
    /// once its time is out ran out, and is noted (RULES.md D4060).
    async fn stepped<T>(
        &self,
        (address, member): (&str, ReplicaId),
        (began, step): (Instant, Duration),
        stepping: impl Future<Output = std::io::Result<T>>,
    ) -> std::result::Result<T, String> {
        let started = Instant::now();
        let done = within(step, address, stepping).await;
        if done.is_err() && started.elapsed() >= step {
            self.ran_out(member, began);
        }
        done
    }

    /// \[DESIGN\] A link to `member` made after `handshake`, its offer
    /// answered after `round_trip` if it was, noted, and told if it is
    /// slow (RULES.md D4060, D4061).
    fn made(&self, member: ReplicaId, handshake: Duration, round_trip: Option<Duration>) {
        let slow = self.links.paced(member, |pace| pace.made(handshake, round_trip, self.retry));
        self.tell_slow(member, slow);
    }

    /// \[DESIGN\] An attempt to make a link to `member` begun at `began`
    /// ran out, noted, and told if it was not (RULES.md D4060, D4061).
    fn ran_out(&self, member: ReplicaId, began: Instant) {
        let slow = self.links.paced(member, |pace| pace.ran_out(began.elapsed(), self.retry));
        self.tell_slow(member, slow);
    }

    /// \[DESIGN\] Tells that the link to `member` is `slow`, if it is and
    /// the transport serves (RULES.md D4061).
    fn tell_slow(&self, member: ReplicaId, slow: Option<Slow>) {
        let (Some(slow), Some((_, db))) = (slow, self.serving.get()) else { return };
        let (millis, tick_ms) = (millis(slow.took()), millis(self.tick));
        db.tell(&Event::Replica { change: ReplicaChange::SlowLink { member: member.0, measured: slow.measured(), millis, tick_ms } });
    }

    /// \[DESIGN\] Why its links fail to keep up with its ticks, if any is
    /// slow, as a primary's refusal names it (RULES.md D4061).
    pub(super) fn slow_cause(&self) -> Option<String> {
        let slow = self.links.slow(self.retry);
        if slow.is_empty() {
            return None;
        }
        let each: Vec<String> = slow.iter().map(|(m, s)| format!("member {}'s {} taking {} ms", m.0, s.measured(), millis(s.took()))).collect();
        Some(format!(
            "[DESIGN] RULES.md D4061: its links are slower than REPLICATION.TICK_MS {} allows, {}",
            millis(self.tick),
            each.join(", ")
        ))
    }
}

/// The whole milliseconds of `took`.
fn millis(took: Duration) -> u64 {
    u64::try_from(took.as_millis()).unwrap_or(u64::MAX)
}
