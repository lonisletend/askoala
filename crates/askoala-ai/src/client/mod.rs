//! Unified streaming LLM client supporting four protocols:
//! - `OpenAI` Chat Completions (`openai-chat`)
//! - `OpenAI` Responses API (`openai-responses`)
//! - Anthropic Messages API (`anthropic-messages`)
//! - Google Gemini API (`google-gemini`)

pub mod sse;

use std::{
    io::{BufReader, Read as _},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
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

    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("text/html") {
        on_event(StreamEvent::Error(format!(
            "Gateway returned an HTML page from {} — check Gateway URL (e.g. include /v1)",
            wire.url
        )));
        return;
    }
    if content_type.contains("application/json") {
        handle_json_response(config.protocol, &wire.url, response, &mut on_event);
        return;
    }

    let reader = BufReader::new(response.into_body().into_reader());
    let mut stream_error: Option<String> = None;
    let mut got_delta = false;
    let read_result = sse::read_sse(reader, cancel, |event| {
        if event.data.trim() == "[DONE]" {
            return false;
        }
        match parse_sse_event(config.protocol, event.event.as_deref(), &event.data) {
            ParsedEvent::Delta(text) => {
                if !text.is_empty() {
                    got_delta = true;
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
    } else if !got_delta {
        on_event(StreamEvent::Error(format!(
            "Empty response from {} — check Gateway URL, protocol and model name",
            wire.url
        )));
    } else {
        on_event(StreamEvent::Done);
    }
}

fn handle_json_response(
    protocol: Protocol,
    url: &str,
    response: ureq::http::Response<ureq::Body>,
    on_event: &mut impl FnMut(StreamEvent),
) {
    let mut body = String::new();
    let _ = response
        .into_body()
        .into_reader()
        .take(2 * 1024 * 1024)
        .read_to_string(&mut body);
    let Ok(json) = serde_json::from_str::<Value>(&body) else {
        on_event(StreamEvent::Error(format!(
            "Invalid JSON response from {url}"
        )));
        return;
    };
    if let Some(err) = extract_json_error(&json) {
        on_event(StreamEvent::Error(err));
        return;
    }
    if let Some(text) = extract_non_stream_text(protocol, &json)
        && !text.is_empty()
    {
        on_event(StreamEvent::Delta(text));
        on_event(StreamEvent::Done);
        return;
    }
    on_event(StreamEvent::Error(format!(
        "JSON response from {url} contained no text — check protocol and model name"
    )));
}

/// Result of [`test_connection`], including the response text and total latency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestReport {
    pub reply: String,
    pub elapsed: Duration,
}

impl TestReport {
    /// Formats a concise success message containing `label`, latency, and reply.
    #[must_use]
    pub fn summary(&self, label: &str) -> String {
        let latency = format_duration(self.elapsed);
        if self.reply.is_empty() {
            format!("Connected ({label}, {latency})")
        } else {
            format!("Connected ({label}, {latency}): {}", self.reply)
        }
    }
}

#[must_use]
pub fn format_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.2}s", duration.as_secs_f64())
    }
}

/// Sends a minimal prompt to verify connectivity, credentials and model name.
///
/// # Errors
///
/// Returns the provider or transport error message including elapsed latency.
pub fn test_connection(config: &ResolvedConfig) -> Result<TestReport, String> {
    let request = LlmRequest {
        system: None,
        messages: vec![Message::user("Reply with OK.")],
        temperature: Some(0.0),
        max_tokens: Some(64),
    };
    let started = Instant::now();
    let cancel = AtomicBool::new(false);
    let mut output = String::new();
    let mut failure = None;
    stream(config, &request, &cancel, |event| match event {
        StreamEvent::Delta(delta) => output.push_str(&delta),
        StreamEvent::Done => {}
        StreamEvent::Error(err) => failure = Some(err),
    });
    let elapsed = started.elapsed();
    if let Some(error) = failure {
        return Err(format!("{error} ({})", format_duration(elapsed)));
    }
    Ok(TestReport {
        reply: output.trim().to_owned(),
        elapsed,
    })
}

fn has_url_path(url: &str) -> bool {
    let after_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    after_scheme.contains('/')
}

fn endpoint_url(base: &str, default_prefix: &str, suffix: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.ends_with(suffix) {
        return trimmed.to_owned();
    }
    if has_url_path(trimmed) {
        format!("{trimmed}{suffix}")
    } else {
        format!("{trimmed}{default_prefix}{suffix}")
    }
}

fn build_wire_request(config: &ResolvedConfig, request: &LlmRequest) -> WireRequest {
    let base = config.gateway_url.trim().trim_end_matches('/');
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
        url: endpoint_url(base, "/v1", "/chat/completions"),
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
        url: endpoint_url(base, "/v1", "/responses"),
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
        url: endpoint_url(base, "/v1", "/messages"),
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
    let url = if base.contains(":streamGenerateContent") || base.contains(":generateContent") {
        base.to_owned()
    } else {
        let suffix = format!("/models/{}:streamGenerateContent?alt=sse", config.model);
        endpoint_url(base, "/v1beta", &suffix)
    };
    WireRequest {
        url,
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
                .and_then(extract_text_value);
            match text {
                Some(delta) if !delta.is_empty() => ParsedEvent::Delta(delta),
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

fn extract_text_value(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.to_owned());
    }
    let parts = value.as_array()?;
    let mut combined = String::new();
    for part in parts {
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            combined.push_str(text);
        }
    }
    (!combined.is_empty()).then_some(combined)
}

fn extract_non_stream_text(protocol: Protocol, json: &Value) -> Option<String> {
    match protocol {
        Protocol::OpenAiChat => json
            .pointer("/choices/0/message/content")
            .and_then(extract_text_value)
            .or_else(|| {
                json.pointer("/choices/0/text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }),
        Protocol::OpenAiResponses => json
            .get("output_text")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                let output = json.get("output")?.as_array()?;
                let mut combined = String::new();
                for item in output {
                    if let Some(content) = item.get("content").and_then(Value::as_array) {
                        for part in content {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                combined.push_str(text);
                            }
                        }
                    }
                }
                (!combined.is_empty()).then_some(combined)
            }),
        Protocol::AnthropicMessages => {
            let content = json.get("content")?.as_array()?;
            let mut combined = String::new();
            for block in content {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = block.get("text").and_then(Value::as_str)
                {
                    combined.push_str(text);
                }
            }
            (!combined.is_empty()).then_some(combined)
        }
        Protocol::GoogleGemini => {
            let parts = json.pointer("/candidates/0/content/parts")?.as_array()?;
            let mut combined = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    combined.push_str(text);
                }
            }
            (!combined.is_empty()).then_some(combined)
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
            profile_id: "test".to_owned(),
            profile_name: "Test".to_owned(),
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

    #[test]
    fn normalizes_gateway_urls_with_or_without_version_prefix() {
        assert_eq!(
            super::endpoint_url("https://gateway.example.com", "/v1", "/chat/completions"),
            "https://gateway.example.com/v1/chat/completions"
        );
        assert_eq!(
            super::endpoint_url("https://gateway.example.com/", "/v1", "/chat/completions"),
            "https://gateway.example.com/v1/chat/completions"
        );
        assert_eq!(
            super::endpoint_url("https://gateway.example.com/v1", "/v1", "/chat/completions"),
            "https://gateway.example.com/v1/chat/completions"
        );
        assert_eq!(
            super::endpoint_url(
                "https://gateway.example.com/v1/chat/completions",
                "/v1",
                "/chat/completions"
            ),
            "https://gateway.example.com/v1/chat/completions"
        );
        assert_eq!(
            super::endpoint_url("https://openrouter.ai/api/v1", "/v1", "/chat/completions"),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            super::endpoint_url(
                "https://generativelanguage.googleapis.com",
                "/v1beta",
                "/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
            ),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn rejects_html_responses_and_supports_json_fallback() {
        fn run_custom(content_type: &'static str, body: &'static str) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 4096];
                let _ = socket.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes());
                let _ = socket.flush();
            });
            format!("http://{addr}/v1")
        }

        let req = LlmRequest {
            system: None,
            messages: vec![Message::user("hi")],
            temperature: None,
            max_tokens: None,
        };
        let cancel = AtomicBool::new(false);

        // HTML 200 should surface a clear error instead of empty success.
        let html_cfg = ResolvedConfig {
            profile_id: "html".to_owned(),
            profile_name: "HTML".to_owned(),
            protocol: Protocol::OpenAiChat,
            gateway_url: run_custom("text/html; charset=utf-8", "<!doctype html><html></html>"),
            model: "m".to_owned(),
            api_key: None,
            timeout_seconds: 10,
            temperature: None,
            max_tokens: None,
            overridden: false,
        };
        let mut html_err = None;
        stream(&html_cfg, &req, &cancel, |event| {
            if let StreamEvent::Error(e) = event {
                html_err = Some(e);
            }
        });
        assert!(html_err.as_deref().is_some_and(|e| e.contains("HTML")));

        // Non-streaming application/json response should still display text.
        let json_cfg = ResolvedConfig {
            profile_id: "json".to_owned(),
            profile_name: "JSON".to_owned(),
            protocol: Protocol::OpenAiChat,
            gateway_url: run_custom(
                "application/json",
                r#"{"choices":[{"message":{"role":"assistant","content":"Non-stream OK"}}]}"#,
            ),
            model: "m".to_owned(),
            api_key: None,
            timeout_seconds: 10,
            temperature: None,
            max_tokens: None,
            overridden: false,
        };
        let mut out = String::new();
        let mut done = false;
        stream(&json_cfg, &req, &cancel, |event| match event {
            StreamEvent::Delta(d) => out.push_str(&d),
            StreamEvent::Done => done = true,
            StreamEvent::Error(e) => panic!("unexpected error: {e}"),
        });
        assert!(done);
        assert_eq!(out, "Non-stream OK");
    }
}
