//! Best-effort, fast context-window detection for local and OpenAI-compatible servers.
//!
//! Probes runtime context length with a short timeout so compaction scales
//! automatically without manual configuration:
//! - llama.cpp (`GET /props` -> `default_generation_settings.n_ctx`)
//! - Ollama (`GET /api/ps` -> `context_length`, `POST /api/show` -> `*.context_length`)
//! - OpenAI-compatible (`GET /v1/models` -> `max_model_len` / `context_length` / `max_context_length` / `n_ctx`)

use super::{Config, endpoint_url, read_capped};
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROBE_BODY: usize = 512 * 1024;
const MIN_CTX: u32 = 4_096;
const MAX_CTX: u32 = 2_000_000;

/// Probes the configured endpoint for the active model's context window in tokens.
/// Returns `None` if the server is unreachable or does not advertise a context size.
pub fn detect_context_tokens(config: &Config) -> Option<u32> {
    if !config.is_configured() {
        return None;
    }
    let chat_url = endpoint_url(&config.base_url).ok()?;
    let uri: ureq::http::Uri = chat_url.parse().ok()?;
    let scheme = uri.scheme_str()?;
    let authority = uri.authority()?;
    let host = authority.host();
    let origin = format!("{scheme}://{authority}");
    let models_url = chat_url
        .strip_suffix("/chat/completions")
        .map(|base| format!("{base}/models"))?;

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(PROBE_TIMEOUT))
        .timeout_recv_response(Some(PROBE_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();

    let auth = config
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.bytes().any(|b| b == b'\r' || b == b'\n'))
        .map(|k| format!("Bearer {k}"));

    let model = config.model.trim();
    if is_local_host(host) {
        if let Some(v) = get_json(&agent, &format!("{origin}/props"), auth.as_deref())
            && let Some(n) = parse_llama_props(&v)
        {
            return Some(n);
        }
        if let Some(v) = get_json(&agent, &format!("{origin}/api/ps"), auth.as_deref())
            && let Some(n) = parse_ollama_ps(&v, model)
        {
            return Some(n);
        }
        if !model.is_empty() {
            let body = serde_json::json!({ "name": model });
            if let Some(v) = post_json(&agent, &format!("{origin}/api/show"), auth.as_deref(), &body)
                && let Some(n) = parse_ollama_show(&v)
            {
                return Some(n);
            }
        }
    }

    if let Some(v) = get_json(&agent, &models_url, auth.as_deref())
        && let Some(n) = parse_openai_models(&v, model)
    {
        return Some(n);
    }
    None
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

fn valid_ctx(n: u64) -> Option<u32> {
    if (MIN_CTX as u64..=MAX_CTX as u64).contains(&n) {
        u32::try_from(n).ok()
    } else {
        None
    }
}

fn get_json(agent: &ureq::Agent, url: &str, auth: Option<&str>) -> Option<serde_json::Value> {
    let mut req = agent.get(url).header("Accept", "application/json");
    if let Some(header) = auth {
        req = req.header("Authorization", header);
    }
    let mut resp = req.call().ok()?;
    if !(200..300).contains(&resp.status().as_u16()) {
        return None;
    }
    let raw = read_capped(resp.body_mut().as_reader(), MAX_PROBE_BODY).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn post_json(
    agent: &ureq::Agent,
    url: &str,
    auth: Option<&str>,
    body: &serde_json::Value,
) -> Option<serde_json::Value> {
    let mut req = agent
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json");
    if let Some(header) = auth {
        req = req.header("Authorization", header);
    }
    let bytes = serde_json::to_vec(body).ok()?;
    let mut resp = req.send(bytes.as_slice()).ok()?;
    if !(200..300).contains(&resp.status().as_u16()) {
        return None;
    }
    let raw = read_capped(resp.body_mut().as_reader(), MAX_PROBE_BODY).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub(crate) fn parse_llama_props(value: &serde_json::Value) -> Option<u32> {
    value
        .get("default_generation_settings")
        .and_then(|s| s.get("n_ctx"))
        .and_then(|v| v.as_u64())
        .and_then(valid_ctx)
        .or_else(|| value.get("n_ctx").and_then(|v| v.as_u64()).and_then(valid_ctx))
}

pub(crate) fn parse_ollama_ps(value: &serde_json::Value, model: &str) -> Option<u32> {
    let models = value.get("models")?.as_array()?;
    let matched = if model.is_empty() {
        models.first()
    } else {
        models
            .iter()
            .find(|m| {
                m.get("name").and_then(|v| v.as_str()) == Some(model)
                    || m.get("model").and_then(|v| v.as_str()) == Some(model)
            })
            .or_else(|| models.first())
    }?;
    matched
        .get("context_length")
        .and_then(|v| v.as_u64())
        .and_then(valid_ctx)
}

pub(crate) fn parse_ollama_show(value: &serde_json::Value) -> Option<u32> {
    if let Some(params) = value.get("parameters").and_then(|v| v.as_str()) {
        for line in params.lines() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("num_ctx")
                && let Some(n) = parts.next().and_then(|s| s.parse::<u64>().ok()).and_then(valid_ctx)
            {
                return Some(n);
            }
        }
    }
    value
        .get("model_info")
        .and_then(|v| v.as_object())?
        .iter()
        .find(|(k, _)| k.ends_with(".context_length"))
        .and_then(|(_, v)| v.as_u64())
        .and_then(valid_ctx)
}

pub(crate) fn parse_openai_models(value: &serde_json::Value, model: &str) -> Option<u32> {
    let list = value
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| value.get("models").and_then(|v| v.as_array()))?;
    let entry = if model.is_empty() {
        list.first()
    } else {
        list.iter()
            .find(|m| {
                m.get("id").and_then(|v| v.as_str()) == Some(model)
                    || m.get("name").and_then(|v| v.as_str()) == Some(model)
            })
            .or_else(|| (list.len() == 1).then(|| &list[0]))
    }?;
    for key in ["max_model_len", "context_length", "max_context_length", "n_ctx"] {
        if let Some(n) = entry.get(key).and_then(|v| v.as_u64()).and_then(valid_ctx) {
            return Some(n);
        }
    }
    entry
        .get("meta")
        .and_then(|m| m.get("n_ctx_train"))
        .and_then(|v| v.as_u64())
        .and_then(valid_ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_llama_cpp_props() {
        let v = serde_json::json!({
            "default_generation_settings": { "n_ctx": 32768 }
        });
        assert_eq!(parse_llama_props(&v), Some(32_768));
    }

    #[test]
    fn parses_ollama_ps_and_show() {
        let ps = serde_json::json!({
            "models": [
                { "name": "qwen2.5:14b", "context_length": 65536 }
            ]
        });
        assert_eq!(parse_ollama_ps(&ps, "qwen2.5:14b"), Some(65_536));

        let show = serde_json::json!({
            "parameters": "temperature 0.7\nnum_ctx 32768\n",
            "model_info": { "qwen2.context_length": 131072 }
        });
        // Explicit runtime `num_ctx` wins over model max.
        assert_eq!(parse_ollama_show(&show), Some(32_768));

        let show_info_only = serde_json::json!({
            "model_info": { "llama.context_length": 131072 }
        });
        assert_eq!(parse_ollama_show(&show_info_only), Some(131_072));
    }

    #[test]
    fn parses_openai_compatible_models() {
        let vllm = serde_json::json!({
            "data": [
                { "id": "other", "max_model_len": 8192 },
                { "id": "qwen3-32b", "max_model_len": 131072 }
            ]
        });
        assert_eq!(parse_openai_models(&vllm, "qwen3-32b"), Some(131_072));
        assert_eq!(parse_openai_models(&vllm, ""), Some(8_192));

        let openrouter = serde_json::json!({
            "data": [
                { "id": "anthropic/claude-sonnet", "context_length": 200000 }
            ]
        });
        assert_eq!(
            parse_openai_models(&openrouter, "anthropic/claude-sonnet"),
            Some(200_000)
        );
    }
}
