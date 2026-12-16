//! `ChatModel` trait + OpenAI-compatible loopback provider (streaming, vision,
//! JSON schema, cancellation, thinking off) and scripted fakes.

use crate::http::validate_loopback_url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sky_core::SkyError;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String,
}

impl ContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        ContentPart::Text { text: text.into() }
    }
    pub fn image_data_url(url: impl Into<String>) -> Self {
        ContentPart::ImageUrl {
            image_url: ImageUrl { url: url.into() },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: Vec<ContentPart>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: vec![ContentPart::text(text)],
        }
    }
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentPart::text(text)],
        }
    }
    pub fn user_with_image(text: impl Into<String>, image_data_url: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![
                ContentPart::text(text),
                ContentPart::image_data_url(image_data_url),
            ],
        }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: vec![ContentPart::text(text)],
        }
    }

    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn to_openai(&self) -> Value {
        let content = if self.content.len() == 1 {
            match &self.content[0] {
                ContentPart::Text { text } => Value::String(text.clone()),
                other => serde_json::to_value([other]).unwrap_or(Value::Null),
            }
        } else if self.content.is_empty() {
            Value::String(String::new())
        } else {
            serde_json::to_value(&self.content).unwrap_or(Value::Null)
        };
        json!({"role": self.role, "content": content})
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    Text,
    JsonObject,
    JsonSchema {
        name: String,
        schema: Value,
        #[serde(default = "default_strict")]
        strict: bool,
    },
}

fn default_strict() -> bool {
    true
}

impl ResponseFormat {
    pub fn json_schema(name: impl Into<String>, schema: Value) -> Self {
        ResponseFormat::JsonSchema {
            name: name.into(),
            schema,
            strict: true,
        }
    }

    fn to_openai(&self) -> Option<Value> {
        match self {
            ResponseFormat::Text => None,
            ResponseFormat::JsonObject => Some(json!({"type": "json_object"})),
            ResponseFormat::JsonSchema {
                name,
                schema,
                strict,
            } => Some(json!({
                "type": "json_schema",
                "json_schema": {"name": name, "schema": schema, "strict": strict}
            })),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u32,
    pub temperature: f32,
    pub response_format: Option<ResponseFormat>,
    pub stream: bool,
    pub timeout: Option<Duration>,
    pub enable_thinking: bool,
}

impl Default for ChatRequest {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            max_tokens: 512,
            temperature: 0.0,
            response_format: None,
            stream: false,
            timeout: None,
            enable_thinking: false,
        }
    }
}

impl ChatRequest {
    pub fn new(messages: Vec<ChatMessage>) -> Self {
        Self {
            messages,
            ..Default::default()
        }
    }
    pub fn max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = n;
        self
    }
    pub fn stream(mut self, stream: bool) -> Self {
        self.stream = stream;
        self
    }
    pub fn response_format(mut self, format: ResponseFormat) -> Self {
        self.response_format = Some(format);
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatResponse {
    pub text: String,
    pub model: String,
    pub finish_reason: Option<String>,
}

/// Blocking chat interface with optional incremental deltas and cancellation.
pub trait ChatModel: Send + Sync {
    fn model_name(&self) -> &str;
    fn chat(
        &self,
        request: &ChatRequest,
        cancel: &(dyn Fn() -> bool + Send + Sync),
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse, SkyError>;
}

/// Streaming `<think>...</think>` stripper that tolerates chunk boundaries.
struct ThinkFilter {
    pending: String,
    in_think: bool,
}

impl ThinkFilter {
    fn new() -> Self {
        Self {
            pending: String::new(),
            in_think: false,
        }
    }

    fn feed(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        let mut out = String::new();
        loop {
            if self.in_think {
                if let Some(pos) = self.pending.find("</think>") {
                    self.pending.drain(..pos + "</think>".len());
                    self.in_think = false;
                } else {
                    // Keep only a possible partial closing tag tail.
                    let keep = partial_suffix(&self.pending, "</think>");
                    let drain_len = self.pending.len() - keep;
                    self.pending.drain(..drain_len);
                    break;
                }
            } else if let Some(pos) = self.pending.find("<think>") {
                out.push_str(&self.pending[..pos]);
                self.pending.drain(..pos + "<think>".len());
                self.in_think = true;
            } else {
                let keep = partial_suffix(&self.pending, "<think>");
                let drain_len = self.pending.len() - keep;
                out.push_str(&self.pending[..drain_len]);
                self.pending.drain(..drain_len);
                break;
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        let out = if self.in_think {
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        };
        self.pending.clear();
        self.in_think = false;
        out
    }
}

/// Length of the longest suffix of `s` that is a prefix of `tag`.
fn partial_suffix(s: &str, tag: &str) -> usize {
    let max = s.len().min(tag.len().saturating_sub(1));
    for len in (1..=max).rev() {
        if s.is_char_boundary(s.len() - len) && tag.starts_with(&s[s.len() - len..]) {
            return len;
        }
    }
    0
}

pub fn strip_think_blocks(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 7..];
        match after.find("</think>") {
            Some(end) => rest = &after[end + 8..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

pub struct LocalChatModel {
    base_url: String,
    model: String,
    default_timeout: Duration,
}

impl LocalChatModel {
    /// `base_url` must be a loopback URL like `http://127.0.0.1:8080/v1`.
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Result<Self, SkyError> {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        validate_loopback_url(&format!("{base_url}/chat/completions"))?;
        Ok(Self {
            base_url,
            model: model.into(),
            default_timeout: Duration::from_secs(120),
        })
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    pub fn model_name(&self) -> &str {
        &self.model
    }

    fn build_body(&self, request: &ChatRequest) -> Value {
        let messages: Vec<Value> = request
            .messages
            .iter()
            .map(ChatMessage::to_openai)
            .collect();
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "max_tokens": request.max_tokens,
            "temperature": request.temperature,
            "stream": request.stream,
            "chat_template_kwargs": {"enable_thinking": request.enable_thinking},
        });
        if let Some(fmt) = &request.response_format {
            if let Some(v) = fmt.to_openai() {
                body["response_format"] = v;
            }
        }
        body
    }
}

impl ChatModel for LocalChatModel {
    fn model_name(&self) -> &str {
        &self.model
    }

    fn chat(
        &self,
        request: &ChatRequest,
        cancel: &(dyn Fn() -> bool + Send + Sync),
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse, SkyError> {
        if cancel() {
            return Err(SkyError::Cancelled);
        }
        let url = format!("{}/chat/completions", self.base_url);
        validate_loopback_url(&url)?;
        let timeout = request.timeout.unwrap_or(self.default_timeout);
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(5).min(timeout))
            .timeout_read(timeout)
            .timeout_write(timeout)
            .build();
        let body = self.build_body(request).to_string();
        let response = match agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_string(&body)
        {
            Ok(r) => r,
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                let snippet: String = text.chars().take(300).collect();
                return Err(SkyError::Backend(format!(
                    "model server HTTP {code}: {}",
                    snippet.trim()
                )));
            }
            Err(e) => return Err(SkyError::Backend(format!("model request failed: {e}"))),
        };

        let mut reader = BufReader::new(response.into_reader());
        let mut first_line = String::new();
        loop {
            if cancel() {
                return Err(SkyError::Cancelled);
            }
            first_line.clear();
            match reader.read_line(&mut first_line) {
                Ok(0) => break,
                Ok(_) => {
                    let t = first_line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    break;
                }
                Err(e) => return Err(SkyError::Backend(format!("model stream: {e}"))),
            }
        }

        let mut filter = ThinkFilter::new();
        let mut full = String::new();
        let mut finish_reason = None;

        if first_line.trim().starts_with("data:") {
            // SSE stream: process first data line then the rest.
            let mut line = first_line;
            loop {
                if cancel() {
                    return Err(SkyError::Cancelled);
                }
                let trimmed = line.trim();
                if let Some(data) = trimmed.strip_prefix("data:") {
                    let data = data.trim();
                    if data == "[DONE]" {
                        break;
                    }
                    if !data.is_empty() {
                        let value: Value = serde_json::from_str(data)
                            .map_err(|e| SkyError::Backend(format!("bad SSE JSON: {e}")))?;
                        if let Some(err) = value.get("error").and_then(Value::as_object) {
                            return Err(SkyError::Backend(format!(
                                "model stream error: {}",
                                err.get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown")
                            )));
                        }
                        if let Some(choice) = value
                            .get("choices")
                            .and_then(Value::as_array)
                            .and_then(|a| a.first())
                        {
                            if let Some(reason) =
                                choice.get("finish_reason").and_then(Value::as_str)
                            {
                                finish_reason = Some(reason.to_string());
                            }
                            let delta = choice
                                .get("delta")
                                .and_then(|d| d.get("content"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if !delta.is_empty() {
                                let emitted = filter.feed(delta);
                                if !emitted.is_empty() {
                                    full.push_str(&emitted);
                                    on_delta(&emitted);
                                }
                            }
                        }
                    }
                }
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) => return Err(SkyError::Backend(format!("model stream: {e}"))),
                }
            }
        } else {
            // Non-streaming JSON (possibly wrapped on multiple lines).
            let mut rest = String::new();
            reader
                .read_to_string(&mut rest)
                .map_err(|e| SkyError::Backend(format!("model response read: {e}")))?;
            let all = format!("{first_line}{rest}");
            let value: Value = serde_json::from_str(all.trim())
                .map_err(|e| SkyError::Backend(format!("invalid model JSON: {e}")))?;
            if let Some(message) = value.get("error") {
                return Err(SkyError::Backend(format!("model error: {message}")));
            }
            let choice = value
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .ok_or_else(|| SkyError::Backend("model response has no choices".into()))?;
            finish_reason = choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .map(str::to_string);
            let content = choice
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let cleaned = strip_think_blocks(content);
            if !cleaned.is_empty() {
                full.push_str(&cleaned);
                on_delta(&cleaned);
            }
            return Ok(ChatResponse {
                text: full,
                model: self.model.clone(),
                finish_reason,
            });
        }

        if cancel() {
            return Err(SkyError::Cancelled);
        }
        let tail = filter.finish();
        if !tail.is_empty() {
            full.push_str(&tail);
            on_delta(&tail);
        }
        Ok(ChatResponse {
            text: full,
            model: self.model.clone(),
            finish_reason,
        })
    }
}

impl std::fmt::Debug for LocalChatModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalChatModel")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeReply {
    pub chunks: Vec<String>,
    pub error: Option<String>,
    pub finish_reason: Option<String>,
}

impl FakeReply {
    pub fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            chunks: vec![text],
            error: None,
            finish_reason: Some("stop".into()),
        }
    }
    pub fn chunks(chunks: Vec<&str>) -> Self {
        Self {
            chunks: chunks.into_iter().map(str::to_string).collect(),
            error: None,
            finish_reason: Some("stop".into()),
        }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            chunks: vec![],
            error: Some(message.into()),
            finish_reason: None,
        }
    }
}

pub struct FakeChatModel {
    name: String,
    replies: Mutex<VecDeque<FakeReply>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl FakeChatModel {
    pub fn new(replies: Vec<FakeReply>) -> Self {
        Self {
            name: "fake".into(),
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn push_reply(&self, reply: FakeReply) {
        self.replies.lock().unwrap().push_back(reply);
    }

    pub fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn call_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

impl ChatModel for FakeChatModel {
    fn model_name(&self) -> &str {
        &self.name
    }

    fn chat(
        &self,
        request: &ChatRequest,
        cancel: &(dyn Fn() -> bool + Send + Sync),
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse, SkyError> {
        if cancel() {
            return Err(SkyError::Cancelled);
        }
        self.requests.lock().unwrap().push(request.clone());
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| SkyError::Backend("FakeChatModel: no scripted reply".into()))?;
        if let Some(err) = reply.error {
            return Err(SkyError::Backend(err));
        }
        let mut text = String::new();
        for chunk in &reply.chunks {
            if cancel() {
                return Err(SkyError::Cancelled);
            }
            on_delta(chunk);
            text.push_str(chunk);
        }
        Ok(ChatResponse {
            text,
            model: self.name.clone(),
            finish_reason: reply.finish_reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn spawn_mock(response: &'static str) -> (LocalChatModel, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_length = 0usize;
            loop {
                let n = stream.read(&mut tmp).unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                        for line in headers.lines() {
                            if let Some(v) = line.strip_prefix("content-length:") {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_length {
                        break;
                    }
                }
            }
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
            let end = header_end.unwrap_or(0);
            String::from_utf8_lossy(&buf[end..]).to_string()
        });
        let model =
            LocalChatModel::new(format!("http://127.0.0.1:{port}/v1"), "test-model").unwrap();
        (model, handle)
    }

    fn json_response(content: &str) -> &'static str {
        let body = format!(
            "{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":{}}},\"finish_reason\":\"stop\"}}],\"model\":\"test-model\"}}",
            serde_json::to_string(content).unwrap()
        );
        Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_boxed_str(),
        )
    }

    fn sse_response(events: &[&str]) -> &'static str {
        let mut body = String::new();
        for e in events {
            body.push_str("data: ");
            body.push_str(e);
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_boxed_str(),
        )
    }

    fn no_cancel() -> &'static (dyn Fn() -> bool + Send + Sync) {
        &|| false
    }

    #[test]
    fn loopback_new_rejects_remote_urls() {
        assert!(LocalChatModel::new("http://example.com/v1", "m").is_err());
        assert!(LocalChatModel::new("https://127.0.0.1:1/v1", "m").is_err());
        assert!(LocalChatModel::new("http://127.0.0.1:8080/v1", "m").is_ok());
    }

    #[test]
    fn non_streaming_request_body_has_image_schema_and_thinking_off() {
        let (model, handle) = spawn_mock(json_response("<think>secret</think> Hello!"));
        let req = ChatRequest::new(vec![
            ChatMessage::system("sys"),
            ChatMessage::user_with_image("what is this?", "data:image/png;base64,AAAA"),
        ])
        .max_tokens(80)
        .response_format(ResponseFormat::json_schema(
            "answer",
            json!({"type": "object"}),
        ));
        let mut deltas = Vec::new();
        let resp = model
            .chat(&req, no_cancel(), &mut |d| deltas.push(d.to_string()))
            .unwrap();
        assert_eq!(resp.text, " Hello!");
        assert_eq!(deltas, vec![" Hello!".to_string()]);
        assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
        let body: Value = serde_json::from_str(&handle.join().unwrap()).unwrap();
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["max_tokens"], 80);
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["name"], "answer");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"][0]["type"], "text");
        assert_eq!(body["messages"][1]["content"][1]["type"], "image_url");
        assert_eq!(
            body["messages"][1]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );
    }

    #[test]
    fn streaming_sse_emits_deltas_and_strips_think_across_chunks() {
        let resp = sse_response(&[
            "{\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}",
            "{\"choices\":[{\"delta\":{\"content\":\"nk>hidden</think>Hel\"}}]}",
            "{\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}",
            "{\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":\"stop\"}]}",
        ]);
        let (model, _handle) = spawn_mock(resp);
        let req = ChatRequest::new(vec![ChatMessage::user("hi")]).stream(true);
        let mut deltas = Vec::new();
        let resp = model
            .chat(&req, no_cancel(), &mut |d| deltas.push(d.to_string()))
            .unwrap();
        assert_eq!(resp.text, "Hello world");
        assert_eq!(deltas.concat(), "Hello world");
        assert!(!deltas.iter().any(|d| d.contains("hidden")));
        assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    }

    #[test]
    fn cancellation_before_and_mid_stream() {
        let (model, _handle) = spawn_mock(sse_response(&[
            "{\"choices\":[{\"delta\":{\"content\":\"one\"}}]}",
            "{\"choices\":[{\"delta\":{\"content\":\"two\"}}]}",
        ]));
        let req = ChatRequest::new(vec![ChatMessage::user("hi")]).stream(true);
        let resp = model.chat(&req, &|| true, &mut |_| {}).unwrap_err();
        assert!(matches!(resp, SkyError::Cancelled));

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let flag = cancel_flag.clone();
        let err = model
            .chat(&req, &move || flag.load(Ordering::SeqCst), &mut |_| {
                cancel_flag.store(true, Ordering::SeqCst);
            })
            .unwrap_err();
        assert!(matches!(err, SkyError::Cancelled));
    }

    #[test]
    fn http_error_and_invalid_json_are_clean_errors() {
        let (model, _handle) = spawn_mock(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom",
        );
        let req = ChatRequest::new(vec![ChatMessage::user("hi")]);
        let err = model.chat(&req, no_cancel(), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("500"));
        assert!(err.to_string().contains("boom"));

        let (model, _handle) =
            spawn_mock("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nnotjs");
        let err = model.chat(&req, no_cancel(), &mut |_| {}).unwrap_err();
        assert!(matches!(err, SkyError::Backend(_)));
    }

    #[test]
    fn think_filter_handles_split_tags_and_unclosed_think() {
        assert_eq!(strip_think_blocks("a<think>x</think>b"), "ab");
        assert_eq!(strip_think_blocks("a<think>x"), "a");
        let mut f = ThinkFilter::new();
        assert_eq!(f.feed("a<thi"), "a");
        assert_eq!(f.feed("nk>secret</thi"), "");
        assert_eq!(f.feed("nk>visible"), "visible");
        assert_eq!(f.finish(), "");
        let mut f2 = ThinkFilter::new();
        assert_eq!(f2.feed("hello "), "hello ");
        assert_eq!(f2.finish(), "");
    }

    #[test]
    fn fake_chat_model_scripts_replies_and_records_requests() {
        let fake = FakeChatModel::new(vec![
            FakeReply::chunks(vec!["Hel", "lo"]),
            FakeReply::error("down"),
        ]);
        let req = ChatRequest::new(vec![ChatMessage::user("hi")]);
        let mut deltas = Vec::new();
        let resp = fake
            .chat(&req, no_cancel(), &mut |d| deltas.push(d.to_string()))
            .unwrap();
        assert_eq!(resp.text, "Hello");
        assert_eq!(deltas, vec!["Hel", "lo"]);
        assert_eq!(fake.call_count(), 1);
        assert_eq!(fake.requests()[0], req);
        assert!(matches!(
            fake.chat(&req, no_cancel(), &mut |_| {}).unwrap_err(),
            SkyError::Backend(_)
        ));
        assert!(matches!(
            fake.chat(&req, &|| true, &mut |_| {}).unwrap_err(),
            SkyError::Cancelled
        ));
    }

    #[test]
    fn response_format_serializes() {
        assert_eq!(ResponseFormat::Text.to_openai(), None);
        assert_eq!(
            ResponseFormat::JsonObject.to_openai(),
            Some(json!({"type": "json_object"}))
        );
        let s = ResponseFormat::json_schema("step", json!({"type": "array"}));
        let v = s.to_openai().unwrap();
        assert_eq!(v["json_schema"]["strict"], true);
    }
}
