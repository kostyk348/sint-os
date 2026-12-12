//! Провайдер ChatGPT-подписки (Codex-бэкенд OpenAI Responses API).
//!
//! Позволяет использовать ChatGPT Plus/Pro-подписку как бэкенд модели:
//! POST {base}/responses с Bearer-токеном учётки и заголовком
//! ChatGPT-Account-Id. Формат — Responses API: instructions + input-items,
//! стриминг — SSE-события `response.output_text.delta` и др.
//!
//! Токены импортируются из `~/.codex/auth.json` (Codex CLI):
//! {tokens: {access_token, refresh_token, account_id}}. Рефреш —
//! POST https://auth.openai.com/oauth/token (client_id Codex CLI).

use std::cell::RefCell;

use super::{
    sse_data, ChatRequest, ChatResponse, CurlTransport, LlmError, Provider, Role, StreamDelta,
    ToolCall, ToolDef, Usage,
};
use serde_json::{json, Value};

pub const CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
pub const OPENAI_AUTH_REFRESH_URL: &str = "https://auth.openai.com/oauth/token";
/// Публичный OAuth client_id Codex CLI (нужен для refresh_token).
pub const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

pub struct CodexProvider {
    pub base_url: String,
    /// OAuth access-токен учётки ChatGPT (не API-ключ!).
    pub access_token: String,
    /// Id учётки (auth.json → tokens.account_id) — заголовок ChatGPT-Account-Id.
    pub account_id: Option<String>,
    /// Refresh-токен для автообновления при отказе (опционально).
    pub refresh_token: Option<String>,
    /// Файл keys.env, куда перезаписывать свежие токены (None — не сохранять).
    pub keystore_path: Option<std::path::PathBuf>,
    pub model: String,
    pub temperature: f64,
    transport: CurlTransport,
    tokens: u64,
}

impl CodexProvider {
    pub fn new(
        base_url: impl Into<String>,
        access_token: String,
        account_id: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            access_token,
            account_id,
            refresh_token: None,
            keystore_path: None,
            model: model.into(),
            temperature: 0.7,
            transport: CurlTransport::new(180),
            tokens: 0,
        }
    }

    /// Указать refresh-токен и keystore для автообновления access-токена.
    pub fn with_refresh(
        &mut self,
        refresh_token: Option<String>,
        keystore_path: Option<std::path::PathBuf>,
    ) -> &mut Self {
        self.refresh_token = refresh_token.filter(|t| !t.is_empty());
        self.keystore_path = keystore_path;
        self
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.access_token),
            ),
        ];
        if let Some(id) = &self.account_id {
            h.push(("ChatGPT-Account-Id".to_string(), id.clone()));
        }
        h
    }

    /// Тело Responses API (публично для тестов): system → instructions,
    /// сообщения → input-items, инструменты → tools (function-схемы).
    pub fn request_body(&self, req: &ChatRequest, stream: bool) -> Value {
        let mut body = json!({
            "model": if req.model.is_empty() { self.model.clone() } else { req.model.clone() },
            "input": responses_input(req),
            "stream": stream,
            "store": false,
        });
        let instructions = system_of(req);
        if let Some(ins) = instructions {
            body["instructions"] = json!(ins);
        }
        if !req.tools.is_empty() {
            body["tools"] = Value::Array(req.tools.iter().map(tool_def_responses).collect());
        }
        body
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url.trim_end_matches('/'), path)
    }

    fn post_stream(
        &mut self,
        url: &str,
        body: &str,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<String, LlmError> {
        let headers = self.headers();
        let transport = self.transport.clone();
        transport.post(url, &headers, body, Some(&mut *on_line))
    }

    /// Обновить access-токен по refresh-токену; при успехе обновляет себя
    /// и сохраняет новые токены в keystore (keys.env), если он задан.
    pub fn refresh_access_token(&mut self) -> Result<String, LlmError> {
        let Some(rt) = self.refresh_token.clone() else {
            return Err(LlmError::NoKey(
                "refresh_token отсутствует: подключите учётку заново (GUI «Подключения» → импорт)"
                    .into(),
            ));
        };
        let body = json!({
            "grant_type": "refresh_token",
            "refresh_token": rt,
            "client_id": CODEX_CLIENT_ID,
        });
        let transport = CurlTransport::new(30);
        let raw = transport.post(
            OPENAI_AUTH_REFRESH_URL,
            &[("Content-Type".into(), "application/json".into())],
            &body.to_string(),
            None,
        )?;
        let v: Value = serde_json::from_str(raw.trim())
            .map_err(|e| LlmError::Parse(format!("токен-ответ: {e}")))?;
        let new_access = v["access_token"]
            .as_str()
            .ok_or_else(|| {
                LlmError::Parse(format!(
                    "в токен-ответе нет access_token: {}",
                    &raw[..raw.len().min(200)]
                ))
            })?
            .to_string();
        self.access_token = new_access.clone();
        // Пересохраняем в keys.env, чтобы пережило процесс.
        if let Some(path) = &self.keystore_path {
            let ks = super::KeyStore {
                path: Some(path.clone()),
            };
            let _ = ks.set("CHATGPT_ACCESS_TOKEN", &new_access);
            if let Some(nt) = v["refresh_token"].as_str() {
                let _ = ks.set("CHATGPT_REFRESH_TOKEN", nt);
                self.refresh_token = Some(nt.to_string());
            }
        }
        Ok(new_access)
    }
}

fn system_of(req: &ChatRequest) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = &req.system {
        if !s.is_empty() {
            parts.push(s.clone());
        }
    }
    for m in &req.messages {
        if matches!(m.role, Role::System) {
            parts.push(m.content.clone());
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// ChatRequest → массив input-items Responses API.
pub fn responses_input(req: &ChatRequest) -> Value {
    let mut items: Vec<Value> = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::System => {} // ушли в instructions
            Role::User => items.push(json!({
                "role": "user",
                "content": [{"type": "input_text", "text": m.content}],
            })),
            Role::Assistant => {
                for tc in &m.tool_calls {
                    items.push(json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": tc.arguments,
                    }));
                }
                if !m.content.is_empty() || m.tool_calls.is_empty() {
                    items.push(json!({
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": m.content}],
                    }));
                }
            }
            Role::Tool => items.push(json!({
                "type": "function_call_output",
                "call_id": m.tool_call_id.clone().unwrap_or_default(),
                "output": m.content,
            })),
        }
    }
    Value::Array(items)
}

fn tool_def_responses(t: &ToolDef) -> Value {
    json!({
        "type": "function",
        "name": t.name,
        "description": t.description,
        "parameters": t.parameters.clone(),
    })
}

/// Итоговый ответ из поля `response` события response.completed
/// (или из нестримингового JSON): output-items → текст + tool-вызовы.
pub fn responses_to_chat(v: &Value, model: &str) -> ChatResponse {
    let mut content = String::new();
    let mut calls: Vec<ToolCall> = Vec::new();
    for item in v["output"].as_array().cloned().unwrap_or_default() {
        match item["type"].as_str().unwrap_or("") {
            "message" => {
                for c in item["content"].as_array().cloned().unwrap_or_default() {
                    if c["type"].as_str() == Some("output_text") {
                        if let Some(t) = c["text"].as_str() {
                            content.push_str(t);
                        }
                    }
                }
            }
            "function_call" => {
                calls.push(ToolCall {
                    id: item["call_id"].as_str().unwrap_or_default().to_string(),
                    name: item["name"].as_str().unwrap_or_default().to_string(),
                    arguments: item["arguments"].as_str().unwrap_or("{}").to_string(),
                });
            }
            _ => {}
        }
    }
    let usage = v["usage"].as_object().map(|u| Usage {
        input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
        output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
        ..Default::default()
    });
    ChatResponse {
        content,
        tool_calls: calls,
        usage,
        finish_reason: Some("stop".into()),
        model: model.to_string(),
    }
}

/// Накопитель стриминга Responses API: текст → дельты, function_call → сбор.
#[derive(Default, Clone, Debug)]
pub struct CodexStreamAcc {
    pub text: String,
    pub calls: Vec<ToolCall>,
    /// Активный function_call: (call_id, name, накопленные arguments).
    current_call: Option<(String, String, String)>,
    pub usage: Option<Usage>,
    pub failed: Option<String>,
}

impl CodexStreamAcc {
    /// Пустой ли накопитель (нет ни текста, ни вызовов, ни usage).
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.calls.is_empty() && self.usage.is_none()
    }

    /// Обработать payload одного SSE-события; вернуть текстовую дельту.
    pub fn feed(&mut self, data: &str) -> Option<String> {
        let v: Value = serde_json::from_str(data).ok()?;
        match v["type"].as_str().unwrap_or("") {
            "response.output_text.delta" => {
                let d = v["delta"].as_str().unwrap_or_default().to_string();
                self.text.push_str(&d);
                (!d.is_empty()).then_some(d)
            }
            "response.output_item.added" => {
                if v["item"]["type"].as_str() == Some("function_call") {
                    self.current_call = Some((
                        v["item"]["call_id"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        v["item"]["name"].as_str().unwrap_or_default().to_string(),
                        String::new(),
                    ));
                }
                None
            }
            "response.function_call_arguments.delta" => {
                if let Some(cur) = self.current_call.as_mut() {
                    cur.2.push_str(v["delta"].as_str().unwrap_or_default());
                }
                None
            }
            "response.output_item.done" => {
                // Завершённый item: function_call — закрываем накопитель
                // (аргументы берём из done-item, а не из накопленных дельт —
                // так надёжнее при пропуске событий).
                if v["item"]["type"].as_str() == Some("function_call") {
                    let id = v["item"]["call_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let name = v["item"]["name"].as_str().unwrap_or_default().to_string();
                    let args = v["item"]["arguments"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_default();
                    self.current_call = None;
                    if !name.is_empty() {
                        self.calls.push(ToolCall {
                            id,
                            name,
                            arguments: args,
                        });
                    }
                }
                None
            }
            "response.completed" => {
                let resp = &v["response"];
                self.usage = resp["usage"].as_object().map(|u| Usage {
                    input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                    ..Default::default()
                });
                None
            }
            "response.failed" | "error" => {
                let msg = v["response"]["error"]["message"]
                    .as_str()
                    .or(v["message"].as_str())
                    .unwrap_or("неизвестная ошибка бэкенда")
                    .to_string();
                self.failed = Some(msg);
                None
            }
            _ => None,
        }
    }

    /// Итоговый ChatResponse после конца стрима.
    pub fn finish(self, model: &str) -> ChatResponse {
        ChatResponse {
            content: self.text,
            tool_calls: self.calls,
            usage: self.usage,
            finish_reason: Some("stop".into()),
            model: model.to_string(),
        }
    }
}

/// Ошибка-JSON вместо SSE (401/429/5xx от бэкенда) → короткое описание.
fn error_excerpt(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.starts_with("data:") || t.starts_with("event:") {
        return None; // похоже на SSE, не на ошибку
    }
    let v: Value = serde_json::from_str(t).ok()?;
    let msg = v["error"]["message"]
        .as_str()
        .or(v["detail"].as_str())
        .or(v["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| t.chars().take(160).collect());
    Some(msg)
}

impl Provider for CodexProvider {
    fn name(&self) -> &str {
        "codex"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn tokens(&self) -> u64 {
        self.tokens
    }

    fn chat_stream(
        &mut self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmError> {
        let body = self.request_body(req, true).to_string();
        let url = self.url("responses");
        let acc = RefCell::new(CodexStreamAcc::default());
        let mut on_line = |line: &str| {
            if let Some(data) = sse_data(line) {
                if let Some(delta) = acc.borrow_mut().feed(data) {
                    on_delta(StreamDelta { text: Some(delta) });
                }
            }
        };
        let mut raw = self.post_stream(&url, &body, &mut on_line)?;
        // Пустой SSE при JSON-ошибке (например, истёкший access-токен):
        // пробуем обновить токен и повторить один раз.
        if acc.borrow().is_empty() {
            if let Some(excerpt) = error_excerpt(&raw) {
                if self.refresh_access_token().is_ok() {
                    *acc.borrow_mut() = CodexStreamAcc::default();
                    raw = self.post_stream(&url, &body, &mut on_line)?;
                } else {
                    return Err(LlmError::Http {
                        status: 401,
                        body: excerpt,
                    });
                }
            }
        }
        let a = acc.into_inner();
        if let Some(msg) = a.failed {
            return Err(LlmError::Http {
                status: 400,
                body: msg,
            });
        }
        if a.is_empty() {
            return Err(LlmError::Parse(format!(
                "пустой ответ codex-бэкенда: {}",
                raw.chars().take(200).collect::<String>()
            )));
        }
        let resp = a.finish(&self.model);
        self.tokens = resp.usage.as_ref().map(|u| u.total()).unwrap_or(0);
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;
    use serde_json::json;

    fn req() -> ChatRequest {
        ChatRequest {
            model: String::new(),
            system: Some("Ты краткий ассистент.".into()),
            messages: vec![
                Message::user("привет"),
                Message::assistant_with_calls(
                    "",
                    vec![ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        arguments: r#"{"cmd":"ls"}"#.into(),
                    }],
                ),
                Message::tool("c1", "bash", "a.py"),
            ],
            tools: vec![ToolDef {
                name: "bash".into(),
                description: "исполняет bash".into(),
                parameters: json!({"type": "object", "properties": {}}),
            }],
            temperature: 0.5,
            max_tokens: None,
            stream: false,
            cache_key: None,
            cache_retention: None,
        }
    }

    #[test]
    fn body_shape() {
        let mut p = CodexProvider::new(CODEX_BASE, "tok".into(), Some("acc".into()), "gpt-5-codex");
        p.with_refresh(Some("rt".into()), None);
        let b = p.request_body(&req(), false);
        assert_eq!(b["model"], json!("gpt-5-codex"));
        assert_eq!(b["store"], json!(false));
        assert_eq!(b["instructions"], json!("Ты краткий ассистент."));
        let items = b["input"].as_array().unwrap();
        assert_eq!(
            items.len(),
            3,
            "user + function_call + function_call_output"
        );
        assert_eq!(items[0]["content"][0]["type"], json!("input_text"));
        assert_eq!(items[1]["type"], json!("function_call"));
        assert_eq!(items[2]["type"], json!("function_call_output"));
        assert_eq!(items[2]["call_id"], json!("c1"));
        assert_eq!(b["tools"][0]["type"], json!("function"));
        assert_eq!(b["tools"][0]["name"], json!("bash"));
        // заголовки: Bearer + ChatGPT-Account-Id
        let h = p.headers();
        assert!(h
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer tok"));
        assert!(h
            .iter()
            .any(|(k, v)| k == "ChatGPT-Account-Id" && v == "acc"));
    }

    #[test]
    fn stream_acc_text_and_tools() {
        let mut acc = CodexStreamAcc::default();
        let d1 = acc
            .feed(r#"{"type":"response.output_text.delta","delta":"при"}"#)
            .unwrap();
        let _ = acc.feed(r#"{"type":"response.output_text.delta","delta":"вет"}"#);
        assert_eq!(d1, "при");
        let _ = acc.feed(r#"{"type":"response.output_item.added","item":{"type":"function_call","call_id":"c9","name":"write_file"}}"#);
        let _ =
            acc.feed(r#"{"type":"response.function_call_arguments.delta","delta":"{\"path\":"}"#);
        let _ =
            acc.feed(r#"{"type":"response.function_call_arguments.delta","delta":"\"a.py\"}"}"#);
        let _ = acc.feed(r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"c9","name":"write_file","arguments":"{\"path\":\"a.py\"}"}}"#);
        let _ = acc.feed(r#"{"type":"response.completed","response":{"usage":{"input_tokens":11,"output_tokens":7},"output":[]}}"#);
        let r = acc.finish("gpt-5-codex");
        assert_eq!(r.content, "привет", "дельты склеились: «при»+«вет»");
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].name, "write_file");
        assert_eq!(r.tool_calls[0].arguments, r#"{"path":"a.py"}"#);
        assert_eq!(r.usage.unwrap().total(), 18);
        assert!(!r.content.is_empty());
    }

    #[test]
    fn completed_json_to_chat() {
        let v = json!({
            "output": [
                {"type": "message", "content": [{"type": "output_text", "text": "готово"}]},
                {"type": "function_call", "call_id": "cx", "name": "bash", "arguments": "{}"}
            ],
            "usage": {"input_tokens": 3, "output_tokens": 4}
        });
        let r = responses_to_chat(&v, "m");
        assert_eq!(r.content, "готово");
        assert_eq!(r.tool_calls[0].id, "cx");
        assert_eq!(r.usage.unwrap().total(), 7);
    }

    #[test]
    fn error_excerpt_detection() {
        assert_eq!(
            error_excerpt(r#"{"error":{"message":"token expired"}}"#).as_deref(),
            Some("token expired")
        );
        assert_eq!(
            error_excerpt(r#"{"detail": "unauthorized"}"#).as_deref(),
            Some("unauthorized")
        );
        assert_eq!(error_excerpt(""), None);
        assert_eq!(
            error_excerpt("event: ping\ndata: {}"),
            None,
            "SSE — не ошибка"
        );
    }
}
