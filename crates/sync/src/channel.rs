//! Typed QUIC channels. One leading byte identifies each uni stream, bidi
//! stream and datagram, so every protocol branch is declared in one place.
use super::*;
use async_channel::Sender;
use bytes::Bytes;

pub(crate) const TYPING: u8 = 1;
pub(crate) const ACTIVITY: u8 = 2;
pub(crate) const LIVE_EDIT: u8 = 5;
/// File transfer and availability probes on bidi streams.
pub(crate) const FILE: u8 = 0x46;
/// Governance event sync on uni streams.
pub(crate) const GOVERNANCE: u8 = 0x47;
/// Voice: call control on uni streams, audio frames in datagrams.
pub(crate) const VOICE: u8 = 0x56;
/// Screen share: one frame on each bidi stream.
pub(crate) const SCREEN: u8 = 0x53;

/// Opens a uni stream on `channel` and writes one length-prefixed frame.
pub(crate) async fn open_tagged(
    conn: &Connection,
    channel: u8,
    body: &[u8],
    max: usize,
) -> Result<()> {
    let mut send = conn.open_uni().await?;
    send.write_all(&[channel]).await?;
    crate::wire::write_frame(&mut send, body, max).await?;
    send.finish()?;
    Ok(())
}

fn remote_peer(connection: &Connection) -> Result<PeerId> {
    let identity = connection
        .peer_identity()
        .and_then(|x| x.downcast::<Vec<CertificateDer<'static>>>().ok())
        .context("Missing peer key")?;
    let key = identity.first().context("Empty peer key")?;
    Ok(peer_id(&blake3::hash(key)))
}

impl Node {
    /// Spawns the single reader of connection datagrams. Punch offers (at
    /// most 96 bytes) are forwarded to the punch task through `offers`; voice
    /// frames enter the shared inbox. Exits when the connection closes.
    pub(crate) fn spawn_datagram_demux(
        &self,
        connection: &Connection,
        offers: Option<Sender<Bytes>>,
    ) {
        let connection = connection.clone();
        let changes = self.changes.clone();
        let received = self.received.clone();
        self.runtime.spawn(Box::pin(async move {
            let Ok(peer) = remote_peer(&connection) else {
                return;
            };
            loop {
                let Ok(bytes) = connection.read_datagram().await else {
                    return;
                };
                if bytes.first() == Some(&VOICE) {
                    if let Some(call) = bytes.get(1..17).and_then(|s| <[u8; 16]>::try_from(s).ok())
                        && let Some(seq) = bytes
                            .get(17..21)
                            .and_then(|s| <[u8; 4]>::try_from(s).ok())
                            .map(u32::from_be_bytes)
                        && changes.push_voice_frame(peer, call, seq, bytes.slice(21..))
                    {
                        received(Update::Voice);
                    }
                } else if bytes.len() <= 96
                    && let Some(offers) = &offers
                {
                    let _ = offers.try_send(bytes);
                }
            }
        }));
    }
}
