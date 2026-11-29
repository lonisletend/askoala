//! Unified streaming LLM client supporting four protocols:
//! - `OpenAI` Chat Completions (`openai-chat`)
//! - `OpenAI` Responses API (`openai-responses`)
//! - Anthropic Messages API (`anthropic-messages`)
//! - Google Gemini API (`google-gemini`)

pub mod sse;

use std::{
    io::{BufReader, Read as _},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use serde_json::{Value, json};

use crate::config::{Protocol, ResolvedConfig};

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 4096;
const MAX_ERROR_BODY: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
        }
    }

    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LlmRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamEvent {
    Delta(String),
    Done,
    Error(String),
}

struct WireRequest {
    url: String,
    headers: Vec<(String, String)>,
    body: String,
}

/// Streams a completion for `request` using `config`, calling `on_event` for
/// each delta and terminating with `StreamEvent::Done` or `StreamEvent::Error`.
pub fn stream(
    config: &ResolvedConfig,
    request: &LlmRequest,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(StreamEvent),
) {
    let wire = build_wire_request(config, request);
    let timeout = Duration::from_secs(config.timeout_seconds);
    let mut builder = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(timeout))
        .http_status_as_error(false);
    if crate::config::is_local_gateway(&config.gateway_url) {
        builder = builder.proxy(None);
    }
    let agent: ureq::Agent = builder.build().into();

    let mut req = agent
        .post(&wire.url)
        .header("content-type", "application/json")
        .header("accept", "text/event-stream");
    for (name, value) in &wire.headers {
        req = req.header(name.as_str(), value.as_str());
    }

    let response = match req.send(wire.body.as_bytes()) {
        Ok(response) => response,
        Err(error) => {
            if !cancel.load(Ordering::Acquire) {
                on_event(StreamEvent::Error(format!("Request failed: {error}")));
            }
            return;
        }
    };

    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let mut snippet = String::new();
        let _ = response
            .into_body()
            .into_reader()
            .take(MAX_ERROR_BODY as u64)
            .read_to_string(&mut snippet);
        let detail = extract_error_message(&snippet).unwrap_or_else(|| snippet.trim().to_owned());
        let message = if detail.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {detail}")
        };
        on_event(StreamEvent::Error(message));
        return;
    }

    let reader = BufReader::new(response.into_body().into_reader());
    let mut stream_error: Option<String> = None;
    let read_result = sse::read_sse(reader, cancel, |event| {
        if event.data.trim() == "[DONE]" {
            return false;
        }
        match parse_sse_event(config.protocol, event.event.as_deref(), &event.data) {
            ParsedEvent::Delta(text) => {
                if !text.is_empty() {
                    on_event(StreamEvent::Delta(text));
                }
                true
            }
            ParsedEvent::Done => false,
            ParsedEvent::Ignore => true,
            ParsedEvent::Error(message) => {
                stream_error = Some(message);
                false
            }
        }
    });

    if cancel.load(Ordering::Acquire) {
        return;
    }
    if let Some(error) = stream_error {
        on_event(StreamEvent::Error(error));
    } else if let Err(error) = read_result {
        on_event(StreamEvent::Error(format!("Stream interrupted: {error}")));
    } else {
        on_event(StreamEvent::Done);
    }
}

/// Sends a minimal prompt to verify connectivity, credentials and model name.
///
/// # Errors
///
/// Returns the provider or transport error message.
pub fn test_connection(config: &ResolvedConfig) -> Result<String, String> {
    let request = LlmRequest {
        system: None,
        messages: vec![Message::user("Reply with OK.")],
        temperature: Some(0.0),
        max_tokens: Some(16),
    };
    let cancel = AtomicBool::new(false);
    let mut output = String::new();
    let mut failure = None;
    stream(config, &request, &cancel, |event| match event {
        StreamEvent::Delta(delta) => output.push_str(&delta),
        StreamEvent::Done => {}
        StreamEvent::Error(err) => failure = Some(err),
    });
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(output.trim().to_owned())
}

fn build_wire_request(config: &ResolvedConfig, request: &LlmRequest) -> WireRequest {
    let base = config.gateway_url.trim_end_matches('/');
    let temperature = request.temperature.or(config.temperature);
    let max_tokens = request.max_tokens.or(config.max_tokens);

    match config.protocol {
        Protocol::OpenAiChat => build_openai_chat(base, config, request, temperature, max_tokens),
        Protocol::OpenAiResponses => {
            build_openai_responses(base, config, request, temperature, max_tokens)
        }
        Protocol::AnthropicMessages => {
            build_anthropic(base, config, request, temperature, max_tokens)
        }
        Protocol::GoogleGemini => build_gemini(base, config, request, temperature, max_tokens),
    }
}

fn role_messages(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .map(|msg| {
            let role = match msg.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            json!({"role": role, "content": msg.content})
        })
        .collect()
}

fn build_openai_chat(
    base: &str,
    config: &ResolvedConfig,
    request: &LlmRequest,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
) -> WireRequest {
    let mut headers = Vec::new();
    if let Some(key) = &config.api_key {
        headers.push(("authorization".to_owned(), format!("Bearer {key}")));
    }
    let mut messages = Vec::new();
    if let Some(system) = &request.system {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.extend(role_messages(&request.messages));
    let mut body = json!({
        "model": config.model,
        "messages": messages,
        "stream": true,
    });
    if let Some(temp) = temperature {
        body["temperature"] = json!(temp);
    }
    if let Some(max) = max_tokens {
        body["max_tokens"] = json!(max);
    }
    WireRequest {
        url: format!("{base}/chat/completions"),
        headers,
        body: body.to_string(),
    }
}

fn build_openai_responses(
    base: &str,
    config: &ResolvedConfig,
    request: &LlmRequest,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
) -> WireRequest {
    let mut headers = Vec::new();
    if let Some(key) = &config.api_key {
        headers.push(("authorization".to_owned(), format!("Bearer {key}")));
    }
    let mut body = json!({
        "model": config.model,
        "input": role_messages(&request.messages),
        "stream": true,
    });
    if let Some(system) = &request.system {
        body["instructions"] = json!(system);
    }
    if let Some(temp) = temperature {
        body["temperature"] = json!(temp);
    }
    if let Some(max) = max_tokens {
        body["max_output_tokens"] = json!(max);
    }
    WireRequest {
        url: format!("{base}/responses"),
        headers,
        body: body.to_string(),
    }
}

fn build_anthropic(
    base: &str,
    config: &ResolvedConfig,
    request: &LlmRequest,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
) -> WireRequest {
    let mut headers = Vec::new();
    if let Some(key) = &config.api_key {
        headers.push(("x-api-key".to_owned(), key.clone()));
    }
    headers.push(("anthropic-version".to_owned(), ANTHROPIC_VERSION.to_owned()));
    let mut body = json!({
        "model": config.model,
        "messages": role_messages(&request.messages),
        "max_tokens": max_tokens.unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS),
        "stream": true,
    });
    if let Some(system) = &request.system {
        body["system"] = json!(system);
    }
    if let Some(temp) = temperature {
        body["temperature"] = json!(temp);
    }
    WireRequest {
        url: format!("{base}/messages"),
        headers,
        body: body.to_string(),
    }
}

fn build_gemini(
    base: &str,
    config: &ResolvedConfig,
    request: &LlmRequest,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
) -> WireRequest {
    let mut headers = Vec::new();
    if let Some(key) = &config.api_key {
        headers.push(("x-goog-api-key".to_owned(), key.clone()));
    }
    let contents: Vec<Value> = request
        .messages
        .iter()
        .map(|msg| {
            let role = match msg.role {
                Role::User => "user",
                Role::Assistant => "model",
            };
            json!({
                "role": role,
                "parts": [{"text": msg.content}],
            })
        })
        .collect();
    let mut body = json!({
        "contents": contents,
    });
    if let Some(system) = &request.system {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    let mut gen_cfg = serde_json::Map::new();
    if let Some(temp) = temperature {
        gen_cfg.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(max) = max_tokens {
        gen_cfg.insert("maxOutputTokens".to_owned(), json!(max));
    }
    if !gen_cfg.is_empty() {
        body["generationConfig"] = Value::Object(gen_cfg);
    }
    WireRequest {
        url: format!(
            "{base}/models/{}:streamGenerateContent?alt=sse",
            config.model
        ),
        headers,
        body: body.to_string(),
    }
}

enum ParsedEvent {
    Delta(String),
    Done,
    Ignore,
    Error(String),
}

fn parse_sse_event(protocol: Protocol, event_name: Option<&str>, data: &str) -> ParsedEvent {
    let Ok(json) = serde_json::from_str::<Value>(data) else {
        return ParsedEvent::Ignore;
    };
    if let Some(err) = extract_json_error(&json) {
        return ParsedEvent::Error(err);
    }
    match protocol {
        Protocol::OpenAiChat => {
            let text = json
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str);
            match text {
                Some(delta) if !delta.is_empty() => ParsedEvent::Delta(delta.to_owned()),
                _ => ParsedEvent::Ignore,
            }
        }
        Protocol::OpenAiResponses => {
            let kind = event_name.or_else(|| json.get("type").and_then(Value::as_str));
            match kind {
                Some("response.output_text.delta") => json
                    .get("delta")
                    .and_then(Value::as_str)
                    .map_or(ParsedEvent::Ignore, |d| ParsedEvent::Delta(d.to_owned())),
                Some("response.completed") => ParsedEvent::Done,
                Some("response.failed") => {
                    let message = json
                        .pointer("/response/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("response failed");
                    ParsedEvent::Error(message.to_owned())
                }
                _ => ParsedEvent::Ignore,
            }
        }
        Protocol::AnthropicMessages => {
            let kind = event_name.or_else(|| json.get("type").and_then(Value::as_str));
            match kind {
                Some("content_block_delta") => {
                    if json.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta")
                        && let Some(text) = json.pointer("/delta/text").and_then(Value::as_str)
                    {
                        return ParsedEvent::Delta(text.to_owned());
                    }
                    ParsedEvent::Ignore
                }
                Some("message_stop") => ParsedEvent::Done,
                _ => ParsedEvent::Ignore,
            }
        }
        Protocol::GoogleGemini => {
            let Some(parts) = json
                .pointer("/candidates/0/content/parts")
                .and_then(Value::as_array)
            else {
                return ParsedEvent::Ignore;
            };
            let mut combined = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    combined.push_str(text);
                }
            }
            if combined.is_empty() {
                ParsedEvent::Ignore
            } else {
                ParsedEvent::Delta(combined)
            }
        }
    }
}

fn extract_error_message(body: &str) -> Option<String> {
    let json: Value = serde_json::from_str(body).ok()?;
    extract_json_error(&json)
}

fn extract_json_error(json: &Value) -> Option<String> {
    if let Some(msg) = json.pointer("/error/message").and_then(Value::as_str) {
        return Some(msg.to_owned());
    }
    if let Some(err) = json.get("error").and_then(Value::as_str) {
        return Some(err.to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read as _, Write as _},
        net::TcpListener,
        sync::atomic::AtomicBool,
        thread,
    };

    use super::{LlmRequest, Message, StreamEvent, stream};
    use crate::config::{Protocol, ResolvedConfig};

    fn run_mock(response_body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0_u8; 4096];
            let header_end = loop {
                let n = socket.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break req.len();
                }
                req.extend_from_slice(&buf[..n]);
                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = String::from_utf8_lossy(&req[..header_end]);
            let content_len: usize = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while req.len() < header_end + content_len {
                let n = socket.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            let _ = socket.write_all(reply.as_bytes());
            let _ = socket.flush();
        });
        format!("http://{addr}/v1")
    }

    fn collect(protocol: Protocol, sse: &'static str) -> String {
        let url = run_mock(sse);
        let config = ResolvedConfig {
            protocol,
            gateway_url: url,
            model: "test-model".to_owned(),
            api_key: Some("test-key".to_owned()),
            timeout_seconds: 10,
            temperature: None,
            max_tokens: None,
            overridden: false,
        };
        let req = LlmRequest {
            system: Some("You are helpful.".to_owned()),
            messages: vec![Message::user("hi")],
            temperature: Some(0.2),
            max_tokens: Some(128),
        };
        let cancel = AtomicBool::new(false);
        let mut out = String::new();
        let mut done = false;
        stream(&config, &req, &cancel, |event| match event {
            StreamEvent::Delta(d) => out.push_str(&d),
            StreamEvent::Done => done = true,
            StreamEvent::Error(e) => panic!("unexpected error: {e}"),
        });
        assert!(done);
        out
    }

    #[test]
    fn streams_all_four_protocols() {
        assert_eq!(
            collect(
                Protocol::OpenAiChat,
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n\
                 data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n\
                 data: [DONE]\n\n"
            ),
            "Hello world"
        );
        assert_eq!(
            collect(
                Protocol::OpenAiResponses,
                "event: response.output_text.delta\n\
                 data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi \"}\n\n\
                 event: response.output_text.delta\n\
                 data: {\"type\":\"response.output_text.delta\",\"delta\":\"there\"}\n\n\
                 event: response.completed\n\
                 data: {\"type\":\"response.completed\"}\n\n"
            ),
            "Hi there"
        );
        assert_eq!(
            collect(
                Protocol::AnthropicMessages,
                "event: content_block_delta\n\
                 data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Claude \"}}\n\n\
                 event: content_block_delta\n\
                 data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n\
                 event: message_stop\n\
                 data: {\"type\":\"message_stop\"}\n\n"
            ),
            "Claude ok"
        );
        assert_eq!(
            collect(
                Protocol::GoogleGemini,
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Gem\"}]}}]}\n\n\
                 data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ini\"}]}}]}\n\n"
            ),
            "Gemini"
        );
    }
}
