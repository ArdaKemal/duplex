//! Channel and message operations over a shared workspace store.
use duplex_core::*;
pub use duplex_storage::{
    ChatImage, Clock, Error, FileBaseRecord, FileConflict, MAX_NOTE_BYTES, MAX_WHY_BYTES, Moved,
    PendingJoinRequest, Pin, PinItem, PinnedMessage, ProjectFile, ProjectFileRecord, Recorded,
    Resolution, Result, VoiceRoom, image_store, lounge, replication,
};
use duplex_storage::{WorkspaceStore, images};
use rusqlite::params;
use std::{
    ops::{Deref, DerefMut},
    path::Path,
};

pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_ATTACHMENTS: usize = 64;
pub const MAX_IMAGES: usize = 16;

pub struct Chat {
    store: WorkspaceStore,
}

impl Deref for Chat {
    type Target = WorkspaceStore;
    fn deref(&self) -> &WorkspaceStore {
        &self.store
    }
}

impl DerefMut for Chat {
    fn deref_mut(&mut self) -> &mut WorkspaceStore {
        &mut self.store
    }
}

#[derive(Debug, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub size: u64,
    pub hash: blake3::Hash,
}

pub struct Message {
    pub seq: i64,
    pub id: MessageId,
    pub author: PeerId,
    pub body: String,
    pub reply: Option<MessageId>,
    pub created: i64,
    pub edited: Option<i64>,
    pub deleted: Option<i64>,
    pub images: Vec<ChatImage>,
    pub attachments: Vec<Attachment>,
    pub partial: std::collections::HashMap<blake3::Hash, u64>,
    pub cached: std::collections::HashSet<blake3::Hash>,
}

/// Compact summary of a newly persisted message, used for notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingMessage {
    pub seq: i64,
    pub channel: ChannelId,
    pub author: PeerId,
    pub body: String,
    pub reply_to_author: Option<PeerId>,
    pub attachment_count: usize,
    pub image_count: usize,
}

/// Summary statistics for an active chat channel.
#[derive(Debug, Clone)]
pub struct ChannelStat {
    pub channel: Channel,
    pub message_count: u64,
    pub last_seq: i64,
    pub last_created: Option<i64>,
}

/// A message hit returned by [`Chat::search_messages`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub channel: ChannelId,
    pub seq: i64,
    pub author: PeerId,
    pub body: String,
    pub created: i64,
    pub edited: Option<i64>,
}

/// Metadata for a shared attachment or inline chat image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelAttachment {
    pub channel: ChannelId,
    pub seq: i64,
    pub author: PeerId,
    pub created: i64,
    pub name: String,
    pub size: u64,
    pub hash: blake3::Hash,
    pub is_image: bool,
    pub cached: bool,
}

fn required(value: &str) -> Result<&str> {
    if value.trim().is_empty() {
        Err(Error::Empty)
    } else {
        Ok(value)
    }
}

impl Chat {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            store: WorkspaceStore::open(path)?,
        })
    }

    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            store: WorkspaceStore::open_existing(path)?,
        })
    }

    pub fn known_as(self, public: PeerId) -> Self {
        Self {
            store: self.store.known_as(public),
        }
    }

    pub fn channels(&self) -> Result<Vec<Channel>> {
        let mut stmt = self.connection().prepare("SELECT c.id,c.name,c.project,c.is_default FROM channels c LEFT JOIN project_meta m ON m.project=c.project LEFT JOIN channel_meta cm ON cm.channel=c.id WHERE (c.project IS NULL OR c.is_default=1) AND (c.project IS NULL OR IFNULL(m.deleted,0)=0) AND IFNULL(cm.deleted,0)=0 ORDER BY c.project IS NOT NULL,c.project,c.is_default DESC,c.name")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(Channel {
                    id: ChannelId(r.get(0)?),
                    name: r.get(1)?,
                    project: r.get::<_, Option<Uuid>>(2)?.map(ProjectId),
                    is_default: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Additional channels live in the workspace itself; projects have only
    /// their default channel.
    pub fn create_channel(&self, name: &str) -> Result<ChannelId> {
        let id = ChannelId::generate();
        self.connection().execute(
            "INSERT INTO channels VALUES(?,?,NULL,0)",
            params![id.0, required(name.trim())?],
        )?;
        Ok(id)
    }

    pub fn send(
        &mut self,
        channel: ChannelId,
        body: &str,
        reply: Option<MessageId>,
        attachments: &[Attachment],
    ) -> Result<MessageId> {
        self.send_message(channel, body, reply, attachments, &[])
    }

    pub fn send_message(
        &mut self,
        channel: ChannelId,
        body: &str,
        reply: Option<MessageId>,
        attachments: &[Attachment],
        images: &[ChatImage],
    ) -> Result<MessageId> {
        if attachments.is_empty() && images.is_empty() {
            required(body)?;
        }
        if body.len() > MAX_BODY_BYTES
            || attachments.len() > MAX_ATTACHMENTS
            || images.len() > MAX_IMAGES
            || attachments.iter().any(|a| a.name.len() > 1024)
        {
            return Err(Error::TooLarge);
        }
        let id = MessageId::generate();
        let peer = self.peer();
        let tx = self.store.transaction()?;
        tx.execute(
            "INSERT INTO messages(id,channel,author,body,reply) VALUES(?,?,?,?,?)",
            params![id.0, channel.0, peer.0, body, reply.map(|m| m.0)],
        )?;
        images::insert(&tx, id.0, images)?;
        for a in attachments {
            tx.execute(
                "INSERT INTO attachments VALUES(?,?,?,?)",
                params![id.0, required(&a.name)?, a.size, a.hash.as_bytes()],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn edit(&self, id: MessageId, body: &str) -> Result<()> {
        let body = required(body)?;
        if body.len() > MAX_BODY_BYTES {
            return Err(Error::TooLarge);
        }
        if self.connection().execute(
            "UPDATE messages SET body=?,edited=unixepoch() WHERE id=? AND author=? AND deleted IS NULL",
            params![body, id.0, self.peer().0],
        )? == 0
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    pub fn delete(&mut self, id: MessageId) -> Result<()> {
        let peer = self.peer();
        let tx = self.store.transaction()?;
        if tx.execute("UPDATE messages SET body='',deleted=unixepoch() WHERE id=? AND author=? AND deleted IS NULL",params![id.0,peer.0])? == 0 {return Err(Error::Unavailable)}
        tx.execute("DELETE FROM chat_images WHERE message=?", [id.0])?;
        tx.execute("DELETE FROM attachments WHERE message=?", [id.0])?;
        tx.commit()?;
        Ok(())
    }

    /// Newest first. Pass the last sequence number to fetch older messages.
    pub fn history(
        &self,
        channel: ChannelId,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<Message>> {
        self.read_messages(channel, before, None, 0, limit)
    }

    /// How many messages there are in `channel` from `seq` on.
    pub fn count_from(&self, channel: ChannelId, seq: i64) -> Result<u32> {
        Ok(self.connection().query_row(
            "SELECT COUNT(*) FROM messages WHERE channel=? AND seq>=?",
            params![channel.0, seq],
            |r| r.get(0),
        )?)
    }

    /// Reads one message by sequence number in `channel`, if it exists.
    pub fn message_by_seq(&self, channel: ChannelId, seq: i64) -> Result<Option<Message>> {
        Ok(self
            .read_messages(channel, Some(seq.saturating_add(1)), Some(seq.saturating_sub(1)), 0, 1)?
            .into_iter()
            .next())
    }

    /// Highest message sequence number currently stored, or 0 if empty.
    pub fn latest_seq(&self) -> Result<i64> {
        Ok(self
            .connection()
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM messages", [], |r| {
                r.get(0)
            })?)
    }

    /// Non-deleted messages inserted after `after_seq`, oldest first.
    pub fn messages_since(&self, after_seq: i64, limit: u32) -> Result<Vec<IncomingMessage>> {
        let mut stmt = self.connection().prepare(
            "SELECT m.seq, m.channel, m.author, m.body, r.author,
                    (SELECT COUNT(*) FROM attachments a WHERE a.message = m.id),
                    (SELECT COUNT(*) FROM chat_images i WHERE i.message = m.id)
             FROM messages m
             LEFT JOIN messages r ON r.id = m.reply
             WHERE m.seq > ?1 AND m.deleted IS NULL
             ORDER BY m.seq ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_seq, limit], |r| {
            Ok(IncomingMessage {
                seq: r.get(0)?,
                channel: ChannelId(r.get(1)?),
                author: PeerId(r.get(2)?),
                body: r.get(3)?,
                reply_to_author: r.get::<_, Option<Uuid>>(4)?.map(PeerId),
                attachment_count: r.get::<_, i64>(5)?.max(0) as usize,
                image_count: r.get::<_, i64>(6)?.max(0) as usize,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Reads messages from `channel` with optional `before_seq` / `after_seq`
    /// bounds and `offset` / `limit` pagination, newest first.
    pub fn read_messages(
        &self,
        channel: ChannelId,
        before_seq: Option<i64>,
        after_seq: Option<i64>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<Message>> {
        let mut stmt = self.connection().prepare(
            "SELECT seq,id,author,body,reply,created,edited,deleted
             FROM messages
             WHERE channel=?1 AND seq<?2 AND seq>?3
             ORDER BY seq DESC
             LIMIT ?4 OFFSET ?5",
        )?;
        let mut files = self
            .connection()
            .prepare("SELECT name,size,hash FROM attachments WHERE message=? ORDER BY rowid")?;
        let rows = stmt.query_map(
            params![
                channel.0,
                before_seq.unwrap_or(i64::MAX),
                after_seq.unwrap_or(i64::MIN),
                limit,
                offset,
            ],
            |r| {
                let id = MessageId(r.get(1)?);
                let attachments: Vec<Attachment> = files
                    .query_map([id.0], |f| {
                        Ok(Attachment {
                            name: f.get(0)?,
                            size: f.get(1)?,
                            hash: blake3::Hash::from_bytes(f.get(2)?),
                        })
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(Message {
                    seq: r.get(0)?,
                    id,
                    author: PeerId(r.get(2)?),
                    body: r.get(3)?,
                    reply: r.get::<_, Option<Uuid>>(4)?.map(MessageId),
                    created: r.get(5)?,
                    edited: r.get(6)?,
                    deleted: r.get(7)?,
                    images: images::read(self.connection(), id.0)?,
                    partial: attachments
                        .iter()
                        .filter_map(|a| {
                            let n = self.files.partial_size(a.hash);
                            (n > 0 && n <= a.size).then_some((a.hash, n))
                        })
                        .collect(),
                    cached: attachments
                        .iter()
                        .filter(|a| self.files.contains(a.hash, a.size))
                        .map(|a| a.hash)
                        .collect(),
                    attachments,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Summary statistics for every active channel.
    pub fn channel_stats(&self) -> Result<Vec<ChannelStat>> {
        let mut stmt = self.connection().prepare(
            "SELECT c.id, c.name, c.project, c.is_default,
                    COUNT(m.id), COALESCE(MAX(m.seq), 0), MAX(m.created)
             FROM channels c
             LEFT JOIN project_meta pm ON pm.project = c.project
             LEFT JOIN channel_meta cm ON cm.channel = c.id
             LEFT JOIN messages m ON m.channel = c.id AND m.deleted IS NULL
             WHERE (c.project IS NULL OR c.is_default = 1)
               AND (c.project IS NULL OR IFNULL(pm.deleted, 0) = 0)
               AND IFNULL(cm.deleted, 0) = 0
             GROUP BY c.id
             ORDER BY c.project IS NOT NULL, c.project, c.is_default DESC, c.name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ChannelStat {
                channel: Channel {
                    id: ChannelId(r.get(0)?),
                    name: r.get(1)?,
                    project: r.get::<_, Option<Uuid>>(2)?.map(ProjectId),
                    is_default: r.get(3)?,
                },
                message_count: r.get::<_, i64>(4)?.max(0) as u64,
                last_seq: r.get(5)?,
                last_created: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Case-insensitive substring search across non-deleted messages, newest first.
    pub fn search_messages(
        &self,
        query: &str,
        channel: Option<ChannelId>,
        limit: u32,
    ) -> Result<Vec<SearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let escaped = trimmed
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let sql = "SELECT m.channel, m.seq, m.author, m.body, m.created, m.edited
                   FROM messages m
                   JOIN channels c ON c.id = m.channel
                   LEFT JOIN project_meta pm ON pm.project = c.project
                   LEFT JOIN channel_meta cm ON cm.channel = c.id
                   WHERE m.deleted IS NULL
                     AND (c.project IS NULL OR IFNULL(pm.deleted, 0) = 0)
                     AND IFNULL(cm.deleted, 0) = 0
                     AND (?1 IS NULL OR m.channel = ?1)
                     AND LOWER(m.body) LIKE LOWER(?2) ESCAPE '\\'
                   ORDER BY m.seq DESC
                   LIMIT ?3";
        let mut stmt = self.connection().prepare(sql)?;
        let rows = stmt.query_map(params![channel.map(|c| c.0), pattern, limit], |r| {
            Ok(SearchHit {
                channel: ChannelId(r.get(0)?),
                seq: r.get(1)?,
                author: PeerId(r.get(2)?),
                body: r.get(3)?,
                created: r.get(4)?,
                edited: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Lists attachment and inline image metadata, newest message first.
    pub fn list_attachments(
        &self,
        channel: Option<ChannelId>,
        limit: u32,
    ) -> Result<Vec<ChannelAttachment>> {
        let mut stmt = self.connection().prepare(
            "SELECT m.channel, m.seq AS seq, m.author, m.created, a.name, a.size, a.hash, 0
             FROM attachments a
             JOIN messages m ON m.id = a.message
             JOIN channels c ON c.id = m.channel
             LEFT JOIN project_meta pm ON pm.project = c.project
             LEFT JOIN channel_meta cm ON cm.channel = c.id
             WHERE m.deleted IS NULL
               AND (c.project IS NULL OR IFNULL(pm.deleted, 0) = 0)
               AND IFNULL(cm.deleted, 0) = 0
               AND (?1 IS NULL OR m.channel = ?1)
             UNION ALL
             SELECT m.channel, m.seq AS seq, m.author, m.created,
                    'image.' || i.format, i.size, i.hash, 1
             FROM chat_images i
             JOIN messages m ON m.id = i.message
             JOIN channels c ON c.id = m.channel
             LEFT JOIN project_meta pm ON pm.project = c.project
             LEFT JOIN channel_meta cm ON cm.channel = c.id
             WHERE m.deleted IS NULL
               AND (c.project IS NULL OR IFNULL(pm.deleted, 0) = 0)
               AND IFNULL(cm.deleted, 0) = 0
               AND (?1 IS NULL OR m.channel = ?1)
             ORDER BY seq DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![channel.map(|c| c.0), limit], |r| {
            let size: u64 = r.get(5)?;
            let hash = blake3::Hash::from_bytes(r.get(6)?);
            let is_image = r.get::<_, i64>(7)? != 0;
            let cached = !is_image && self.files.contains(hash, size);
            Ok(ChannelAttachment {
                channel: ChannelId(r.get(0)?),
                seq: r.get(1)?,
                author: PeerId(r.get(2)?),
                created: r.get(3)?,
                name: r.get(4)?,
                size,
                hash,
                is_image,
                cached,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_since_tracks_seq_and_reply_author() {
        let dir = std::env::temp_dir().join(format!("duplex-chat-notif-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut chat = Chat::open(dir.join("test.sqlite3")).unwrap();
        let channel = chat.channels().unwrap()[0].id;
        assert_eq!(chat.latest_seq().unwrap(), 0);

        let first = chat.send(channel, "hello", None, &[]).unwrap();
        let seq1 = chat.latest_seq().unwrap();
        assert!(seq1 > 0);

        let _second = chat.send(channel, "replying", Some(first), &[]).unwrap();
        let incoming = chat.messages_since(seq1, 50).unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].channel, channel);
        assert_eq!(incoming[0].body, "replying");
        assert_eq!(incoming[0].reply_to_author, Some(chat.peer()));
        assert_eq!(incoming[0].attachment_count, 0);
        assert_eq!(incoming[0].image_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
