use super::*;

// Fixed-size encrypted setup. The public QUIC handshake is identical for
// members, invitations and device links. No candidate is sent before admission.
pub(crate) enum Admission {
    Member,
    Invite([u8; 16]),
    Link([u8; 16]),
}

impl Node {
    pub(crate) async fn start_rendezvous<T>(
        &self,
        conn: &Connection,
        admission: Admission,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let (kind, token) = match admission {
            Admission::Member => (0, [0; 16]),
            Admission::Invite(token) => (1, token),
            Admission::Link(token) => (2, token),
        };
        let mut hello = conn.open_uni().await?;
        let mut bytes = [0; 17];
        bytes[0] = kind;
        bytes[1..].copy_from_slice(&token);
        hello.write_all(&bytes).await?;
        hello.finish()?;
        self.prefer_direct(conn, true, work).await
    }

    pub(crate) async fn accept_rendezvous(
        self: &Arc<Self>,
        conn: &Connection,
        key: PublicKey,
    ) -> Result<()> {
        let mut bytes = [0; 17];
        future::race(
            async {
                conn.accept_uni().await?.read_exact(&mut bytes).await?;
                anyhow::Ok(())
            },
            async {
                Timer::after(Duration::from_secs(8)).await;
                anyhow::bail!("Rendezvous timeout")
            },
        )
        .await?;
        let pin = key.pin();
        let token = bytes[1..].try_into()?;
        if bytes[0] == 0 {
            ensure!(
                self.gov.is_trusted(&pin)
                    && self.router.pin_for(conn.remote_address()) == Some(pin),
                "Untrusted rendezvous peer"
            );
            return self
                .prefer_direct(conn, false, self.session(conn, false))
                .await;
        }
        ensure!(self.gov.check_rate_limit(pin), "Rate limited");
        let allowed = match bytes[0] {
            1 => {
                let ledger = self.gov.ledger.read().unwrap();
                let state = ledger.state();
                state.can_accept_device(&self.identity.public_key())
                    && state.validate_invite_token(&token, unix_now()).is_some()
            }
            2 => self.gov.validate_link_token(&token, unix_now()),
            _ => false,
        };
        if !allowed {
            self.gov.record_failed_join(pin);
            conn.close(403u32.into(), b"invalid rendezvous");
            return Ok(());
        }
        if bytes[0] == 1 {
            self.prefer_direct(conn, false, self.handle_join_connection(conn, key, token))
                .await
        } else {
            self.prefer_direct(conn, false, self.handle_link_connection(conn, key, token))
                .await
        }
    }
}
