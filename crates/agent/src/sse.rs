//! Server-sent event parsing for streamed chat completions.
//!
//! The OpenAI v1 API streams a completion as a sequence of `data: {...}`
//! frames separated by blank lines, ending with `data: [DONE]`. Frames are
//! parsed incrementally so a chunk can be handed out the moment it lands.

use anyhow::{Result, anyhow, ensure};
use std::io::Read;

/// Cap on a single SSE line so a malformed stream cannot exhaust memory.
const MAX_SSE_LINE: usize = 1024 * 1024;
/// Cap on simultaneous tool calls in one turn to prevent OOM from bogus indices.
const MAX_TOOL_CALLS: usize = 64;

/// Something a complete SSE frame said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SseEvent {
    /// A `data` frame carrying the JSON of one completion chunk.
    Data(String),
    /// The `data: [DONE]` marker that closes the stream.
    Done,
}

#[derive(Default)]
pub struct Parser {
    /// Bytes of the line being read.
    line: Vec<u8>,
    /// `data` payloads of the frame being read, joined with newlines.
    data: Vec<String>,
}

impl Parser {
    /// Feeds bytes and returns every event the chunk completed.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>> {
        let mut events = Vec::new();
        for &byte in chunk {
            if byte == b'\n' {
                let mut line = std::mem::take(&mut self.line);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.finish_line(&line, &mut events);
            } else {
                ensure!(
                    self.line.len() < MAX_SSE_LINE,
                    "SSE line exceeded maximum length"
                );
                self.line.push(byte);
            }
        }
        Ok(events)
    }

    fn finish_line(&mut self, line: &[u8], events: &mut Vec<SseEvent>) {
        if line.is_empty() {
            // A blank line ends the frame.
            if !self.data.is_empty() {
                let payload = self.data.join("\n");
                self.data.clear();
                if payload.trim() == "[DONE]" {
                    events.push(SseEvent::Done);
                } else {
                    events.push(SseEvent::Data(payload));
                }
            }
            return;
        }
        if let Some(rest) = line.strip_prefix(b"data:") {
            // One optional leading space belongs to the framing, not the data.
            let rest = rest.strip_prefix(b" ").unwrap_or(rest);
            self.data.push(String::from_utf8_lossy(rest).into_owned());
        }
        // Other fields (`event:`, `id:`, `retry:`, comments) carry nothing the
        // completion needs.
    }
}

/// Pulls answer slices out of an event-stream body until it ends, and returns
/// the tool calls the stream asked for, assembled across chunks.
///
/// A stream that stops without the `[DONE]` marker counts as complete: an
/// interrupted stream may simply end, per the API's own description.
pub fn stream(
    mut reader: impl Read,
    mut on_delta: impl FnMut(&str) -> bool,
) -> Result<Vec<super::ToolCall>> {
    let mut parser = Parser::default();
    let mut calls: Vec<super::ToolCall> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(calls);
        }
        for event in parser.feed(&buf[..n])? {
            match event {
                SseEvent::Done => return Ok(calls),
                SseEvent::Data(payload) => {
                    let chunk: serde_json::Value = serde_json::from_str(&payload)
                        .map_err(|e| anyhow!("Bad completion chunk: {e}"))?;
                    if let Some(error) = chunk.get("error") {
                        let message = error
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("the stream failed");
                        return Err(anyhow!("{message}"));
                    }
                    let choice = chunk
                        .get("choices")
                        .and_then(|choices| choices.as_array())
                        .and_then(|choices| choices.first());
                    let delta = choice.and_then(|choice| choice.get("delta"));
                    if let Some(text) =
                        delta.and_then(|delta| delta.get("content")).and_then(|c| c.as_str())
                    {
                        if !text.is_empty() && !on_delta(text) {
                            return Ok(Vec::new());
                        }
                    }
                    if let Some(items) =
                        delta.and_then(|delta| delta.get("tool_calls")).and_then(|t| t.as_array())
                    {
                        for item in items {
                            merge_tool_call(&mut calls, item)?;
                        }
                    }
                }
            }
        }
    }
}

/// Merges one streamed `tool_calls` delta into the calls assembled so far.
/// The `index` says which call the piece belongs to; `id`, `name` and
/// argument fragments arrive across chunks and are joined in order.
fn merge_tool_call(calls: &mut Vec<super::ToolCall>, item: &serde_json::Value) -> Result<()> {
    let index = item
        .get("index")
        .and_then(|index| index.as_u64())
        .unwrap_or(calls.len() as u64) as usize;
    ensure!(
        index < MAX_TOOL_CALLS,
        "Tool call index {index} exceeds limit"
    );
    while calls.len() <= index {
        calls.push(super::ToolCall::default());
    }
    let call = &mut calls[index];
    if let Some(id) = item
        .get("id")
        .and_then(|id| id.as_str())
        .filter(|id| !id.is_empty())
    {
        call.id = id.to_owned();
    }
    let function = item.get("function");
    if let Some(name) = function
        .and_then(|f| f.get("name"))
        .and_then(|n| n.as_str())
        .filter(|n| !n.is_empty())
    {
        call.name = name.to_owned();
    }
    if let Some(args) = function
        .and_then(|f| f.get("arguments"))
        .and_then(|a| a.as_str())
    {
        call.arguments.push_str(args);
    }
    Ok(())
}
