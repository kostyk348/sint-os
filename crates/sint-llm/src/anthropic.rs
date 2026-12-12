//! Провайдер Anthropic Messages API (Claude).
//!
//! Конверсия единой модели сообщений: system → верхнеуровневый параметр,
//! tool-вызовы → блоки `tool_use`, результаты → пользовательские блоки
//! `tool_result`. Стриминг — SSE-события `content_block_delta` и др.

use super::{
    sse_data, ChatRequest, ChatResponse, CurlTransport, LlmError, Provider, Role, StreamDelta,
    ToolCall, ToolDef, Usage,
};
use serde_json::{json, Value};

pub struct AnthropicProvider {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    /// Режим авторизации: API-ключ (x-api-key) или OAuth-токен подписки
    /// Claude Pro/Max (Bearer + обязательный beta-флаг oauth-2025-04-20).
    pub auth: AuthMode,
    pub temperature: f64,
    pub max_tokens: Option<u64>,
    transport: CurlTransport,
    tokens: u64,
}

/// Способ аутентификации в Anthropic API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthMode {
    /// Обычный API-ключ: заголовок x-api-key.
    ApiKey,
    /// OAuth-токен подписки (sk-ant-oat01-… из Claude Pro/Max):
    /// Authorization: Bearer + anthropic-beta: oauth-2025-04-20.
    OAuthBearer,
}

impl AnthropicProvider {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
            auth: AuthMode::ApiKey,
            temperature: 0.7,
            max_tokens: Some(4096),
            transport: CurlTransport::new(180),
            tokens: 0,
        }
    }

    /// OAuth-провайдер для токена подписки Claude (Pro/Max).
    pub fn new_oauth(
        base_url: impl Into<String>,
        access_token: String,
        model: impl Into<String>,
    ) -> Self {
        Self {
            auth: AuthMode::OAuthBearer,
            ..Self::new(base_url, Some(access_token), model)
        }
    }

    pub(crate) fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("anthropic-version".to_string(), "2023-06-01".to_string()),
        ];
        if let Some(k) = &self.api_key {
            match self.auth {
                AuthMode::ApiKey => h.push(("x-api-key".to_string(), k.clone())),
                AuthMode::OAuthBearer => {
                    h.push(("Authorization".to_string(), format!("Bearer {k}")));
                    h.push(("anthropic-beta".to_string(), "oauth-2025-04-20".to_string()));
                }
            }
        }
        h
    }

    /// Тело запроса (публично для тестов).
    pub fn request_body(&self, req: &ChatRequest, stream: bool) -> Value {
        let max_fb = self.max_tokens;
        let mut body = anthropic_body(req, &self.model, max_fb);
        if stream {
            body["stream"] = json!(true);
        }
        body
    }

    fn url(&self) -> String {
        format!("{}/messages", self.base_url)
    }

    fn error_from(out: &str) -> LlmError {
        let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or("ошибка API")
            .to_string();
        LlmError::Http {
            status: v["error"]["type"]
                .as_str()
                .map(|t| if t.contains("rate") { 429 } else { 500 })
                .unwrap_or(500),
            body: msg,
        }
    }
}

/// Тело запроса Messages API с кэш-брейкпоинтами (ТЗ-2.0 §P3):
/// system, последний инструмент и последнее сообщение — максимум 3 из
/// 4 допустимых брейкпоинтов. Публично для тестов.
pub fn anthropic_body(req: &ChatRequest, model_fb: &str, max_fb: Option<u64>) -> Value {
    let mut body = json!({
        "model": if req.model.is_empty() { model_fb.to_string() } else { req.model.clone() },
        "temperature": req.temperature,
        "max_tokens": req.max_tokens.or(max_fb).unwrap_or(4096),
        "messages": anthropic_messages(req),
    });
    // Кэш-брейкпоинт на system: стабильный префикс сессии.
    if let Some(sys) = system_of(req) {
        let ttl = req.cache_retention.as_deref().unwrap_or("5m");
        body["system"] = json!([{
            "type": "text",
            "text": sys,
            "cache_control": {"type": "ephemeral", "ttl": ttl},
        }]);
    }
    if !req.tools.is_empty() {
        let mut tools: Vec<Value> = req.tools.iter().map(tool_def_anthropic).collect();
        if let Some(last) = tools.last_mut() {
            last["cache_control"] = json!({"type": "ephemeral"});
        }
        body["tools"] = Value::Array(tools);
    }
    // Кэш-брейкпоинт на последнем сообщении: весь разговор пишется в кэш
    // и целиком читается на следующем ходе.
    if let Some(blocks) = body["messages"].as_array_mut() {
        if let Some(last) = blocks.last_mut() {
            if last["content"].is_string() {
                let t = last["content"].as_str().unwrap_or_default().to_string();
                last["content"] = json!([{
                    "type": "text",
                    "text": t,
                    "cache_control": {"type": "ephemeral"},
                }]);
            } else if let Some(inner) = last["content"].as_array_mut() {
                if let Some(b) = inner.last_mut() {
                    b["cache_control"] = json!({"type": "ephemeral"});
                }
            }
        }
    }
    body
}

fn system_of(req: &ChatRequest) -> Option<String> {
    let mut sys = req.system.clone().unwrap_or_default();
    for m in &req.messages {
        if m.role == Role::System {
            if !sys.is_empty() {
                sys.push_str("\n\n");
            }
            sys.push_str(&m.content);
        }
    }
    if sys.is_empty() {
        None
    } else {
        Some(sys)
    }
}

fn tool_def_anthropic(t: &ToolDef) -> Value {
    json!({
        "name": t.name,
        "description": t.description,
        "input_schema": t.parameters,
    })
}

/// Единая модель → Anthropic messages (публично для тестов).
pub fn anthropic_messages(req: &ChatRequest) -> Vec<Value> {
    let mut out = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::System => {} // уходит в system-параметр
            Role::User => out.push(json!({
                "role": "user",
                "content": [{"type": "text", "text": m.content}],
            })),
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for tc in &m.tool_calls {
                    let input: Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": input,
                    }));
                }
                out.push(json!({"role": "assistant", "content": blocks}));
            }
            Role::Tool => out.push(json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": [{"type": "text", "text": m.content}],
                }],
            })),
        }
    }
    out
}

pub fn parse_anthropic_response(out: &str) -> Result<ChatResponse, LlmError> {
    let v: Value = serde_json::from_str(out.trim())
        .map_err(|e| LlmError::Parse(format!("ответ не JSON: {e}")))?;
    if !v["error"].is_null() {
        return Err(AnthropicProvider::error_from(out));
    }
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    if let Some(blocks) = v["content"].as_array() {
        for b in blocks {
            match b["type"].as_str() {
                Some("text") => content.push_str(b["text"].as_str().unwrap_or_default()),
                Some("tool_use") => tool_calls.push(ToolCall {
                    id: b["id"].as_str().unwrap_or_default().to_string(),
                    name: b["name"].as_str().unwrap_or_default().to_string(),
                    arguments: b["input"].to_string(),
                }),
                _ => {}
            }
        }
    }
    let usage = v["usage"].as_object().map(|u| Usage {
        input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
        output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        cache_read: u
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write: u
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    });
    Ok(ChatResponse {
        content,
        tool_calls,
        usage,
        finish_reason: v["stop_reason"].as_str().map(str::to_string),
        model: v["model"].as_str().unwrap_or_default().to_string(),
    })
}

/// Накопитель стрим-событий Anthropic (публичен для тестов).
#[derive(Default)]
pub struct AnthropicStreamAcc {
    pub content: String,
    pub finish: Option<String>,
    pub usage: Option<Usage>,
    pub model: String,
    pub(crate) tool_idx: Option<(usize, String, String)>, // (index, id, name)
    pub(crate) args: String,
    pub(crate) last_delta: Option<String>,
    pub(crate) last_error: Option<String>,
}

/// Обработать событие стрима (JSON из строки `data:`).
pub fn anthropic_stream_event(acc: &mut AnthropicStreamAcc, data: &str) -> Option<String> {
    let v: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return None,
    };
    if !v["error"].is_null() {
        return Some(
            v["error"]["message"]
                .as_str()
                .unwrap_or("ошибка API")
                .to_string(),
        );
    }
    match v["type"].as_str() {
        Some("message_start") => {
            acc.model = v["message"]["model"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let it = v["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0);
            acc.usage = Some(Usage {
                input_tokens: it,
                output_tokens: 0,
                cache_read: v["message"]["usage"]["cache_read_input_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                cache_write: v["message"]["usage"]["cache_creation_input_tokens"]
                    .as_u64()
                    .unwrap_or(0),
            });
            None
        }
        Some("content_block_start") => {
            let b = &v["content_block"];
            if b["type"].as_str() == Some("tool_use") {
                acc.tool_idx = Some((
                    v["index"].as_u64().unwrap_or(0) as usize,
                    b["id"].as_str().unwrap_or_default().to_string(),
                    b["name"].as_str().unwrap_or_default().to_string(),
                ));
                acc.args.clear();
            }
            None
        }
        Some("content_block_delta") => {
            let d = &v["delta"];
            match d["type"].as_str() {
                Some("text_delta") => {
                    let t = d["text"].as_str().unwrap_or_default();
                    acc.content.push_str(t);
                    acc.last_delta = Some(t.to_string());
                }
                Some("input_json_delta") => {
                    acc.args
                        .push_str(d["partial_json"].as_str().unwrap_or_default());
                }
                _ => {}
            }
            None
        }
        Some("message_delta") => {
            acc.finish = v["delta"]["stop_reason"].as_str().map(str::to_string);
            let ot = v["usage"]["output_tokens"].as_u64().unwrap_or(0);
            let cr = v["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0);
            let cw = v["usage"]["cache_creation_input_tokens"]
                .as_u64()
                .unwrap_or(0);
            if let Some(u) = acc.usage.as_mut() {
                if cr > 0 {
                    u.cache_read = cr;
                }
                if cw > 0 {
                    u.cache_write = cw;
                }
                u.output_tokens = ot;
            }
            None
        }
        Some("message_stop") => Some("__STOP__".to_string()), // маркер конца
        _ => None,
    }
}

impl AnthropicStreamAcc {
    pub fn finalize(&self) -> ChatResponse {
        let mut tool_calls = Vec::new();
        if let Some((_, id, name)) = &self.tool_idx {
            tool_calls.push(ToolCall {
                id: id.clone(),
                name: name.clone(),
                arguments: if self.args.is_empty() {
                    "{}".into()
                } else {
                    self.args.clone()
                },
            });
        }
        ChatResponse {
            content: self.content.clone(),
            tool_calls,
            usage: self.usage,
            finish_reason: self.finish.clone(),
            model: self.model.clone(),
        }
    }
}

impl Provider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn tokens(&self) -> u64 {
        self.tokens
    }
    fn set_api_key(&mut self, key: String) {
        self.api_key = Some(key);
    }

    fn chat(&mut self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        if !req.stream {
            let body = self.request_body(req, false).to_string();
            let url = self.url();
            let headers = self.headers();
            let transport = self.transport.clone();
            let out = super::with_retry(3, move |_| transport.post(&url, &headers, &body, None))?;
            let resp = parse_anthropic_response(&out)?;
            self.tokens += resp.usage.as_ref().map(Usage::total).unwrap_or_default();
            return Ok(resp);
        }
        self.chat_stream(req, &mut |_| {})
    }

    fn chat_stream(
        &mut self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmError> {
        if !req.stream {
            return self.chat(req);
        }
        let body = self.request_body(req, true).to_string();
        let url = self.url();
        let headers = self.headers();
        let transport = self.transport.clone();

        let mut acc = AnthropicStreamAcc::default();
        {
            let mut on_line = |line: &str| {
                if let Some(data) = sse_data(line) {
                    if let Some(ev) = anthropic_stream_event(&mut acc, data) {
                        if ev == "__STOP__" {
                            return;
                        }
                        acc.last_error = Some(ev);
                    }
                    if let Some(t) = &acc.last_delta {
                        on_delta(StreamDelta {
                            text: Some(t.clone()),
                        });
                    }
                    acc.last_delta = None;
                }
            };
            let out = transport.post(&url, &headers, &body, Some(&mut on_line))?;
            if let Some(e) = acc.last_error.take() {
                return Err(Self::error_from(&format!(
                    "{{\"error\":{{\"message\":\"{e}\"}}}}"
                )));
            }
            if acc.content.is_empty() && acc.tool_idx.is_none() {
                let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
                if !v["error"].is_null() {
                    return Err(Self::error_from(&out));
                }
                if v.is_null() {
                    return Err(LlmError::Stream("пустой стрим от API".into()));
                }
                return parse_anthropic_response(&out);
            }
        }
        let mut resp = acc.finalize();
        if resp.usage.map(|u| u.total()) == Some(0) {
            resp.usage = Some(Usage::estimate(&resp.content));
        }
        self.tokens += resp.usage.as_ref().map(Usage::total).unwrap_or_default();
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;

    #[test]
    fn messages_shape() {
        let req = ChatRequest {
            model: "claude-x".into(),
            system: Some("sys".into()),
            messages: vec![
                Message::user("задача"),
                Message::assistant_with_calls(
                    "делаю",
                    vec![ToolCall {
                        id: "tu1".into(),
                        name: "bash".into(),
                        arguments: "{\"command\":\"ls\"}".into(),
                    }],
                ),
                Message::tool("tu1", "bash", "exit=0\na.py"),
            ],
            tools: vec![ToolDef {
                name: "bash".into(),
                description: "запуск".into(),
                parameters: json!({"type":"object"}),
            }],
            temperature: 0.7,
            max_tokens: None,
            stream: false,
            cache_key: None,
            cache_retention: None,
        };
        let p = AnthropicProvider::new("http://x/v1", Some("k".into()), "claude-x");
        let body = p.request_body(&req, false);
        assert_eq!(body["system"][0]["text"], "sys");
        assert_eq!(body["messages"][0]["content"][0]["type"], "text");
        let asst = &body["messages"][1]["content"];
        assert_eq!(asst[0]["text"], "делаю");
        assert_eq!(asst[1]["type"], "tool_use");
        assert_eq!(asst[1]["input"]["command"], "ls");
        let tool = &body["messages"][2]["content"][0];
        assert_eq!(tool["type"], "tool_result");
        assert_eq!(tool["tool_use_id"], "tu1");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn response_parse() {
        let out = r#"{"model":"claude-x","stop_reason":"tool_use","content":[{"type":"text","text":"смотрю"},{"type":"tool_use","id":"tu1","name":"read_file","input":{"path":"a.py"}}],"usage":{"input_tokens":9,"output_tokens":4}}"#;
        let r = parse_anthropic_response(out).unwrap();
        assert_eq!(r.content, "смотрю");
        assert_eq!(r.tool_calls[0].name, "read_file");
        assert_eq!(r.tool_calls[0].arguments, r#"{"path":"a.py"}"#);
        assert_eq!(r.usage.unwrap().total(), 13);
    }

    #[test]
    fn stream_events() {
        let mut acc = AnthropicStreamAcc::default();
        let events = [
            r#"{"type":"message_start","message":{"model":"claude-x","usage":{"input_tokens":11}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tu9","name":"bash"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"ls\"}"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":6}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let mut stopped = false;
        for e in events {
            if anthropic_stream_event(&mut acc, e).as_deref() == Some("__STOP__") {
                stopped = true;
            }
        }
        assert!(stopped);
        let r = acc.finalize();
        assert!(r.content.is_empty());
        assert_eq!(r.tool_calls[0].id, "tu9");
        assert_eq!(r.tool_calls[0].arguments, "{\"command\":\"ls\"}");
        assert_eq!(r.usage.unwrap().total(), 17);
    }

    #[test]
    fn text_stream_accumulates() {
        let mut acc = AnthropicStreamAcc::default();
        anthropic_stream_event(
            &mut acc,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"при"}}"#,
        );
        anthropic_stream_event(
            &mut acc,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"вет"}}"#,
        );
        assert_eq!(acc.content, "привет");
        assert_eq!(acc.last_delta.as_deref(), Some("вет"));
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::{Message, ToolDef};

    #[test]
    fn cache_breakpoints_on_stable_prefix() {
        let req = ChatRequest {
            model: String::new(),
            system: Some("стабильный промпт системы".into()),
            messages: vec![Message::user("задача")],
            tools: vec![ToolDef {
                name: "read_file".into(),
                description: "чтение".into(),
                parameters: serde_json::json!({"type": "object"}),
            }],
            temperature: 0.5,
            max_tokens: None,
            stream: false,
            cache_key: Some("s-1".into()),
            cache_retention: Some("1h".into()),
        };
        let body = anthropic_body(&req, "claude-x", None);
        // system — блок с cache_control и ttl из cache_retention
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["system"][0]["cache_control"]["ttl"], "1h");
        assert_eq!(body["system"][0]["text"], "стабильный промпт системы");
        // последний инструмент — брейкпоинт
        assert_eq!(body["tools"][0]["cache_control"]["type"], "ephemeral");
        // последнее сообщение — брейкпоинт (весь разговор кэшируется)
        let msgs = body["messages"].as_array().unwrap();
        let last = msgs.last().unwrap();
        assert_eq!(last["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(last["content"][0]["text"], "задача");
        // без retention — ttl по умолчанию 5m
        let mut req2 = req.clone();
        req2.cache_retention = None;
        let body2 = anthropic_body(&req2, "claude-x", None);
        assert_eq!(body2["system"][0]["cache_control"]["ttl"], "5m");
    }
}
