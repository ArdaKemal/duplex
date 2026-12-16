use super::*;
use duplex_files::{Hash, Store};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
    sync::RwLock,
};

pub(super) type Connections = Arc<RwLock<HashMap<PeerId, Vec<Connection>>>>;
pub(super) type Sources = Arc<RwLock<HashMap<PeerId, HashSet<Hash>>>>;
const CHUNK: usize = 64 * 1024;
// Reserved offset for an availability-only query, well beyond SQLite's size range.
const PROBE: u64 = u64::MAX;
const PROBE_BATCH: usize = 256;

pub(super) struct Online<'a>(&'a Node, PeerId, usize);
impl Drop for Online<'_> {
    fn drop(&mut self) {
        let mut map = self.0.changes.1.write().unwrap();
        if let Some(entries) = map.get_mut(&self.1) {
            entries.retain(|c| c.stable_id() != self.2);
            if entries.is_empty() {
                map.remove(&self.1);
            }
        }
        if map.contains_key(&self.1) {
            return;
        }
        drop(map);
        self.0.changes.6.write().unwrap().remove(&self.1);
        self.0.changes.clear_typing(self.1);
        self.0.changes.clear_activity(self.1);
        (self.0.received)(Update::Presence);
    }
}

impl Node {
    pub(super) fn register(&self, peer: PeerId, c: &Connection) -> Online<'_> {
        self.changes
            .1
            .write()
            .unwrap()
            .entry(peer)
            .or_default()
            .push(c.clone());
        self.changes.2.notify(usize::MAX);
        (self.received)(Update::Presence);
        Online(self, peer, c.stable_id())
    }

    pub(super) async fn serve_files(&self, c: &Connection) -> Result<()> {
        loop {
            let (send, recv) = c.accept_bi().await?;
            let path = self.path.clone();
            self.runtime.spawn(Box::pin(async move {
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
            let db = Chat::open(path)?;
            hashes.chunks_exact(32).map(|h| {
                let hash = Hash::from_bytes(h.try_into().unwrap());
                u8::from(db.shared_content(hash).is_ok())
            }).collect::<Vec<_>>()
        };
        send.write_all(&answers).await?;
        send.finish()?;
        return Ok(());
    }
    // A cached copy is eligible only while a message or shared project still references it.
    let mut file = {
        let db = Chat::open(path)?;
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
        let online = self.1.read().unwrap();
        let sources = self.6.read().unwrap();
        online.keys().any(|peer| {
            sources.get(peer).map_or(*peer == author, |set| set.contains(&hash))
        })
    }

    /// Probe just the visible attachments and inline images. A batch returns one
    /// byte per digest, with no payload, names, or unsolicited cache inventory.
    pub async fn probe_sources(&self, hashes: &[Hash]) {
        let peers: Vec<_> = self.1.read().unwrap().iter()
            .filter_map(|(&peer, list)| Some((peer, list.last()?.clone()))).collect();
        for (peer, conn) in peers {
            let mut available = HashSet::new();
            let mut complete = true;
            for batch in hashes.chunks(PROBE_BATCH) {
                let reply = future::race(probe(&conn, batch), async {
                    Timer::after(Duration::from_secs(3)).await;
                    anyhow::bail!("Availability query timed out")
                }).await;
                let Ok(reply) = reply else { complete = false; break };
                available.extend(batch.iter().zip(reply).filter_map(|(&hash, yes)| (yes == 1).then_some(hash)));
            }
            if complete && self.connection(peer).is_some_and(|c| c.stable_id() == conn.stable_id()) {
                self.6.write().unwrap().insert(peer, available);
                self.2.notify(usize::MAX);
            }
        }
    }

    fn connection(&self, peer: PeerId) -> Option<Connection> {
        self.1.read().unwrap().get(&peer)?.last().cloned()
    }

    pub fn online(&self, peer: PeerId) -> bool {
        self.connection(peer).is_some()
    }

    pub fn online_peers(&self) -> Vec<PeerId> {
        self.1.read().unwrap().keys().copied().collect()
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

    pub async fn fetch_available(&self, store: &Store, peer: PeerId, hash: Hash, size: u64) -> Result<()> {
        self.download(store, peer, hash, size, false, |_| {}).await
    }

    async fn download(&self, store: &Store, peer: PeerId, hash: Hash, size: u64,
                      wait: bool, mut progress: impl FnMut(Progress)) -> Result<()> {
        if store.contains(hash, size) {
            return Ok(());
        }
        let mut file = store.resume(hash, size)?;
        loop {
            let wake = self.2.listen();
            let mut sources = vec![peer];
            sources.extend(self.6.read().unwrap().iter().filter_map(|(&id, set)| {
                (id != peer && set.contains(&hash)).then_some(id)
            }));
            let mut failed = None;
            for source in sources {
                let Some(conn) = self.connection(source).filter(|c| c.close_reason().is_none()) else { continue };
                match receive(&conn, hash, &mut file, &mut progress).await {
                    Ok(()) => return file.finish(),
                    Err(_) if conn.close_reason().is_some() => continue,
                    Err(err) => failed = Some(err),
                }
            }
            if let Some(err) = failed {
                return Err(err);
            }
            ensure!(wait, "No connected peer has this file");
            progress(Progress::Waiting);
            wake.await;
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
