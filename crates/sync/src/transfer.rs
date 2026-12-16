use super::*;
use duplex_files::{Hash, Store};
use std::{
    collections::HashSet,
    io::{Read, Seek, SeekFrom},
};

const CHUNK: usize = 64 * 1024;
// Reserved offset for an availability-only query, well beyond SQLite's size range.
const PROBE: u64 = u64::MAX;
const PROBE_BATCH: usize = 256;

impl Node {
    pub(super) async fn serve_files(&self, c: &Connection, peer: PeerId) -> Result<()> {
        loop {
            let (send, recv) = c.accept_bi().await?;
            let path = self.path.clone();
            let lease = self.changes.peers.lease(peer);
            self.runtime.spawn(Box::pin(async move {
                let _lease = lease;
                let _ = future::race(upload(path, send, recv), async {
                    Timer::after(Duration::from_secs(1800)).await;
                    anyhow::bail!("Upload expired")
                })
                .await;
            }));
        }
    }
}

async fn upload(path: PathBuf, mut send: SendStream, mut recv: RecvStream) -> Result<()> {
    let mut id = [0; 32];
    let mut position = [0; 8];
    recv.read_exact(&mut id).await?;
    recv.read_exact(&mut position).await?;
    let hash = Hash::from_bytes(id);
    let offset = u64::from_be_bytes(position);
    if offset == PROBE {
        let count = u16::from_be_bytes([id[0], id[1]]) as usize;
        ensure!((1..=PROBE_BATCH).contains(&count), "Invalid probe length");
        let mut hashes = vec![0; 32 * count];
        recv.read_exact(&mut hashes).await?;
        let answers = {
            let db = WorkspaceStore::open(path)?;
            hashes
                .chunks_exact(32)
                .map(|h| {
                    let hash = Hash::from_bytes(h.try_into().unwrap());
                    u8::from(db.shared_content(hash).is_ok())
                })
                .collect::<Vec<_>>()
        };
        send.write_all(&answers).await?;
        send.finish()?;
        return Ok(());
    }
    // A cached copy is eligible only while a message or shared project still references it.
    let mut file = {
        let db = WorkspaceStore::open(path)?;
        let (file, size) = db.open_shared_content(hash)?;
        ensure!(offset <= size, "Invalid offset");
        file
    };
    file.seek(SeekFrom::Start(offset))?;
    send.write_all(&[1]).await?;
    let mut buf = vec![0; CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        send.write_all(&buf[..n]).await?;
    }
    send.finish()?;
    send.stopped().await?;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum Progress {
    Waiting,
    Started(u64),
    Bytes(u64),
}

impl Changes {
    pub fn available(&self, author: PeerId, hash: Hash) -> bool {
        if !self.online(author) && self.reachable(author) {
            return true;
        }
        let online = self.peers.connections.read().unwrap();
        let sources = self.peers.sources.read().unwrap();
        online.keys().any(|peer| {
            sources
                .get(peer)
                .map_or(*peer == author, |set| set.contains(&hash))
        })
    }

    /// Probe just the visible attachments and inline images. A batch returns one
    /// byte per digest, with no payload, names, or unsolicited cache inventory.
    pub async fn probe_sources(&self, hashes: &[Hash]) {
        let peers: Vec<_> = self
            .peers
            .connections
            .read()
            .unwrap()
            .iter()
            .filter_map(|(&peer, list)| Some((peer, list.last()?.clone())))
            .collect();
        for (peer, conn) in peers {
            let mut available = HashSet::new();
            let mut complete = true;
            for batch in hashes.chunks(PROBE_BATCH) {
                let reply = future::race(probe(&conn, batch), async {
                    Timer::after(Duration::from_secs(3)).await;
                    anyhow::bail!("Availability query timed out")
                })
                .await;
                let Ok(reply) = reply else {
                    complete = false;
                    break;
                };
                available.extend(
                    batch
                        .iter()
                        .zip(reply)
                        .filter_map(|(&hash, yes)| (yes == 1).then_some(hash)),
                );
            }
            if complete
                && self
                    .connection(peer)
                    .is_some_and(|c| c.stable_id() == conn.stable_id())
            {
                self.peers.sources.write().unwrap().insert(peer, available);
                self.peers.changed.notify(usize::MAX);
            }
        }
    }

    pub async fn fetch(&self, store: &Store, peer: PeerId, hash: Hash, size: u64) -> Result<()> {
        self.fetch_with_progress(store, peer, hash, size, |_| {})
            .await
    }

    pub async fn fetch_with_progress(
        &self,
        store: &Store,
        peer: PeerId,
        hash: Hash,
        size: u64,
        progress: impl FnMut(Progress),
    ) -> Result<()> {
        self.download(store, peer, hash, size, true, progress).await
    }

    pub async fn fetch_available(
        &self,
        store: &Store,
        peer: PeerId,
        hash: Hash,
        size: u64,
    ) -> Result<()> {
        self.download(store, peer, hash, size, false, |_| {}).await
    }

    async fn download(
        &self,
        store: &Store,
        peer: PeerId,
        hash: Hash,
        size: u64,
        wait: bool,
        mut progress: impl FnMut(Progress),
    ) -> Result<()> {
        if store.contains(hash, size) {
            return Ok(());
        }
        let mut file = store.resume(hash, size)?;
        let mut request = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            let wake = self.peers.changed.listen();
            let mut sources = vec![peer];
            sources.extend(
                self.peers
                    .sources
                    .read()
                    .unwrap()
                    .iter()
                    .filter_map(|(&id, set)| (id != peer && set.contains(&hash)).then_some(id)),
            );
            let mut failed = None;
            for source in sources {
                let Some(conn) = self
                    .connection(source)
                    .filter(|c| c.close_reason().is_none())
                else {
                    continue;
                };
                let _transfer = self.peers.lease(source);
                match receive(&conn, hash, &mut file, &mut progress).await {
                    Ok(()) => return file.finish(),
                    Err(_) if conn.close_reason().is_some() => continue,
                    Err(err) => failed = Some(err),
                }
            }
            if let Some(err) = failed
                && (self.online(peer) || !self.reachable(peer))
            {
                return Err(err);
            }
            request.get_or_insert_with(|| self.peers.lease(peer));
            if wait {
                progress(Progress::Waiting);
                wake.await;
            } else {
                ensure!(
                    self.reachable(peer) && std::time::Instant::now() < deadline,
                    "No connected peer has this file"
                );
                future::race(wake, async {
                    Timer::at(deadline).await;
                })
                .await;
            }
        }
    }
}

async fn probe(conn: &Connection, hashes: &[Hash]) -> Result<Vec<u8>> {
    let (mut send, mut recv) = conn.open_bi().await?;
    let mut body = vec![0; 40];
    body[..2].copy_from_slice(&(hashes.len() as u16).to_be_bytes());
    body[32..].copy_from_slice(&PROBE.to_be_bytes());
    for hash in hashes {
        body.extend_from_slice(hash.as_bytes());
    }
    send.write_all(&body).await?;
    send.finish()?;
    let mut reply = vec![0; hashes.len()];
    recv.read_exact(&mut reply).await?;
    Ok(reply)
}

async fn receive(
    conn: &Connection,
    hash: Hash,
    file: &mut duplex_files::Download,
    progress: &mut impl FnMut(Progress),
) -> Result<()> {
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(hash.as_bytes()).await?;
    send.write_all(&file.offset().to_be_bytes()).await?;
    send.finish()?;
    let mut ok = [0];
    recv.read_exact(&mut ok)
        .await
        .context("Attachment unavailable")?;
    ensure!(ok == [1], "Attachment unavailable");
    progress(Progress::Started(file.offset()));
    let mut buf = vec![0; CHUNK];
    while let Some(n) = recv.read(&mut buf).await? {
        file.append(&buf[..n])?;
        progress(Progress::Bytes(file.offset()));
    }
    Ok(())
}
