//! The original database stays in place. Each additional workspace owns a directory
//! named by its authenticated workspace ID, including its device key and file cache.
use super::*;
use anyhow::{Context as _, Result, ensure};
use duplex_sync::{Identity, Update};
use std::{fs, path::Path};

pub(super) const FOLDER: &str = "workspaces";
pub(super) const LAST: &str = "active-workspace";

/// A workspace that is ready to run.
pub struct Loaded {
    pub start: worker::Start,
    pub contents: Contents,
    pub error: Option<String>,
}

/// What a window shows of a workspace first.
pub struct Contents {
    pub channels: Vec<Channel>,
    pub messages: Vec<Message>,
    pub snapshot: project_sync::Snapshot,
    pub voice_rooms: Vec<duplex_chat::VoiceRoom>,
    /// When someone last had it open, as a Unix timestamp.
    pub last_online_at: Option<i64>,
}

impl Contents {
    /// Someone has the workspace open from now on.
    pub fn read(db: &Chat) -> Result<Self> {
        let channels = db.channels()?;
        let channel = channels.first().context("Missing workspace channel")?;
        let messages = db.history(channel.id, None, 50)?;
        let last_online_at = db
            .get_local_state("last_online_at")
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok());
        let now = jiff::Timestamp::now().as_second();
        let _ = db.set_local_state("last_online_at", &now.to_string());
        Ok(Self {
            snapshot: project_sync::load_project_snapshot(db)?,
            voice_rooms: db.voice_rooms()?,
            channels,
            messages,
            last_online_at,
        })
    }
}

impl Loaded {
    pub(super) fn read(
        db: Chat,
        connection: Option<network::Connection>,
        updates: async_channel::Receiver<Update>,
    ) -> Result<Self> {
        Ok(Self {
            contents: Contents::read(&db)?,
            start: worker::Start {
                db,
                connection,
                updates,
                offline_member: None,
            },
            error: None,
        })
    }
}

pub(super) fn load(
    dir: &Path,
    expected: Option<Uuid>,
    executor: BackgroundExecutor,
) -> Result<Option<Loaded>> {
    let path = dir.join(DATABASE);
    if !path.is_file() {
        return Ok(None);
    }
    let db = Chat::open(path)?;
    // During approval, the isolated database still has its temporary genesis ID.
    if expected.is_some_and(|id| db.workspace().0 != id) {
        return Ok(None);
    }
    let member = match db.stored_governance()? {
        Some(ledger) => {
            ensure!(
                ledger.state().workspace_id == db.workspace().0,
                "Workspace identity mismatch"
            );
            let key = dir.join("identity.pk8");
            ensure!(key.is_file(), "Missing local device key");
            let identity = Identity::load(&key)?;
            let Some(member) = ledger.state().member_by_device(&identity.public_key()) else {
                return Ok(None);
            };
            Some(member.clone())
        }
        // Only the original database may predate signed workspace membership.
        None if expected.is_none() => None,
        None => return Ok(None),
    };
    // Unbounded: dropping an update can hide a message until the next refresh.
    let (tx, updates) = async_channel::unbounded();
    let (connection, error) = match network::start(dir, expected.is_none(), executor, tx) {
        Ok(connection) => (Some(connection), None),
        Err(e) => (None, Some(format!("Peer connection failed - {e:#}"))),
    };
    let mut loaded = Loaded::read(db, connection, updates)?;
    loaded.start.offline_member = member;
    loaded.error = error;
    Ok(Some(loaded))
}

pub(super) fn discover(root: &Path) -> Result<Vec<(PathBuf, Option<Uuid>)>> {
    let folder = root.join(FOLDER);
    fs::create_dir_all(&folder)?;
    let mut dirs = Vec::new();
    if root.join(DATABASE).is_file() {
        dirs.push((root.to_owned(), None));
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Ok(id) = Uuid::parse_str(&entry.file_name().to_string_lossy())
        {
            dirs.push((entry.path(), Some(id)));
        }
    }
    let last = fs::read_to_string(root.join(LAST))
        .ok()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    dirs.sort_by_key(|(_, id)| (*id != last, *id));
    Ok(dirs)
}

pub(super) fn create(root: &Path, name: &str, owner: &str) -> Result<(PathBuf, Uuid)> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 64,
        "Enter a name of 1–64 characters"
    );
    let folder = root.join(FOLDER);
    fs::create_dir_all(&folder)?;
    let staging = folder.join(format!("new-{}", Uuid::new_v4()));
    fs::create_dir(&staging)?;
    let id = {
        let mut db = Chat::open(staging.join(DATABASE))?;
        db.set_workspace_name(name)?;
        let identity = Identity::load(&staging.join("identity.pk8"))?;
        let device_name = ["COMPUTERNAME", "HOSTNAME"]
            .iter()
            .find_map(|var| {
                std::env::var(var)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or_else(|| "Primary device".to_owned());
        db.ensure_governance(identity.signer(), owner, &device_name)?;
        db.workspace().0
    };
    let dir = folder.join(id.to_string());
    fs::rename(staging, &dir)?;
    Ok((dir, id))
}

pub(super) fn prepare_join(root: &Path, id: Uuid) -> Result<PathBuf> {
    let dir = root.join(FOLDER).join(id.to_string());
    fs::create_dir_all(&dir)?;
    let path = dir.join(DATABASE);
    let pending = dir.join("pending");
    if path.exists() {
        let db = Chat::open(path)?;
        ensure!(
            db.workspace().0 != id,
            "This workspace is already on this device"
        );
        ensure!(
            fs::read_to_string(&pending)? == db.workspace().0.to_string(),
            "Workspace directory already in use"
        );
    } else {
        let db = Chat::open(path)?;
        fs::write(pending, db.workspace().0.to_string())?;
    }
    Ok(dir)
}
