use super::{WorkspaceStore, Error, Result};
use duplex_core::{ChannelId, Uuid};
use duplex_files::{Hash, Store};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatImage {
    pub format: String,
    pub size: u64,
    pub hash: [u8; 32],
}

impl ChatImage {
    pub fn digest(&self) -> Hash {
        Hash::from_bytes(self.hash)
    }
    pub fn validate(&self) -> Result<()> {
        if self.format.is_empty()
            || self.format.len() > 16
            || !self.format.bytes().all(|b| b.is_ascii_alphanumeric())
            || self.size == 0
            || self.size > 128 * 1024 * 1024
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

pub fn read(db: &Connection, id: Uuid) -> rusqlite::Result<Vec<ChatImage>> {
    db.prepare_cached("SELECT format,size,hash FROM chat_images WHERE message=? ORDER BY rowid")?
        .query_map([id], |r| {
            Ok(ChatImage {
                format: r.get(0)?,
                size: r.get(1)?,
                hash: r.get(2)?,
            })
        })?
        .collect()
}

pub fn insert(db: &Connection, id: Uuid, images: &[ChatImage]) -> Result<()> {
    for image in images {
        image.validate()?;
        db.execute(
            "INSERT INTO chat_images VALUES(?,?,?,?)",
            params![id, image.format, image.size, image.hash],
        )?;
    }
    Ok(())
}

/// Where the images of a channel are, for a workspace that keeps its chat in `chat_folder`.
pub fn image_store(chat_folder: &std::path::Path, channel: ChannelId) -> Store {
    Store::new(chat_folder.join(channel.0.to_string()).join("images"))
}

impl WorkspaceStore {
    pub fn images(&self, channel: ChannelId) -> Store {
        image_store(&self.chat_folder, channel)
    }

    pub fn shared_content(&self, hash: Hash) -> Result<(Store, u64)> {
        let mut stmt = self.db.prepare_cached(
            "SELECT DISTINCT m.channel,i.size FROM chat_images i JOIN messages m ON m.id=i.message
             WHERE i.hash=? AND m.deleted IS NULL"
        )?;
        let rows = stmt.query_map([hash.as_bytes()], |r| Ok((ChannelId(r.get(0)?), r.get(1)?)))?;
        for row in rows {
            let (channel, size) = row?;
            let store = self.images(channel);
            if store.contains(hash, size) {
                return Ok((store, size));
            }
        }
        let size = self.shared_size(hash)?;
        if !self.files.contains(hash, size) {
            return Err(Error::Unavailable);
        }
        Ok((self.files.clone(), size))
    }

    pub fn open_shared_content(&self, hash: Hash) -> Result<(std::fs::File, u64)> {
        if let Ok((store, size)) = self.shared_content(hash)
            && let Ok(file) = store.open(hash, size)
        {
            return Ok((file, size));
        }
        if let Some(found) = self.open_shared_project_file(hash)? {
            return Ok(found);
        }
        Err(Error::Unavailable)
    }
}
