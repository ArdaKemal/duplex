//! Chat & attachment tools backed by the shared [`Runner`] SQLite handle.
//!
//! Multi-message listings keep compact previews, while passing `seq` (and
//! optional `char_offset`) to `read_chat` reads any message's full body cleanly.

use super::{
    Runner, Scope, clip_chars, format_ts_short, local_tz, opt_i64, opt_str, opt_u32, short_hash,
};
use duplex_agent::ToolSpec;
use duplex_core::{Channel, ChannelId};
use std::collections::HashMap;

/// Page size when reading a single full message via `read_chat(seq=...)`.
const FULL_MESSAGE_PAGE_BYTES: usize = super::MAX_TOOL_OUTPUT_BYTES - 512;

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "list_channels".into(),
            description: "List active chat channels with message counts and latest seq/time.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": [],
            }),
        },
        ToolSpec {
            name: "read_chat".into(),
            description: "Read channel messages (newest first), or pass seq (+ char_offset) to read one message in full.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "channel": { "type": "string" },
                    "seq": { "type": "integer" },
                    "char_offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "before_seq": { "type": "integer" },
                    "after_seq": { "type": "integer" },
                },
                "required": [],
            }),
        },
        ToolSpec {
            name: "search_chat".into(),
            description: "Substring search across non-deleted chat messages.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "channel": { "type": "string" },
                    "limit": { "type": "integer" },
                },
                "required": ["query"],
            }),
        },
        ToolSpec {
            name: "list_attachments".into(),
            description: "List shared chat files and images with size, hash, and cache status.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "channel": { "type": "string" },
                    "limit": { "type": "integer" },
                },
                "required": [],
            }),
        },
    ]
}

fn resolve_from<'a>(
    channels: &'a [Channel],
    scope: &Scope,
    spec: Option<&str>,
) -> Result<&'a Channel, String> {
    if channels.is_empty() {
        return Err("No chat channels exist.".into());
    }
    if let Some(target) = spec {
        let lower = target.to_lowercase();
        if let Some(ch) = channels
            .iter()
            .find(|c| c.name.to_lowercase() == lower || c.id.0.to_string() == target)
        {
            return Ok(ch);
        }
        return Err(format!("Channel not found: {target}"));
    }
    if let Some(pid) = scope.project_id
        && let Some(ch) = channels.iter().find(|c| c.project == Some(pid))
    {
        return Ok(ch);
    }
    channels
        .iter()
        .find(|c| c.project.is_none() && c.is_default)
        .ok_or_else(|| "No default channel found.".into())
}

pub(super) fn list_channels(runner: &mut Runner<'_>) -> String {
    let db = match runner.chat() {
        Ok(db) => db,
        Err(e) => return e,
    };
    let stats = match db.channel_stats() {
        Ok(stats) => stats,
        Err(e) => return format!("Could not read channels: {e}"),
    };
    if stats.is_empty() {
        return "No active channels.".into();
    }
    let mut out = format!("{} channel(s) (tz {}):\n", stats.len(), local_tz());
    for s in stats {
        let kind = if s.channel.project.is_some() {
            " [project]"
        } else if s.channel.is_default {
            " [default]"
        } else {
            ""
        };
        let latest = s
            .last_created
            .map(format_ts_short)
            .unwrap_or_else(|| "empty".into());
        out.push_str(&format!(
            "- #{}{kind}: {} msgs (last_seq={}, {latest})\n",
            s.channel.name, s.message_count, s.last_seq
        ));
    }
    out
}

pub(super) fn read_chat(runner: &mut Runner<'_>, args: &serde_json::Value) -> String {
    let scope = runner.scope;
    let db = match runner.chat() {
        Ok(db) => db,
        Err(e) => return e,
    };
    let channels = match db.channels() {
        Ok(c) => c,
        Err(e) => return format!("Could not list channels: {e}"),
    };
    let channel = match resolve_from(&channels, scope, opt_str(args, "channel")) {
        Ok(ch) => ch,
        Err(e) => return e,
    };

    if let Some(seq) = opt_i64(args, "seq") {
        let char_offset = opt_u32(args, "char_offset", 0, 1_000_000) as usize;
        return match db.message_by_seq(channel.id, seq) {
            Ok(Some(m)) => format_single_message(scope, &channel.name, &m, char_offset),
            Ok(None) => format!("Message seq {seq} not found in #{}.", channel.name),
            Err(e) => format!("Could not read message: {e}"),
        };
    }

    let limit = opt_u32(args, "limit", 15, 50).max(1);
    let offset = opt_u32(args, "offset", 0, 10_000);
    let before_seq = opt_i64(args, "before_seq");
    let after_seq = opt_i64(args, "after_seq");
    let messages = match db.read_messages(channel.id, before_seq, after_seq, offset, limit) {
        Ok(msgs) => msgs,
        Err(e) => return format!("Could not read messages: {e}"),
    };
    if messages.is_empty() {
        return format!("No messages matched in #{}.", channel.name);
    }
    let mut out = format!(
        "#{} ({} msg(s), newest first, offset {offset}, tz {}):\n",
        channel.name,
        messages.len(),
        local_tz()
    );
    for m in messages {
        let author = scope.peer_label(m.author);
        let ts = format_ts_short(m.created);
        if m.deleted.is_some() {
            out.push_str(&format!("[{}] {ts} {author}: (deleted)\n", m.seq));
            continue;
        }
        let mut flags = String::new();
        if m.reply.is_some() {
            flags.push_str(" [reply]");
        }
        if m.edited.is_some() {
            flags.push_str(" (edited)");
        }
        let preview = clip_chars(&m.body, 400);
        let more_hint = if m.body.chars().count() > 400 {
            format!(" (pass seq={} for full text)", m.seq)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "[{}] {ts} {author}{flags}: {preview}{more_hint}\n",
            m.seq
        ));
        if !m.attachments.is_empty() {
            let files: Vec<String> = m
                .attachments
                .iter()
                .map(|a| format!("{} ({}B)", a.name, a.size))
                .collect();
            out.push_str(&format!("  files: {}\n", files.join(", ")));
        }
        if !m.images.is_empty() {
            out.push_str(&format!("  images: {}\n", m.images.len()));
        }
    }
    out
}

fn format_single_message(
    scope: &Scope,
    channel_name: &str,
    m: &duplex_chat::Message,
    char_offset: usize,
) -> String {
    let author = scope.peer_label(m.author);
    let ts = format_ts_short(m.created);
    if m.deleted.is_some() {
        return format!("#{channel_name} [{}] {ts} {author}: (deleted)", m.seq);
    }
    let start_byte = m
        .body
        .char_indices()
        .nth(char_offset)
        .map(|(i, _)| i)
        .unwrap_or(m.body.len());
    let rest = &m.body[start_byte..];
    let take_bytes = rest.floor_char_boundary(FULL_MESSAGE_PAGE_BYTES.min(rest.len()));
    let chunk = &rest[..take_bytes];
    let more = take_bytes < rest.len();
    let mut out = format!(
        "#{channel_name} [{}] {ts} ({}) {author}:\n{chunk}",
        m.seq,
        local_tz()
    );
    if more {
        let next_offset = char_offset + chunk.chars().count();
        out.push_str(&format!(
            "\n(pass seq={}, char_offset={next_offset} for more)",
            m.seq
        ));
    }
    if !m.attachments.is_empty() {
        let files: Vec<String> = m
            .attachments
            .iter()
            .map(|a| format!("{} ({}B)", a.name, a.size))
            .collect();
        out.push_str(&format!("\nfiles: {}", files.join(", ")));
    }
    if !m.images.is_empty() {
        out.push_str(&format!("\nimages: {}", m.images.len()));
    }
    out
}

pub(super) fn search_chat(runner: &mut Runner<'_>, args: &serde_json::Value) -> String {
    let scope = runner.scope;
    let Some(query) = opt_str(args, "query") else {
        return "Missing query argument.".into();
    };
    let db = match runner.chat() {
        Ok(db) => db,
        Err(e) => return e,
    };
    let channels = match db.channels() {
        Ok(c) => c,
        Err(e) => return format!("Could not list channels: {e}"),
    };
    let filter = match opt_str(args, "channel") {
        Some(spec) => match resolve_from(&channels, scope, Some(spec)) {
            Ok(ch) => Some(ch.id),
            Err(e) => return e,
        },
        None => None,
    };
    let limit = opt_u32(args, "limit", 20, 50).max(1);
    let hits = match db.search_messages(query, filter, limit) {
        Ok(hits) => hits,
        Err(e) => return format!("Could not search chat: {e}"),
    };
    if hits.is_empty() {
        return format!("No chat messages matched \"{query}\".");
    }
    let names: HashMap<ChannelId, &str> =
        channels.iter().map(|c| (c.id, c.name.as_str())).collect();
    let mut out = format!(
        "{} hit(s) for \"{query}\" (tz {}):\n",
        hits.len(),
        local_tz()
    );
    for h in hits {
        let cname = names.get(&h.channel).copied().unwrap_or("channel");
        out.push_str(&format!(
            "- #{cname} [{}] {} {}: {}\n",
            h.seq,
            format_ts_short(h.created),
            scope.peer_label(h.author),
            clip_chars(&h.body, 160)
        ));
    }
    out
}

pub(super) fn list_attachments(runner: &mut Runner<'_>, args: &serde_json::Value) -> String {
    let scope = runner.scope;
    let db = match runner.chat() {
        Ok(db) => db,
        Err(e) => return e,
    };
    let channels = match db.channels() {
        Ok(c) => c,
        Err(e) => return format!("Could not list channels: {e}"),
    };
    let filter = match opt_str(args, "channel") {
        Some(spec) => match resolve_from(&channels, scope, Some(spec)) {
            Ok(ch) => Some(ch.id),
            Err(e) => return e,
        },
        None => None,
    };
    let limit = opt_u32(args, "limit", 25, 50).max(1);
    let items = match db.list_attachments(filter, limit) {
        Ok(items) => items,
        Err(e) => return format!("Could not list attachments: {e}"),
    };
    if items.is_empty() {
        return "No attachments or images found.".into();
    }
    let names: HashMap<ChannelId, &str> =
        channels.iter().map(|c| (c.id, c.name.as_str())).collect();
    let mut out = format!("{} attachment(s) (tz {}):\n", items.len(), local_tz());
    for item in items {
        let cname = names.get(&item.channel).copied().unwrap_or("channel");
        let status = if item.is_image {
            "image"
        } else if item.cached {
            "cached"
        } else {
            "remote"
        };
        let hex = item.hash.to_hex();
        out.push_str(&format!(
            "- {} ({status}, {}B, {}) in #{cname} [{}] by {} {}\n",
            item.name,
            item.size,
            short_hash(hex.as_str()),
            item.seq,
            scope.peer_label(item.author),
            format_ts_short(item.created),
        ));
    }
    out
}
