use super::*;
use duplex_files::{Hash, Store};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    sync::RwLock,
};

pub(super) type Connections = Arc<RwLock<HashMap<PeerId, Vec<Connection>>>>;
const CHUNK: usize = 64 * 1024;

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
        drop(map);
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
    // Only locally published, non-deleted attachments/images or verified project files are readable.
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
        mut progress: impl FnMut(Progress),
    ) -> Result<()> {
        if store.contains(hash, size) {
            return Ok(());
        }
        let mut file = store.resume(hash, size)?;
        loop {
            let wake = self.2.listen();
            let Some(conn) = self.connection(peer).filter(|c| c.close_reason().is_none()) else {
                progress(Progress::Waiting);
                wake.await;
                continue;
            };
            match receive(&conn, hash, &mut file, &mut progress).await {
                Ok(()) => return file.finish(),
                Err(_) if conn.close_reason().is_some() => continue,
                Err(e) => return Err(e),
            }
        }
    }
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
