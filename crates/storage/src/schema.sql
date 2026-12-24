CREATE TABLE IF NOT EXISTS local (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    workspace BLOB NOT NULL,
    peer BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS projects (
    id BLOB PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE
);
CREATE TABLE IF NOT EXISTS channels (
    id BLOB PRIMARY KEY NOT NULL,
    name TEXT NOT NULL COLLATE NOCASE,
    project BLOB REFERENCES projects(id),
    is_default INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS channel_names ON channels(ifnull(project, x''), name);
CREATE UNIQUE INDEX IF NOT EXISTS defaults_per_scope ON channels(ifnull(project, x'')) WHERE is_default;
CREATE TABLE IF NOT EXISTS channel_meta (
    channel BLOB PRIMARY KEY NOT NULL REFERENCES channels(id),
    stamp INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    deleted_stamp INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id BLOB UNIQUE NOT NULL,
    channel BLOB NOT NULL REFERENCES channels(id),
    author BLOB NOT NULL,
    body TEXT NOT NULL,
    reply BLOB,
    created INTEGER NOT NULL DEFAULT(unixepoch()),
    edited INTEGER,
    deleted INTEGER,
    UNIQUE(channel,id),
    FOREIGN KEY(channel,reply) REFERENCES messages(channel,id)
);
CREATE INDEX IF NOT EXISTS history ON messages(channel,seq);
CREATE TABLE IF NOT EXISTS attachments (
    message BLOB NOT NULL REFERENCES messages(id),
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    hash BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS by_message ON attachments(message);

-- Journal references retain no stale body or deleted attachment data.
CREATE TABLE IF NOT EXISTS changes (
    revision INTEGER PRIMARY KEY AUTOINCREMENT,
    channel BLOB NOT NULL REFERENCES channels(id),
    message BLOB REFERENCES messages(id)
);
CREATE INDEX IF NOT EXISTS message_changes ON changes(message,revision) WHERE message IS NOT NULL;
CREATE TABLE IF NOT EXISTS received (
    peer BLOB PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS channel_created AFTER INSERT ON channels BEGIN
    INSERT INTO changes(channel) VALUES(new.id);
END;
CREATE TRIGGER IF NOT EXISTS message_created AFTER INSERT ON messages
WHEN new.author=(SELECT peer FROM local) BEGIN
    INSERT INTO changes(channel,message) VALUES(new.channel,new.id);
END;
CREATE TRIGGER IF NOT EXISTS message_changed AFTER UPDATE ON messages
WHEN new.author=(SELECT peer FROM local) BEGIN
    INSERT INTO changes(channel,message) VALUES(new.channel,new.id);
END;
CREATE TABLE IF NOT EXISTS peer_workspaces (
    peer BLOB PRIMARY KEY NOT NULL,
    workspace BLOB NOT NULL
);

-- The parent can arrive later over an independent connection.
CREATE TABLE IF NOT EXISTS waiting_replies (
    child BLOB PRIMARY KEY NOT NULL REFERENCES messages(id),
    parent BLOB NOT NULL,
    channel BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS waiting_parent ON waiting_replies(parent,channel);
CREATE TRIGGER IF NOT EXISTS resolve_replies AFTER INSERT ON messages BEGIN
    UPDATE messages SET reply=new.id WHERE id IN (
        SELECT child FROM waiting_replies WHERE parent=new.id AND channel=new.channel
    );
    DELETE FROM waiting_replies WHERE parent=new.id AND channel=new.channel;
END;
CREATE INDEX IF NOT EXISTS by_hash ON attachments(hash,message);
CREATE TABLE IF NOT EXISTS chat_images (
    message BLOB NOT NULL REFERENCES messages(id),
    format TEXT NOT NULL,
    size INTEGER NOT NULL,
    hash BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS images_by_message ON chat_images(message);
CREATE INDEX IF NOT EXISTS images_by_hash ON chat_images(hash,message);
-- The stamp orders renames, so peers settle on the same name in any arrival order.
-- Zero means no stamp yet, as with names from before stamps.
CREATE TABLE IF NOT EXISTS workspace_meta (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    name TEXT NOT NULL DEFAULT 'Duplex',
    stamp INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS project_meta (
    project BLOB PRIMARY KEY NOT NULL REFERENCES projects(id),
    badge TEXT NOT NULL DEFAULT '',
    stamp INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    deleted_stamp INTEGER NOT NULL DEFAULT 0,
    name_stamp INTEGER NOT NULL DEFAULT 0,
    position INTEGER,
    position_stamp INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS project_settings (
    project BLOB PRIMARY KEY NOT NULL REFERENCES projects(id),
    root_dir TEXT,
    exclusions TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS project_files (
    project BLOB NOT NULL REFERENCES projects(id),
    path TEXT NOT NULL,
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    modified INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    author BLOB NOT NULL,
    heads TEXT,
    moved_to TEXT,
    PRIMARY KEY (project, path)
);
CREATE INDEX IF NOT EXISTS project_files_by_hash ON project_files(hash);
CREATE TABLE IF NOT EXISTS local_file_state (
    project BLOB NOT NULL REFERENCES projects(id),
    path TEXT NOT NULL,
    base_hash BLOB,
    base_clock TEXT,
    conflict_hash BLOB,
    conflict_size INTEGER,
    conflict_author BLOB,
    PRIMARY KEY (project, path)
);
CREATE TABLE IF NOT EXISTS meta_changes (
    revision INTEGER PRIMARY KEY REFERENCES changes(revision),
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    stamp INTEGER NOT NULL DEFAULT 0
);

-- Only the latest signed body for a message is retained. Older revision
-- slots keep an author-signed reference to its ID, including after deletion.
CREATE TABLE IF NOT EXISTS forwarded (
    peer BLOB NOT NULL,
    revision INTEGER NOT NULL,
    message BLOB,
    slot_signature BLOB NOT NULL,
    snapshot INTEGER,
    payload BLOB,
    signature BLOB,
    PRIMARY KEY(peer, revision)
);
CREATE UNIQUE INDEX IF NOT EXISTS forwarded_current ON forwarded(peer,message)
    WHERE message IS NOT NULL AND payload IS NOT NULL;
CREATE TABLE IF NOT EXISTS file_bases (
    id INTEGER PRIMARY KEY,
    project BLOB NOT NULL,
    path TEXT NOT NULL,
    hash BLOB NOT NULL,
    size INTEGER NOT NULL,
    clock TEXT NOT NULL,
    UNIQUE(project, path, clock)
);
CREATE INDEX IF NOT EXISTS file_bases_by_path ON file_bases(project, path, id);
