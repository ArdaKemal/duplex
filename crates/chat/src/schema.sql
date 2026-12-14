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
