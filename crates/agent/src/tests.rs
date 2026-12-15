//! Tests for the `ureq`-backed OpenAI v1 agent client: URL validation,
//! serialization, SSE parsing, and whole requests against a loopback server.

use super::{Config, Message, Role, ToolCall, Turn, endpoint_url, stream_chat};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

#[test]
fn endpoint_urls_normalize_schemes_hosts_ipv6_and_paths() {
    assert_eq!(
        endpoint_url("http://127.0.0.1:8080").unwrap(),
        "http://127.0.0.1:8080/v1/chat/completions"
    );
    assert_eq!(
        endpoint_url("http://127.0.0.2:9000/api/v1/").unwrap(),
        "http://127.0.0.2:9000/api/v1/chat/completions"
    );
    assert_eq!(
        endpoint_url("https://api.openai.com/v1").unwrap(),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(
        endpoint_url("https://api.openai.com/v1/chat/completions").unwrap(),
        "https://api.openai.com/v1/chat/completions"
    );
    assert_eq!(
        endpoint_url("http://[::1]").unwrap(),
        "http://[::1]/v1/chat/completions"
    );
    assert_eq!(
        endpoint_url("http://[::1]:8080/v1").unwrap(),
        "http://[::1]:8080/v1/chat/completions"
    );

    assert!(endpoint_url("ftp://example.com/v1").is_err());
    assert!(endpoint_url("not-a-url").is_err());
    assert!(endpoint_url("http://127.0.0.1:8080/v1\r\nX-Injected: 1").is_err());
}

#[test]
fn request_body_follows_the_v1_shape() {
    let config = Config {
        base_url: "http://127.0.0.1:8080/v1".into(),
        model: "local-model".into(),
        api_key: Some("secret".into()),
    };
    let messages = vec![
        Message {
            role: Role::System,
            content: "You are helpful.".into(),
            ..Default::default()
        },
        Message {
            role: Role::User,
            content: "Hello".into(),
            ..Default::default()
        },
    ];
    let body: serde_json::Value =
        serde_json::from_slice(&super::request_body(&config, &messages, &[])).unwrap();
    assert_eq!(body["model"], "local-model");
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"], "Hello");
    assert!(body.get("tools").is_none());

    // An empty model is left out so the server can pick its default.
    let no_model = Config {
        model: String::new(),
        ..config.clone()
    };
    let body = serde_json::from_slice::<serde_json::Value>(&super::request_body(
        &no_model,
        &messages,
        &[],
    ))
    .unwrap();
    assert!(body.get("model").is_none());
}

#[test]
fn tool_specs_and_tool_messages_serialize() {
    let config = Config::default();
    let tools = vec![super::ToolSpec {
        name: "read_file".into(),
        description: "Read a project file.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
        }),
    }];
    let body = serde_json::from_slice::<serde_json::Value>(&super::request_body(
        &config,
        &[],
        &tools,
    ))
    .unwrap();
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "read_file");
    assert_eq!(
        body["tools"][0]["function"]["parameters"]["required"][0],
        "path"
    );

    // An assistant turn with tool calls carries null content when empty,
    // preserves text when present, and a tool result carries its call id.
    let messages = vec![
        Message {
            role: Role::Assistant,
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                arguments: "{\"path\": \"a.rs\"}".into(),
            }],
            ..Default::default()
        },
        Message {
            role: Role::Assistant,
            content: "Checking a.rs".into(),
            tool_calls: vec![ToolCall {
                id: "c2".into(),
                name: "read_file".into(),
                arguments: "{\"path\": \"b.rs\"}".into(),
            }],
            ..Default::default()
        },
        Message {
            role: Role::Tool,
            content: "file text".into(),
            tool_call_id: Some("c1".into()),
            ..Default::default()
        },
    ];
    let body = serde_json::from_slice::<serde_json::Value>(&super::request_body(
        &config,
        &messages,
        &[],
    ))
    .unwrap();
    assert_eq!(body["messages"][0]["role"], "assistant");
    assert!(body["messages"][0]["content"].is_null());
    assert_eq!(
        body["messages"][0]["tool_calls"][0]["function"]["name"],
        "read_file"
    );
    assert_eq!(body["messages"][1]["content"], "Checking a.rs");
    assert_eq!(body["messages"][2]["role"], "tool");
    assert_eq!(body["messages"][2]["tool_call_id"], "c1");
    assert_eq!(body["messages"][2]["content"], "file text");
}

#[test]
fn sse_frames_split_on_blank_lines_and_end_at_done() {
    let mut parser = super::sse::Parser::default();
    let wire = b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\ndata: [DONE]\n\n";
    let events: Vec<_> = wire
        .chunks(11)
        .flat_map(|part| parser.feed(part).unwrap())
        .collect();
    assert_eq!(events.len(), 2);
    match &events[0] {
        super::sse::SseEvent::Data(payload) => assert!(payload.contains("Hi")),
        other => panic!("expected a data frame, got {other:?}"),
    }
    assert_eq!(events[1], super::sse::SseEvent::Done);
}

#[test]
fn sse_handles_crlf_and_multiline_data() {
    let mut parser = super::sse::Parser::default();
    let events = parser.feed(b"data: {\"a\":\r\ndata: 1}\r\n\r\n").unwrap();
    assert_eq!(
        events,
        vec![super::sse::SseEvent::Data("{\"a\":\n1}".into())]
    );
}

#[test]
fn error_bodies_surface_their_message() {
    let message = super::error_message(
        401,
        b"{\"error\":{\"message\":\"Invalid key\",\"type\":\"auth\"}}",
    );
    assert!(message.contains("Invalid key"));
    assert!(message.contains("401"));

    let plain = super::error_message(500, b"boom");
    assert!(plain.contains("boom"));

    let empty = super::error_message(503, b"");
    assert_eq!(empty, "HTTP 503");
}

/// Reads a single HTTP request from `socket`, then runs `respond`.
fn fake_server_with(
    respond: impl FnOnce(&mut std::net::TcpStream) + Send + 'static,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = socket.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            request.extend_from_slice(&buf[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let header_len = end + 4;
                let length = String::from_utf8_lossy(&request[..header_len])
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .starts_with("content-length:")
                            .then(|| line["content-length:".len()..].trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if request.len() >= header_len + length {
                    break;
                }
            }
        }
        respond(&mut socket);
    });
    (port, handle)
}

fn fake_server(response: Vec<u8>) -> (u16, thread::JoinHandle<()>) {
    fake_server_with(move |socket| {
        socket.write_all(&response).unwrap();
        socket.flush().unwrap();
    })
}

fn config_for(port: u16) -> Config {
    Config {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: String::new(),
        api_key: None,
    }
}

fn conversation() -> Vec<Message> {
    vec![
        Message {
            role: Role::System,
            content: "Be brief.".into(),
            ..Default::default()
        },
        Message {
            role: Role::User,
            content: "Say hi".into(),
            ..Default::default()
        },
    ]
}

fn sse_wire(payload: &str) -> Vec<u8> {
    let mut wire = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    for piece in payload.as_bytes().chunks(11) {
        wire.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
        wire.extend_from_slice(piece);
        wire.extend_from_slice(b"\r\n");
    }
    wire.extend_from_slice(b"0\r\n\r\n");
    wire
}

#[test]
fn streamed_answers_arrive_across_multiple_packets() {
    let (port, server) = fake_server_with(|socket| {
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
            .unwrap();
        socket.flush().unwrap();
        let chunks = [
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
            "data: [DONE]\n\n",
        ];
        for chunk in chunks {
            thread::sleep(Duration::from_millis(15));
            let frame = format!("{:x}\r\n{}\r\n", chunk.len(), chunk);
            socket.write_all(frame.as_bytes()).unwrap();
            socket.flush().unwrap();
        }
        socket.write_all(b"0\r\n\r\n").unwrap();
        socket.flush().unwrap();
    });
    let mut seen = Vec::new();
    let turn = stream_chat(&config_for(port), &conversation(), &[], |text| {
        seen.push(text.to_owned());
        true
    })
    .unwrap();
    server.join().unwrap();
    assert_eq!(turn, Turn::Text);
    assert_eq!(seen, vec!["Hello", " world"]);
}

#[test]
fn streamed_tool_calls_are_assembled_and_ignore_empty_followups() {
    let frame = |choice: serde_json::Value| {
        format!(
            "data: {}\n\n",
            serde_json::to_string(&serde_json::json!({"choices": [choice]})).unwrap()
        )
    };
    let mut payload = String::new();
    payload.push_str(&frame(serde_json::json!({
        "delta": {
            "content": "Looking",
            "tool_calls": [{
                "index": 0,
                "id": "call_1",
                "type": "function",
                "function": { "name": "read_file", "arguments": "" },
            }],
        },
    })));
    // Follow-up delta with empty id/name (sent by some OpenAI-compatible servers)
    // must not clobber the initial id and name.
    payload.push_str(&frame(serde_json::json!({
        "delta": {
            "tool_calls": [{
                "index": 0,
                "id": "",
                "function": { "name": "", "arguments": "{\"path\": " },
            }],
        },
    })));
    payload.push_str(&frame(serde_json::json!({
        "delta": {
            "tool_calls": [{ "index": 0, "function": { "arguments": "\"main.rs\"}" } }],
        },
        "finish_reason": "tool_calls",
    })));
    payload.push_str("data: [DONE]\n\n");

    let (port, server) = fake_server(sse_wire(&payload));
    let mut seen = Vec::new();
    let turn = stream_chat(&config_for(port), &conversation(), &[], |text| {
        seen.push(text.to_owned());
        true
    })
    .unwrap();
    server.join().unwrap();
    assert_eq!(seen, vec!["Looking"]);
    assert_eq!(
        turn,
        Turn::Tools(vec![ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: "{\"path\": \"main.rs\"}".into(),
        }])
    );
}

#[test]
fn json_tool_calls_come_back_whole() {
    let body = br#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_9","type":"function","function":{"name":"list_files","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut wire = response.into_bytes();
    wire.extend_from_slice(body);
    let (port, server) = fake_server(wire);
    let turn = stream_chat(&config_for(port), &conversation(), &[], |_| true).unwrap();
    server.join().unwrap();
    assert_eq!(
        turn,
        Turn::Tools(vec![ToolCall {
            id: "call_9".into(),
            name: "list_files".into(),
            arguments: "{}".into(),
        }])
    );
}

#[test]
fn json_replies_come_back_whole() {
    let body = br#"{"choices":[{"message":{"role":"assistant","content":"Hi there"},"finish_reason":"stop"}]}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut wire = response.into_bytes();
    wire.extend_from_slice(body);
    let (port, server) = fake_server(wire);
    let mut seen = Vec::new();
    stream_chat(&config_for(port), &conversation(), &[], |text| {
        seen.push(text.to_owned());
        true
    })
    .unwrap();
    server.join().unwrap();
    assert_eq!(seen, vec!["Hi there"]);
}

#[test]
fn error_replies_fail_with_the_server_message() {
    let body = br#"{"error":{"message":"Key is missing","type":"invalid_request_error"}}"#;
    let response = format!(
        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut wire = response.into_bytes();
    wire.extend_from_slice(body);
    let (port, server) = fake_server(wire);
    let err = stream_chat(&config_for(port), &conversation(), &[], |_| true).unwrap_err();
    server.join().unwrap();
    assert!(err.to_string().contains("Key is missing"));
}

#[test]
fn an_unreachable_endpoint_fails_cleanly() {
    let config = Config {
        base_url: "http://127.0.0.1:1/v1".into(),
        ..Config::default()
    };
    let err = stream_chat(&config, &conversation(), &[], |_| true).unwrap_err();
    assert!(err.to_string().contains("Could not reach"));
}
