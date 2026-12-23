//! Minimal OpenAI v1 client for the Agent Chat backend.
//!
//! Uses `ureq` (synchronous HTTP/1.1 + rustls, no async runtime) so it reaches
//! both local `http://` model servers and remote `https://` endpoints without
//! introducing another executor. Everything blocks, which is why the
//! application runs it on GPUI's background executor instead of the UI thread.
//!
//! Shapes follow the OpenAI v1 API: `POST /v1/chat/completions` with
//! `stream: true` returns server-sent events (`data: {...}` chunks ending in
//! `data: [DONE]`); a JSON reply is returned whole.

mod probe;
mod sse;

pub use probe::detect_context_tokens;

use anyhow::{Result, anyhow, bail, ensure};
use std::io::Read;
use std::time::Duration;

/// Where and how the agent answers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// Base URL of the API, e.g. `http://127.0.0.1:8080/v1` or `https://api.openai.com/v1`.
    /// Empty means the backend is not configured.
    pub base_url: String,
    /// Model id; empty lets the server pick its default.
    pub model: String,
    /// Bearer token, when the endpoint expects one.
    pub api_key: Option<String>,
}

impl Config {
    pub fn is_configured(&self) -> bool {
        !self.base_url.trim().is_empty()
    }
}

/// Who said a chat message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

/// One tool the model asked to run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON arguments, assembled from the stream.
    pub arguments: String,
}

/// One function the caller offers to the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the tool's arguments.
    pub parameters: serde_json::Value,
}

/// One message of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// On an assistant message: the tool calls it requested.
    pub tool_calls: Vec<ToolCall>,
    /// On a tool result: the call this message answers.
    pub tool_call_id: Option<String>,
}

impl Default for Message {
    fn default() -> Self {
        Self {
            role: Role::System,
            content: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

/// What one turn of the conversation produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Turn {
    /// A text answer, already delivered through `on_delta`.
    Text,
    /// The model asked for tools; run them, append the results as tool
    /// messages and send the conversation again.
    Tools(Vec<ToolCall>),
}

/// Connection limits, so a wedged server cannot hold a task forever.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
/// Refuse to buffer a whole non-streamed reply past this.
const MAX_REPLY: usize = 8 * 1024 * 1024;

/// Validates a base URL and builds the full `/chat/completions` endpoint URL.
///
/// Accepts `http://` and `https://` URLs. A bare host serves `/v1/chat/completions`;
/// a path prefix is kept and `/chat/completions` is appended unless already present.
pub fn endpoint_url(base_url: &str) -> Result<String> {
    let trimmed = base_url.trim();
    ensure!(!trimmed.is_empty(), "Agent endpoint is not set");
    ensure!(
        !trimmed.bytes().any(|b| b == b'\r' || b == b'\n'),
        "Agent endpoint must not contain line breaks"
    );
    let uri: ureq::http::Uri = trimmed
        .parse()
        .map_err(|e| anyhow!("Invalid agent endpoint URL {trimmed:?}: {e}"))?;
    let scheme = uri
        .scheme_str()
        .filter(|s| *s == "http" || *s == "https")
        .ok_or_else(|| anyhow!("Agent endpoint URL must start with http:// or https://"))?;
    let authority = uri
        .authority()
        .filter(|a| !a.host().is_empty())
        .ok_or_else(|| anyhow!("Agent endpoint has no host"))?;

    let raw_path = uri.path().trim_matches('/');
    let path = if raw_path.is_empty() {
        "/v1/chat/completions".to_owned()
    } else if raw_path.ends_with("/chat/completions") || raw_path == "chat/completions" {
        format!("/{raw_path}")
    } else {
        format!("/{raw_path}/chat/completions")
    };
    Ok(format!("{scheme}://{authority}{path}"))
}

/// Sends `messages` and streams the answer through `on_delta`, which is
/// called with each slice of the reply as it arrives. Returning `false` from
/// `on_delta` stops reading the stream early (used for cancellation).
///
/// Blocks for the whole request; the caller decides which thread that is.
/// An error reply, a dead connection or a malformed stream all come back as
/// `Err`, never a panic. A turn that asks for tools comes back as
/// `Turn::Tools`; the caller runs them, appends `Role::Tool` results and
/// resends.
pub fn stream_chat(
    config: &Config,
    messages: &[Message],
    tools: &[ToolSpec],
    mut on_delta: impl FnMut(&str) -> bool,
) -> Result<Turn> {
    ensure!(config.is_configured(), "Agent endpoint is not set");
    ensure!(
        messages.iter().any(|m| m.role == Role::User),
        "A conversation needs at least one user message"
    );

    let url = endpoint_url(&config.base_url)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(READ_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();

    let mut req = agent
        .post(&url)
        .header("Accept", "text/event-stream, application/json")
        .header("Content-Type", "application/json");
    if let Some(key) = config
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        ensure!(
            !key.bytes().any(|b| b == b'\r' || b == b'\n'),
            "Agent API key must not contain line breaks"
        );
        req = req.header("Authorization", &format!("Bearer {key}"));
    }

    let body = request_body(config, messages, tools);
    let mut response = req
        .send(body.as_slice())
        .map_err(|e| anyhow!("Could not reach the agent endpoint: {e}"))?;

    let status = response.status().as_u16();
    let event_stream = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));

    if !(200..300).contains(&status) {
        let raw = read_capped(response.body_mut().as_reader(), MAX_REPLY)?;
        bail!("{}", error_message(status, &raw));
    }

    if event_stream {
        let calls = sse::stream(response.body_mut().as_reader(), &mut on_delta)?;
        return Ok(if calls.is_empty() {
            Turn::Text
        } else {
            Turn::Tools(calls)
        });
    }

    let raw = read_capped(response.body_mut().as_reader(), MAX_REPLY)?;
    let reply: serde_json::Value = serde_json::from_slice(&raw)?;
    if let Some(error) = reply.get("error") {
        let message = error
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("the request failed");
        bail!("{message}");
    }
    let message = reply
        .get("choices")
        .and_then(|choices| choices.as_array())
        .and_then(|choices| choices.iter().find_map(|choice| choice.get("message")));
    let tool_calls = message
        .and_then(|message| message.get("tool_calls"))
        .and_then(|calls| calls.as_array())
        .map(|calls| calls.iter().filter_map(tool_call).collect::<Vec<ToolCall>>())
        .unwrap_or_default();
    if !tool_calls.is_empty() {
        return Ok(Turn::Tools(tool_calls));
    }
    if let Some(text) = message
        .and_then(|message| message.get("content"))
        .and_then(|content| content.as_str())
    {
        let _ = on_delta(text);
    }
    Ok(Turn::Text)
}

/// Reads one `tool_calls` entry of a JSON reply.
fn tool_call(value: &serde_json::Value) -> Option<ToolCall> {
    let id = value.get("id").and_then(|id| id.as_str())?.to_owned();
    let function = value.get("function")?;
    let name = function.get("name").and_then(|name| name.as_str())?.to_owned();
    let arguments = function
        .get("arguments")
        .and_then(|arguments| arguments.as_str())
        .unwrap_or_default()
        .to_owned();
    Some(ToolCall {
        id,
        name,
        arguments,
    })
}

/// Builds the JSON request body: model, messages, tools and `stream: true`.
fn request_body(config: &Config, messages: &[Message], tools: &[ToolSpec]) -> Vec<u8> {
    let messages: Vec<serde_json::Value> = messages.iter().map(message_json).collect();
    let mut body = serde_json::json!({
        "messages": messages,
        "stream": true,
    });
    if !config.model.trim().is_empty() {
        // An empty model is left out so the server can pick its default.
        body["model"] = serde_json::json!(config.model);
    }
    if !tools.is_empty() {
        body["tools"] = serde_json::Value::Array(
            tools
                .iter()
                .map(|tool| {
                    serde_json::json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        },
                    })
                })
                .collect(),
        );
    }
    serde_json::to_vec(&body).expect("request body is valid JSON")
}

/// Serializes one message, carrying its tool calls or tool result when set.
fn message_json(message: &Message) -> serde_json::Value {
    let mut json = serde_json::json!({
        "role": message.role.as_str(),
        "content": message.content,
    });
    if !message.tool_calls.is_empty() {
        if message.content.is_empty() {
            json["content"] = serde_json::Value::Null;
        }
        json["tool_calls"] = serde_json::Value::Array(
            message
                .tool_calls
                .iter()
                .map(|call| {
                    serde_json::json!({
                        "id": call.id,
                        "type": "function",
                        "function": { "name": call.name, "arguments": call.arguments },
                    })
                })
                .collect(),
        );
    }
    if let Some(id) = &message.tool_call_id {
        json["tool_call_id"] = serde_json::json!(id);
    }
    json
}

/// Reads a whole body, refusing to grow past `limit`.
fn read_capped(mut reader: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(raw);
        }
        ensure!(
            raw.len().saturating_add(n) <= limit,
            "The server sent too much"
        );
        raw.extend_from_slice(&buf[..n]);
    }
}

/// Turns a non-2xx reply into something worth showing.
pub(crate) fn error_message(status: u16, body: &[u8]) -> String {
    if let Some(message) = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .as_ref()
        .and_then(|value| value.get("error"))
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .map(str::to_owned)
    {
        return format!("{message} (HTTP {status})");
    }
    let snippet = String::from_utf8_lossy(body);
    let snippet = snippet.trim();
    if snippet.is_empty() {
        return format!("HTTP {status}");
    }
    // Keep server text short enough to stay readable in the chat.
    let snippet: String = snippet.chars().take(300).collect();
    format!("HTTP {status}: {snippet}")
}

#[cfg(test)]
mod tests;
