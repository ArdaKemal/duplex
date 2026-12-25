//! What keeps a workspace going, whether or not a window is open: its connection, its
//! database, the watched project folders, notifications and the call you are in.
//!
//! While a window shows the workspace, its [`View`] hears about everything through [`Event`]s,
//! reads the database itself and tells the worker what it found. Without one, the worker reads
//! the few things it needs on its own.

use super::*;
use crate::{
    notifications::{Audience, Notifications},
    voice::Voice,
    watching::Watching,
    workspaces::Contents,
};
use async_lock::Mutex;
use duplex_chat::{IncomingMessage, ProjectFile, VoiceRoom};
use duplex_sync::{Changes, MemberInfo, Update};
use std::{path::PathBuf, sync::Arc};

/// One thing at a time uses the database, always in the background.
pub type Db = Arc<Mutex<Chat>>;

/// The most new messages to tell people about at once.
const NEWS: u32 = 50;

pub enum Event {
    Update(Update),
    /// The database has something new that did not come from the window.
    Recorded,
    Failed(String),
}

impl EventEmitter<Event> for Worker {}

pub struct Worker {
    pub id: Uuid,
    pub peer: PeerId,
    pub db: Db,
    pub db_path: Option<PathBuf>,
    pub chat_folder: PathBuf,
    pub store: duplex_files::Store,
    pub changes: Changes,
    connection: Option<network::Connection>,
    pub offline_member: Option<MemberInfo>,
    pub(crate) channels: Vec<Channel>,
    pub(crate) projects: Vec<Project>,
    pub watching: Watching,
    pub notifications: Notifications,
    pub voice: Entity<Voice>,
    /// Whether a window shows this workspace.
    attached: bool,
    refreshing: bool,
    refresh_again: bool,
}

/// What a worker needs to start.
pub struct Start {
    pub db: Chat,
    pub connection: Option<network::Connection>,
    pub updates: async_channel::Receiver<Update>,
    pub offline_member: Option<MemberInfo>,
}

impl Worker {
    /// Starts working in the background; `dir` is where the app keeps its files.
    pub fn new(
        start: Start,
        contents: &Contents,
        dir: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Self {
        let Start {
            db,
            connection,
            updates,
            offline_member,
        } = start;
        let changes = connection
            .as_ref()
            .map(|c| c.changes.clone())
            .unwrap_or_default();
        let (id, peer) = (db.workspace().0, db.peer());
        let notifications =
            Notifications::new(db.latest_seq().unwrap_or(0), &changes, &contents.snapshot);
        let rooms = contents.voice_rooms.clone();
        let voice = cx.new(|_| Voice::new(changes.clone(), peer, rooms, dir, id));
        cx.subscribe(&voice, |this, _, voice::Failed(error), cx| {
            this.fail(error.clone(), cx);
        })
        .detach();
        cx.spawn(async move |weak, cx| {
            while let Ok(update) = updates.recv().await {
                if weak
                    .update(cx, |worker, cx| worker.on_update(update, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            id,
            peer,
            db_path: db.db_path().map(std::path::Path::to_path_buf),
            chat_folder: db.chat_folder().to_owned(),
            store: db.files.clone(),
            db: Arc::new(Mutex::new(db)),
            changes,
            connection,
            offline_member,
            channels: contents.channels.clone(),
            projects: contents.snapshot.1.clone(),
            watching: Watching::start(cx),
            notifications,
            voice,
            attached: false,
            refreshing: false,
            refresh_again: false,
        }
    }

    /// Who you are in this workspace.
    pub fn member(&self) -> Option<MemberInfo> {
        if self.connection.is_none() {
            return self.offline_member.clone();
        }
        self.changes.local_member_info()
    }

    /// Hands over the connection, to close it when Duplex quits.
    pub fn disconnect(&mut self) -> Option<network::Connection> {
        self.connection.take()
    }

    /// Whether you still belong to the workspace.
    pub fn accessible(&self) -> bool {
        self.connection.is_none() || self.changes.local_user_id().is_some()
    }

    pub fn attached(&self) -> bool {
        self.attached
    }

    /// A window shows the workspace from now on.
    pub fn attach(&mut self) {
        self.attached = true;
    }

    /// No window shows the workspace anymore.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        self.attached = false;
        // The window may have closed before it looked at the latest changes.
        self.refresh(cx);
    }

    /// Takes over what the database holds now, and says if a project folder cannot be watched.
    pub fn know(
        &mut self,
        channels: Vec<Channel>,
        rooms: Vec<VoiceRoom>,
        projects: Vec<Project>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.channels = channels;
        self.projects = projects;
        self.voice
            .update(cx, |voice, cx| voice.set_rooms(rooms, cx));
        self.watching.follow(&self.projects)
    }

    pub(crate) fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        if self.attached {
            cx.emit(Event::Failed(error));
        } else {
            duplex_core::log_warn!("worker", "{error}");
        }
    }

    /// Something other than the window changed the database.
    pub(crate) fn recorded(&mut self, cx: &mut Context<Self>) {
        if self.attached {
            cx.emit(Event::Recorded);
        } else {
            self.refresh(cx);
        }
    }

    fn on_update(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Voice => self.voice.update(cx, |voice, cx| voice.drain_controls(cx)),
            Update::Presence => self.voice.update(cx, |voice, cx| voice.sync_presence(cx)),
            _ => {}
        }
        if self.attached {
            cx.emit(Event::Update(update));
            return;
        }
        match update {
            Update::Chat | Update::Governance => self.refresh(cx),
            // Nobody has a file open. Edits reach the file once they are saved.
            Update::LiveEdit => drop(self.changes.drain_live_edits()),
            Update::Presence | Update::Voice | Update::Relay => {}
        }
    }

    /// Looks at what is new while no window does.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            self.refresh_again = true;
            return;
        }
        self.refreshing = true;
        let db = self.db.clone();
        let after = self.notifications.last_seen_seq;
        let known = self.notifications.known_conflicts();
        let changes = self.changes.clone();
        let read = cx.background_spawn(async move {
            let mut db = db.lock().await;
            News::read(&mut db, after, |file| known.contains(file), &changes)
        });
        cx.spawn(async move |weak, cx| {
            let news = read.await;
            weak.update(cx, |worker, cx| {
                worker.refreshing = false;
                let again = std::mem::take(&mut worker.refresh_again);
                if worker.attached {
                    // A window opened meanwhile and tells people instead.
                    cx.emit(Event::Recorded);
                    return;
                }
                let mut more = false;
                match news {
                    Ok(news) => {
                        more = news.incoming.len() == NEWS as usize && worker.accessible();
                        worker.tell(news, cx);
                    }
                    Err(e) => worker.fail(format!("{e:#}"), cx),
                }
                if again || more {
                    worker.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn tell(&mut self, news: News, cx: &mut Context<Self>) {
        if let Some(error) = self.know(news.channels, news.rooms, news.projects, cx) {
            self.fail(error, cx);
        }
        if !self.accessible() {
            self.voice.update(cx, |voice, cx| voice.leave(cx));
            return;
        }
        let audience = Audience::away(desktop::settings(cx).notifications.clone());
        self.notify_incoming(&news.incoming, &audience, cx);
        self.notify_requests(&audience, cx);
        self.notifications.keep_conflicts(&news.conflicts);
        for file in &news.conflicts {
            self.notify_conflict(file, &audience, cx);
        }
    }
}

/// What matters while no window is open.
struct News {
    channels: Vec<Channel>,
    rooms: Vec<VoiceRoom>,
    projects: Vec<Project>,
    incoming: Vec<IncomingMessage>,
    /// Files with versions that someone has to choose from.
    conflicts: Vec<ProjectFile>,
}

impl News {
    fn read(
        db: &mut Chat,
        after: i64,
        known: impl Fn(&ProjectFile) -> bool,
        changes: &Changes,
    ) -> anyhow::Result<Self> {
        let projects = db.projects()?;
        let mut conflicts = Vec::new();
        for project in &projects {
            let mut files = db.project_files(project.id)?;
            files.retain(|file| file.conflict.is_some());
            for file in files {
                // One that people already know about could not be merged before either.
                if !known(&file)
                    && conflicts::can_auto_merge(&file)
                    && db.auto_merge(&file).unwrap_or(false)
                {
                    changes.wake();
                } else {
                    conflicts.push(file);
                }
            }
        }
        Ok(Self {
            channels: db.channels()?,
            rooms: db.voice_rooms()?,
            incoming: db.messages_since(after, NEWS)?,
            projects,
            conflicts,
        })
    }
}
