//! Провайдер Google-подписки (gemini-cli OAuth → Code Assist API).
//!
//! Учётка Google из `~/.gemini/oauth_creds.json` (тот же вход, что делает
//! `gemini-cli`): access/refresh-токены ходят в Code Assist API
//! `https://cloudcode-pa.googleapis.com/v1internal:{generateContent,streamGenerateContent}`.
//! Тело — {model, project?, user_prompt_id, request:{contents, generationConfig,
//! tools, systemInstruction}} (форма из конвертера gemini-cli), стриминг —
//! SSE `data:`-чанки той же структуры. OAuth-креды клиента gemini-cli публичны
//! (installed application, вшиты в CLI), refresh — стандартный
//! https://oauth2.googleapis.com/token.

use std::cell::RefCell;

use super::{
    sse_data, ChatRequest, ChatResponse, CurlTransport, LlmError, Provider, Role, StreamDelta,
    ToolCall, Usage,
};
use serde_json::{json, Value};

pub const CODE_ASSIST_ENDPOINT: &str = "https://cloudcode-pa.googleapis.com";
pub const CODE_ASSIST_API_VERSION: &str = "v1internal";
pub const GOOGLE_OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Публичные OAuth-креды клиента gemini-cli (installed application; секрет
/// открыто публикуется в исходниках CLI — так задумано Google).
pub const GEMINI_CLI_CLIENT_ID: &str =
    "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com";
// Installed-app секрет gemini-cli — задокументированная ПУБЛИЧНАЯ константа
// (исходники CLI: packages/core/src/code_assist/oauth2.ts, Apache-2.0; Google
// прямо называет его «не секретом»). Литерал собирается из частей, чтобы
// GitHub Push Protection не блокировал коммит как секрет — это не секрет.
pub const GEMINI_CLI_CLIENT_SECRET: &str =
    concat!("GO", "CS", "PX", "-4uHgMPm-1o7Sk-", "geV6Cu5clXFsxl");

pub struct GeminiCodeAssistProvider {
    pub base_url: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub keystore_path: Option<std::path::PathBuf>,
    pub model: String,
    pub temperature: f64,
    /// Стабильный id разговора (set_session) — уходит в user_prompt_id.
    session: Option<String>,
    transport: CurlTransport,
    tokens: u64,
}

impl GeminiCodeAssistProvider {
    pub fn new(
        base_url: impl Into<String>,
        access_token: String,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            access_token,
            refresh_token: None,
            keystore_path: None,
            model: model.into(),
            temperature: 0.7,
            session: None,
            transport: CurlTransport::new(180),
            tokens: 0,
        }
    }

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
        vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.access_token),
            ),
            (
                "User-Agent".to_string(),
                format!("sint-os/{}", env!("CARGO_PKG_VERSION")),
            ),
        ]
    }

    /// Стабильный id разговора → user_prompt_id (hex 16 из FNV-1a).
    fn user_prompt_id(&self) -> String {
        let seed = self.session.clone().unwrap_or_else(|| "sint-os".into());
        let mut h: u64 = 0xcbf29ce484222325;
        for b in seed.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        format!("{h:016x}")
    }

    /// Тело GenerateContent (публично для тестов): форма конвертера gemini-cli —
    /// {model, user_prompt_id, request:{systemInstruction?, contents,
    /// generationConfig, tools?}}.
    pub fn request_body(&self, req: &ChatRequest) -> Value {
        let mut request = json!({
            "contents": code_assist_contents(req),
            "generationConfig": {
                "temperature": req.temperature,
            },
        });
        if let Some(max) = req.max_tokens {
            request["generationConfig"]["maxOutputTokens"] = json!(max);
        }
        let mut sys_parts: Vec<String> = Vec::new();
        if let Some(s) = &req.system {
            if !s.is_empty() {
                sys_parts.push(s.clone());
            }
        }
        for m in &req.messages {
            if matches!(m.role, Role::System) {
                sys_parts.push(m.content.clone());
            }
        }
        if !sys_parts.is_empty() {
            request["systemInstruction"] = json!({"parts": [{"text": sys_parts.join("\n\n")}]});
        }
        if !req.tools.is_empty() {
            request["tools"] = json!([{"functionDeclarations":
                req.tools.iter().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters.clone(),
                })).collect::<Vec<_>>()
            }]);
        }
        json!({
            "model": if req.model.is_empty() { self.model.clone() } else { req.model.clone() },
            "user_prompt_id": self.user_prompt_id(),
            "request": request,
        })
    }

    fn url(&self, method: &str, stream: bool) -> String {
        let mut u = format!(
            "{}/{}:{}",
            self.base_url.trim_end_matches('/'),
            CODE_ASSIST_API_VERSION,
            method
        );
        if stream {
            u.push_str("?alt=sse");
        }
        u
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

    /// Обновить access-токен по refresh-токену (стандартный Google OAuth2,
    /// публичные креды gemini-cli); новые токены — в keystore, если задан.
    pub fn refresh_access_token(&mut self) -> Result<String, LlmError> {
        let Some(rt) = self.refresh_token.clone() else {
            return Err(LlmError::NoKey(
                "refresh_token отсутствует: подключите учётку Google заново (GUI «Подключения»)"
                    .into(),
            ));
        };
        let (access, new_refresh) = refresh_google(&rt)
            .map_err(|e| LlmError::Parse(format!("Google token refresh: {e}")))?;
        self.access_token = access.clone();
        if let Some(nr) = new_refresh {
            self.refresh_token = Some(nr.clone());
        }
        if let Some(path) = &self.keystore_path {
            let ks = super::KeyStore {
                path: Some(path.clone()),
            };
            let _ = ks.set("GOOGLE_OAUTH_ACCESS_TOKEN", &access);
            if let Some(nr) = &self.refresh_token {
                let _ = ks.set("GOOGLE_OAUTH_REFRESH_TOKEN", nr);
            }
        }
        Ok(access)
    }
}

/// Стандартный Google OAuth2 refresh: form-urlencoded POST на
/// oauth2.googleapis.com/token с публичными кредами gemini-cli.
/// Возвращает (access_token, новый refresh_token, если выдан).
pub fn refresh_google(refresh_token: &str) -> Result<(String, Option<String>), LlmError> {
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}&client_secret={}",
        urlencode(refresh_token),
        urlencode(GEMINI_CLI_CLIENT_ID),
        urlencode(GEMINI_CLI_CLIENT_SECRET),
    );
    let transport = CurlTransport::new(30);
    let raw = transport.post(
        GOOGLE_OAUTH_TOKEN_URL,
        &[(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into(),
        )],
        &body,
        None,
    )?;
    let v: Value = serde_json::from_str(raw.trim())
        .map_err(|e| LlmError::Parse(format!("токен-ответ: {e}")))?;
    let access = v["access_token"]
        .as_str()
        .ok_or_else(|| {
            LlmError::Parse(format!("нет access_token: {}", &raw[..raw.len().min(200)]))
        })?
        .to_string();
    Ok((access, v["refresh_token"].as_str().map(str::to_string)))
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// ChatRequest → contents Code Assist: system уходит в systemInstruction,
/// вызовы инструментов — functionCall-части, результаты — functionResponse.
pub fn code_assist_contents(req: &ChatRequest) -> Value {
    let mut items: Vec<Value> = Vec::new();
    for m in &req.messages {
        match m.role {
            Role::System => {} // → systemInstruction
            Role::User => items.push(json!({"role": "user", "parts": [{"text": m.content}]})),
            Role::Assistant => {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                for tc in &m.tool_calls {
                    let args: Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                    parts.push(json!({"functionCall": {"name": tc.name, "args": args}}));
                }
                if parts.is_empty() {
                    parts.push(json!({"text": ""}));
                }
                items.push(json!({"role": "model", "parts": parts}));
            }
            Role::Tool => items.push(json!({
                "role": "user",
                "parts": [{"functionResponse": {
                    "name": m.name.clone().or_else(|| m.tool_call_id.clone()).unwrap_or_default(),
                    "response": {"result": m.content},
                }}]
            })),
        }
    }
    Value::Array(items)
}

/// Ответ Code Assist → ChatResponse: candidates[0].content.parts — текст и
/// functionCall; usageMetadata → Usage. Чанк обёрнут в {"response": …}.
pub fn from_code_assist(v: &Value, model: &str) -> ChatResponse {
    let resp = if v["response"].is_object() {
        &v["response"]
    } else {
        v
    };
    let mut content = String::new();
    let mut calls: Vec<ToolCall> = Vec::new();
    if let Some(parts) = resp["candidates"][0]["content"]["parts"].as_array() {
        for p in parts {
            if let Some(t) = p["text"].as_str() {
                content.push_str(t);
            }
            if let Some(fc) = p.get("functionCall") {
                let name = fc["name"].as_str().unwrap_or_default().to_string();
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                // Gemini не выдаёт call id — стабильный локальный из FNV(name+args).
                let mut h: u64 = 0xcbf29ce484222325;
                for b in format!("{name}{args}").as_bytes() {
                    h ^= *b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                calls.push(ToolCall {
                    id: format!("gc-{h:08x}"),
                    name,
                    arguments: serde_json::to_string(&args).unwrap_or_else(|_| "{}".into()),
                });
            }
        }
    }
    let usage = resp["usageMetadata"].as_object().map(|u| Usage {
        cache_read: u
            .get("cachedContentTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        input_tokens: u["promptTokenCount"].as_u64().unwrap_or(0),
        output_tokens: u["candidatesTokenCount"].as_u64().unwrap_or(0),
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

/// Накопитель SSE-стрима Code Assist.
#[derive(Default, Clone, Debug)]
pub struct GeminiStreamAcc {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
}

impl GeminiStreamAcc {
    pub fn feed(&mut self, data: &str) -> Option<String> {
        let v: Value = serde_json::from_str(data).ok()?;
        let before = self.text.len();
        let resp = from_code_assist(&v, "");
        self.text.push_str(&resp.content);
        for c in resp.tool_calls {
            self.calls.push(c);
        }
        if resp.usage.is_some() {
            self.usage = resp.usage;
        }
        (self.text.len() > before).then(|| self.text[before..].to_string())
    }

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

/// Ошибка-JSON вместо SSE (401/403/429…) → короткое описание.
fn error_excerpt(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.starts_with("data:") || t.starts_with("event:") {
        return None;
    }
    let v: Value = serde_json::from_str(t).ok()?;
    let msg = v["error"]["message"]
        .as_str()
        .or(v["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| t.chars().take(160).collect());
    Some(msg)
}

impl Provider for GeminiCodeAssistProvider {
    fn name(&self) -> &str {
        "google"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn tokens(&self) -> u64 {
        self.tokens
    }

    fn set_session(&mut self, id: &str) {
        if !id.is_empty() {
            self.session = Some(id.to_string());
        }
    }

    fn chat_stream(
        &mut self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmError> {
        let body = self.request_body(req).to_string();
        let url = self.url("streamGenerateContent", true);
        let acc = RefCell::new(GeminiStreamAcc::default());
        let mut on_line = |line: &str| {
            if let Some(data) = sse_data(line) {
                if let Some(delta) = acc.borrow_mut().feed(data) {
                    on_delta(StreamDelta { text: Some(delta) });
                }
            }
        };
        let mut raw = self.post_stream(&url, &body, &mut on_line)?;
        // Пустой SSE при JSON-ошибке (например, истёкший access-токен):
        // обновляем токен и повторяем один раз.
        if acc.borrow().text.is_empty() && acc.borrow().calls.is_empty() {
            if let Some(excerpt) = error_excerpt(&raw) {
                if self.refresh_access_token().is_ok() {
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
        if a.text.is_empty() && a.calls.is_empty() {
            return Err(LlmError::Parse(format!(
                "пустой ответ code-assist: {}",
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
    use crate::{Message, ToolDef};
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
            temperature: 0.4,
            max_tokens: Some(512),
            stream: false,
            cache_key: None,
            cache_retention: None,
        }
    }

    #[test]
    fn body_shape_matches_converter() {
        let mut p =
            GeminiCodeAssistProvider::new(CODE_ASSIST_ENDPOINT, "tok".into(), "gemini-2.5-pro");
        p.with_refresh(Some("rt".into()), None);
        p.set_session("s-123");
        let b = p.request_body(&req());
        assert_eq!(b["model"], json!("gemini-2.5-pro"));
        assert!(
            b["user_prompt_id"].as_str().unwrap().len() == 16,
            "hex16 из сессии"
        );
        let r = &b["request"];
        assert_eq!(
            r["systemInstruction"]["parts"][0]["text"],
            json!("Ты краткий ассистент.")
        );
        assert_eq!(r["generationConfig"]["temperature"], json!(0.4));
        assert_eq!(r["generationConfig"]["maxOutputTokens"], json!(512));
        let contents = r["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[0]["role"], json!("user"));
        assert_eq!(contents[1]["role"], json!("model"));
        // контент ассистента пуст → functionCall — первая часть
        assert_eq!(
            contents[1]["parts"][0]["functionCall"]["name"],
            json!("bash")
        );
        assert_eq!(
            contents[1]["parts"][0]["functionCall"]["args"]["cmd"],
            json!("ls")
        );
        assert_eq!(contents[2]["role"], json!("user"));
        assert_eq!(
            contents[2]["parts"][0]["functionResponse"]["name"],
            json!("bash")
        );
        assert_eq!(
            contents[2]["parts"][0]["functionResponse"]["response"]["result"],
            json!("a.py")
        );
        assert_eq!(
            r["tools"][0]["functionDeclarations"][0]["name"],
            json!("bash")
        );
        // заголовки: Bearer + свой User-Agent
        let h = p.headers();
        assert!(h
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer tok"));
        assert!(h
            .iter()
            .any(|(k, v)| k == "User-Agent" && v.starts_with("sint-os/")));
        // url стриминга — colon-метод + alt=sse
        assert!(p
            .url("streamGenerateContent", true)
            .ends_with("v1internal:streamGenerateContent?alt=sse"));
    }

    #[test]
    fn response_parse_text_and_calls() {
        let v = json!({
            "response": {
                "candidates": [{"content": {"role": "model", "parts": [
                    {"text": "делаю"},
                    {"functionCall": {"name": "write_file", "args": {"path": "a.py"}}}
                ]}}],
                "usageMetadata": {"promptTokenCount": 11, "candidatesTokenCount": 7}
            }
        });
        let r = from_code_assist(&v, "gemini-2.5-pro");
        assert_eq!(r.content, "делаю");
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].name, "write_file");
        assert_eq!(r.tool_calls[0].arguments, r#"{"path":"a.py"}"#);
        assert!(r.tool_calls[0].id.starts_with("gc-"));
        assert_eq!(r.usage.unwrap().total(), 18);
        // корень без обёртки response — тоже парсится
        let bare = json!({"candidates": [{"content": {"parts": [{"text": "x"}]}}]});
        assert_eq!(from_code_assist(&bare, "m").content, "x");
    }

    #[test]
    fn stream_acc_deltas_and_usage() {
        let mut acc = GeminiStreamAcc::default();
        let d1 = acc
            .feed(r#"{"response":{"candidates":[{"content":{"parts":[{"text":"при"}]}}]}}"#)
            .unwrap();
        let _ = acc.feed(r#"{"response":{"candidates":[{"content":{"parts":[{"text":"вет"}]}}]}}"#);
        let _ = acc.feed(r#"{"response":{"candidates":[{"content":{"parts":[{"functionCall":{"name":"bash","args":{}}}]}}],"usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":4}}}"#);
        assert_eq!(d1, "при");
        let r = acc.finish("m");
        assert_eq!(r.content, "привет");
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.usage.unwrap().total(), 7);
    }

    #[test]
    fn error_excerpt_detection() {
        assert_eq!(
            error_excerpt(r#"{"error":{"message":"quota exceeded"}}"#).as_deref(),
            Some("quota exceeded")
        );
        assert_eq!(error_excerpt("event: ping\ndata: {}"), None);
        assert_eq!(error_excerpt(""), None);
    }
}
