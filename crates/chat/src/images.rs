use super::{Chat, Error, Result};
use duplex_core::{ChannelId, Uuid};
use duplex_files::{Hash, Store};
use rusqlite::{Connection, OptionalExtension, params};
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

pub(crate) fn read(db: &Connection, id: Uuid) -> rusqlite::Result<Vec<ChatImage>> {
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

pub(crate) fn insert(db: &Connection, id: Uuid, images: &[ChatImage]) -> Result<()> {
    for image in images {
        image.validate()?;
        db.execute(
            "INSERT INTO chat_images VALUES(?,?,?,?)",
            params![id, image.format, image.size, image.hash],
        )?;
    }
    Ok(())
}

impl Chat {
    pub fn images(&self, channel: ChannelId) -> Store {
        Store::new(self.chat_folder.join(channel.0.to_string()).join("images"))
    }

    pub fn shared_content(&self, hash: Hash) -> Result<(Store, u64)> {
        let image=self.db.query_row("SELECT m.channel,i.size FROM chat_images i JOIN messages m ON m.id=i.message WHERE i.hash=? AND m.author=? AND m.deleted IS NULL LIMIT 1",
            params![hash.as_bytes(),self.peer.0],|r|Ok((ChannelId(r.get(0)?),r.get(1)?))).optional()?;
        if let Some((channel, size)) = image {
            return Ok((self.images(channel), size));
        }
        Ok((self.files.clone(), self.shared_size(hash)?))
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
