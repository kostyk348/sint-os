//! Провайдер OpenAI-совместимого Chat Completions API (включая локальные
//! серверы llama.cpp / ollama / OpenRouter / dso-ai-runtime).

use super::{
    sse_data, ChatRequest, ChatResponse, CurlTransport, LlmError, Provider, Role, StreamDelta,
    ToolCall, ToolDef, Usage,
};
use serde_json::{json, Value};

pub struct OpenAiProvider {
    /// Стабильный id разговора (x-opencode-session для opencode.ai/inference).
    pub session: Option<String>,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub temperature: f64,
    pub max_tokens: Option<u64>,
    transport: CurlTransport,
    tokens: u64,
}

impl OpenAiProvider {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            session: None,
            model: model.into(),
            temperature: 0.7,
            max_tokens: None,
            transport: CurlTransport::new(180),
            tokens: 0,
        }
    }

    fn stable_id(seed: &str) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in seed.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        format!("{h:016x}")
    }

    fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
        if let Some(k) = &self.api_key {
            h.push(("Authorization".to_string(), format!("Bearer {k}")));
        }
        if self.base_url.contains("opencode.ai/inference") {
            // Требование OpenCode Go: свой User-Agent и стабильный session ID
            // на каждый разговор.
            h.push((
                "User-Agent".to_string(),
                format!("sint-os/{}", env!("CARGO_PKG_VERSION")),
            ));
            let seed = self.session.clone().unwrap_or_else(|| "sint-os".into());
            h.push(("x-opencode-session".to_string(), Self::stable_id(&seed)));
        }
        h
    }

    /// Тело запроса (публично для тестов контракта с API).
    pub fn request_body(&self, req: &ChatRequest, stream: bool) -> Value {
        let mut body = json!({
            "model": if req.model.is_empty() { self.model.clone() } else { req.model.clone() },
            "temperature": req.temperature,
            "messages": openai_messages(req),
        });
        if !req.tools.is_empty() {
            body["tools"] = Value::Array(req.tools.iter().map(tool_def_openai).collect());
        }
        if let Some(mt) = req.max_tokens.or(self.max_tokens) {
            body["max_tokens"] = json!(mt);
        }
        if stream {
            body["stream"] = json!(true);
            body["stream_options"] = json!({"include_usage": true});
        }
        // Кэш-роутинг (ТЗ-2.0 §P3): ключ направляет запросы с общим префиксом
        // в один шард; retention — явный выбор оператора.
        if let Some(k) = &req.cache_key {
            body["prompt_cache_key"] = json!(k);
        }
        if let Some(r) = &req.cache_retention {
            body["prompt_cache_retention"] = json!(r);
        }
        body
    }

    fn url(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn error_from(out: &str) -> LlmError {
        let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or("неизвестная ошибка API")
            .to_string();
        let status = v["error"]["status_code"].as_u64().unwrap_or(500) as u32;
        LlmError::Http { status, body: msg }
    }

    fn non_stream(&mut self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let body = self.request_body(req, false).to_string();
        let url = self.url();
        let headers = self.headers();
        let transport = self.transport.clone();
        let out = super::with_retry(3, move |_| transport.post(&url, &headers, &body, None))?;
        if let Some(idx) = out.find("\"error\"") {
            let tail = &out[idx.saturating_sub(1)..];
            if serde_json::from_str::<Value>(out.trim())
                .map(|v| !v["error"].is_null())
                .unwrap_or(false)
                || tail.len() < out.len()
            {
                return Err(Self::error_from(&out));
            }
        }
        let resp = parse_openai_response(&out)?;
        self.tokens += resp.usage.as_ref().map(Usage::total).unwrap_or_default();
        Ok(resp)
    }
}

impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        "openai"
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn set_session(&mut self, id: &str) {
        if !id.is_empty() {
            self.session = Some(id.to_string());
        }
    }

    fn tokens(&self) -> u64 {
        self.tokens
    }
    fn set_api_key(&mut self, key: String) {
        self.api_key = Some(key);
    }

    fn chat(&mut self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        if !req.stream {
            return self.non_stream(req);
        }
        self.chat_stream(req, &mut |_| {})
    }

    fn chat_stream(
        &mut self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmError> {
        if !req.stream {
            return self.non_stream(req);
        }
        let body = self.request_body(req, true).to_string();
        let url = self.url();
        let headers = self.headers();
        let transport = self.transport.clone();

        let mut acc = OpenAiStreamAcc::default();
        let mut saw_error = false;
        {
            let mut on_line = |line: &str| {
                if openai_stream_line(&mut acc, line).is_some() {
                    saw_error = true;
                }
                if let Some(t) = &acc.last_delta {
                    on_delta(StreamDelta {
                        text: Some(t.clone()),
                    });
                }
                acc.last_delta = None;
            };
            let out = transport.post(&url, &headers, &body, Some(&mut on_line))?;
            if saw_error {
                return Err(Self::error_from(&out));
            }
            if acc.content.is_empty() && acc.fragments.is_empty() {
                // Сервер не ответил стримом: либо ошибка, либо обычный JSON.
                let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
                if !v["error"].is_null() {
                    return Err(Self::error_from(&out));
                }
                if v.is_null() {
                    return Err(LlmError::Stream("пустой стрим от API".into()));
                }
                return parse_openai_response(&out);
            }
        }
        let mut resp = acc.finalize();
        if resp.usage.is_none() {
            resp.usage = Some(Usage::estimate(&resp.content));
        }
        self.tokens += resp.usage.as_ref().map(Usage::total).unwrap_or_default();
        Ok(resp)
    }
}

// ---------- сборка запроса ----------

pub fn tool_def_openai(t: &ToolDef) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": t.name,
            "description": t.description,
            "parameters": t.parameters,
        }
    })
}

pub fn openai_messages(req: &ChatRequest) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(sys) = &req.system {
        out.push(json!({"role": "system", "content": sys}));
    }
    for m in &req.messages {
        match m.role {
            Role::System => out.push(json!({"role": "system", "content": m.content})),
            Role::User => out.push(json!({"role": "user", "content": m.content})),
            Role::Assistant => {
                let mut o = json!({"role": "assistant"});
                o["content"] = if m.content.is_empty() && !m.tool_calls.is_empty() {
                    Value::Null
                } else {
                    json!(m.content)
                };
                if !m.tool_calls.is_empty() {
                    o["tool_calls"] = Value::Array(
                        m.tool_calls
                            .iter()
                            .map(|tc| {
                                json!({
                                    "id": tc.id,
                                    "type": "function",
                                    "function": {"name": tc.name, "arguments": tc.arguments},
                                })
                            })
                            .collect(),
                    );
                }
                out.push(o);
            }
            Role::Tool => out.push(json!({
                "role": "tool",
                "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                "content": m.content,
            })),
        }
    }
    out
}

// ---------- разбор ответа ----------

pub fn parse_openai_response(out: &str) -> Result<ChatResponse, LlmError> {
    let v: Value = serde_json::from_str(out.trim())
        .map_err(|e| LlmError::Parse(format!("ответ не JSON: {e}")))?;
    if !v["error"].is_null() {
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or("ошибка API")
            .to_string();
        return Err(LlmError::Http {
            status: v["error"]["status_code"].as_u64().unwrap_or(500) as u32,
            body: msg,
        });
    }
    let choice = v["choices"]
        .get(0)
        .ok_or_else(|| LlmError::Parse("нет choices[0] в ответе".into()))?;
    let msg = &choice["message"];
    let content = msg["content"].as_str().unwrap_or_default().to_string();
    let mut tool_calls = Vec::new();
    if let Some(arr) = msg["tool_calls"].as_array() {
        for (i, tc) in arr.iter().enumerate() {
            tool_calls.push(ToolCall {
                id: tc["id"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{i}")),
                name: tc["function"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                arguments: tc["function"]["arguments"]
                    .as_str()
                    .unwrap_or("{}")
                    .to_string(),
            });
        }
    }
    let usage = v["usage"].as_object().map(|u| Usage {
        input_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
        cache_read: u
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: u
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        ..Default::default()
    });
    Ok(ChatResponse {
        content,
        tool_calls,
        usage,
        finish_reason: choice["finish_reason"].as_str().map(str::to_string),
        model: v["model"].as_str().unwrap_or_default().to_string(),
    })
}

// ---------- стрим ----------

/// Накопитель SSE-чанков OpenAI (публичен для тестов).
#[derive(Default)]
pub struct OpenAiStreamAcc {
    pub content: String,
    pub finish: Option<String>,
    pub usage: Option<Usage>,
    pub model: String,
    pub(crate) fragments: Vec<(Option<String>, Option<String>, String)>,
    pub(crate) last_delta: Option<String>,
}

/// Обработать одну строку стрима. `Some(ошибка)` — API вернул ошибку.
pub fn openai_stream_line(acc: &mut OpenAiStreamAcc, line: &str) -> Option<String> {
    let data = sse_data(line)?;
    if data == "[DONE]" {
        return None;
    }
    let v: Value = match serde_json::from_str(data) {
        Ok(v) => v,
        Err(_) => return None, // служебные строки ignore-моделей
    };
    if !v["error"].is_null() {
        return Some(
            v["error"]["message"]
                .as_str()
                .unwrap_or("ошибка API")
                .to_string(),
        );
    }
    if let Some(m) = v["model"].as_str() {
        acc.model = m.to_string();
    }
    if let Some(u) = v["usage"].as_object() {
        acc.usage = Some(Usage {
            input_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
            cache_read: u
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: u
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            ..Default::default()
        });
    }
    let choice = match v["choices"].get(0) {
        Some(c) => c,
        None => return None,
    };
    if let Some(f) = choice["finish_reason"].as_str() {
        acc.finish = Some(f.to_string());
    }
    let delta = &choice["delta"];
    if let Some(t) = delta["content"].as_str() {
        if !t.is_empty() {
            acc.content.push_str(t);
            acc.last_delta = Some(t.to_string());
        }
    }
    if let Some(tcs) = delta["tool_calls"].as_array() {
        for tc in tcs {
            let idx = tc["index"].as_u64().unwrap_or(0) as usize;
            while acc.fragments.len() <= idx {
                acc.fragments.push((None, None, String::new()));
            }
            let slot = &mut acc.fragments[idx];
            if let Some(id) = tc["id"].as_str() {
                slot.0 = Some(id.to_string());
            }
            if let Some(n) = tc["function"]["name"].as_str() {
                slot.1 = Some(n.to_string());
            }
            if let Some(a) = tc["function"]["arguments"].as_str() {
                slot.2.push_str(a);
            }
        }
    }
    None
}

impl OpenAiStreamAcc {
    pub fn finalize(&self) -> ChatResponse {
        let tool_calls = self
            .fragments
            .iter()
            .enumerate()
            .filter(|(_, (_, name, args))| name.is_some() || !args.is_empty())
            .map(|(i, (id, name, args))| ToolCall {
                id: id.clone().unwrap_or_else(|| format!("call_{i}")),
                name: name.clone().unwrap_or_default(),
                arguments: if args.is_empty() {
                    "{}".into()
                } else {
                    args.clone()
                },
            })
            .collect();
        ChatResponse {
            content: self.content.clone(),
            tool_calls,
            usage: self.usage,
            finish_reason: self.finish.clone(),
            model: self.model.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;

    #[test]
    fn request_shape_with_tools() {
        let p = OpenAiProvider::new("http://x/v1", Some("k".into()), "m1");
        let req = ChatRequest {
            model: "m1".into(),
            system: Some("sys".into()),
            messages: vec![
                Message::user("привет"),
                Message::assistant_with_calls(
                    "",
                    vec![ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        arguments: "{\"a\":1}".into(),
                    }],
                ),
                Message::tool("c1", "bash", "exit=0"),
            ],
            tools: vec![ToolDef {
                name: "bash".into(),
                description: "запуск".into(),
                parameters: json!({"type": "object"}),
            }],
            temperature: 0.7,
            max_tokens: Some(1024),
            stream: false,
            cache_key: None,
            cache_retention: None,
        };
        let body = p.request_body(&req, false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["name"],
            "bash"
        );
        assert_eq!(body["messages"][3]["role"], "tool");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["max_tokens"], 1024);
        assert!(body["stream"].is_null());
    }

    #[test]
    fn response_parse() {
        let out = r#"{"model":"m","choices":[{"finish_reason":"tool_calls","message":{"content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"ls\"}"}}]}}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#;
        let r = parse_openai_response(out).unwrap();
        assert!(r.content.is_empty());
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].name, "bash");
        assert_eq!(r.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(r.usage.unwrap().total(), 15);
    }

    #[test]
    fn stream_parse_with_fragments() {
        let mut acc = OpenAiStreamAcc::default();
        let lines = [
            r#"data: {"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"при"}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"content":"вет"}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c9","function":{"name":"write_file","arguments":"{\"path\":"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.py\"}"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#,
            "data: [DONE]",
        ];
        for l in lines {
            assert!(openai_stream_line(&mut acc, l).is_none());
        }
        let r = acc.finalize();
        assert_eq!(r.content, "привет");
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].id, "c9");
        assert_eq!(r.tool_calls[0].arguments, "{\"path\":\"a.py\"}");
        assert_eq!(r.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(r.usage.unwrap().total(), 10);
    }

    #[test]
    fn stream_error_detected() {
        let mut acc = OpenAiStreamAcc::default();
        let err = openai_stream_line(&mut acc, r#"data: {"error":{"message":"quota"}} "#);
        assert_eq!(err.as_deref(), Some("quota"));
    }

    #[test]
    fn estimate_usage_nonzero() {
        assert!(Usage::estimate(&"привет мир".repeat(10)).output_tokens > 0);
    }
}
