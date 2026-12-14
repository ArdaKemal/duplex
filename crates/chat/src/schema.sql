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
