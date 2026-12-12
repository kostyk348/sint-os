//! sint-llm — единый LLM API SINT-OS (слой агента v0.2, ориентир: Pi).
//!
//! Один интерфейс `Provider` над всеми моделями:
//! * `openai://model[@base]` — OpenAI и все совместимые (llama.cpp, ollama,
//!   OpenRouter, dso-ai-runtime), ключ в `OPENAI_API_KEY`;
//! * `anthropic://model[@base]` — Messages API, ключ в `ANTHROPIC_API_KEY`;
//! * `zen://model` — подписка OpenCode Go/Zen (chat + usage-окна 5h/7d/month);
//! * `mock://demo` — детерминированный сценарий для тестов/E2E без сети.
//!
//! Возможности: tool-calling (единая модель сообщений), SSE-стриминг текста,
//! retry с экспоненциальной задержкой для транспортных ошибок, учёт токенов
//! (usage от API либо оценка «байты/4»). Транспорт — curl-subprocess без shell:
//! тело запроса уходит в stdin, стрим читается построчно. Замена на нативный
//! TLS-клиент не меняет API трейта.

pub mod anthropic;
pub mod codex;
pub mod gemini;
pub mod mock;
pub mod models;
pub mod openai;
pub mod zen;

pub use anthropic::AnthropicProvider;
pub use mock::{MockProvider, MockTurn};
pub use openai::OpenAiProvider;
pub use zen::{GoUsage, GoWindow, ZenProvider};

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// Роль сообщения в единой модели.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// Вызов инструмента, запрошенный моделью (аргументы — строка JSON).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// Сообщение диалога (serde — для JSONL-сессий).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Default for Message {
    fn default() -> Self {
        Self {
            role: Role::User,
            content: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn tool(
        id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_call_id: Some(id.into()),
            name: Some(name.into()),
            ..Default::default()
        }
    }
    pub fn assistant_with_calls(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            ..Default::default()
        }
    }
}

/// Описание инструмента для модели (JSON Schema параметров).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// Расход токенов.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Токены, прочитанные из prompt-кэша провайдера (хит).
    pub cache_read: u64,
    /// Токены, записанные в кэш на этом ходе (Anthropic cache_creation).
    pub cache_write: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }
    /// Оценка «байты/4», когда API не вернул usage.
    pub fn estimate(text: &str) -> Self {
        let t = (text.len() as u64 / 4).max(1);
        Self {
            input_tokens: 0,
            output_tokens: t,
            ..Default::default()
        }
    }
}

/// Запрос завершения чата.
#[derive(Clone, Debug, Default)]
pub struct ChatRequest {
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub temperature: f64,
    pub max_tokens: Option<u64>,
    pub stream: bool,
    /// Ключ prompt-кэша: OpenAI prompt_cache_key (роутинг запросов с общим
    /// префиксом в один кэш-шард). Стабилен в рамках сессии.
    pub cache_key: Option<String>,
    /// Удержание кэша: Anthropic ttl «5m»/«1h» на брейкпоинтах; OpenAI
    /// prompt_cache_retention «in_memory»/«24h». None — умолчания провайдера.
    pub cache_retention: Option<String>,
}

/// Ответ модели (после завершения стрима — накопленный).
#[derive(Clone, Debug, Default)]
pub struct ChatResponse {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    pub finish_reason: Option<String>,
    pub model: String,
}

/// Дельта текстового стрима.
#[derive(Clone, Debug, Default)]
pub struct StreamDelta {
    pub text: Option<String>,
}

#[derive(Debug)]
pub enum LlmError {
    Transport(String),
    Http { status: u32, body: String },
    NoKey(String),
    Parse(String),
    Stream(String),
}

impl LlmError {
    /// Повторять ли попытку (транспорт/5xx/429).
    pub fn is_retryable(&self) -> bool {
        match self {
            LlmError::Transport(_) => true,
            LlmError::Http { status, .. } => *status == 429 || *status >= 500,
            _ => false,
        }
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LlmError::Transport(m) => write!(f, "транспорт: {m}"),
            LlmError::Http { status, body } => {
                write!(
                    f,
                    "HTTP {status}: {}",
                    body.chars().take(400).collect::<String>()
                )
            }
            LlmError::NoKey(env) => write!(
                f,
                "ключ не задан: установите переменную {env} (или используйте local://)"
            ),
            LlmError::Parse(m) => write!(f, "разбор ответа: {m}"),
            LlmError::Stream(m) => write!(f, "стрим: {m}"),
        }
    }
}
impl std::error::Error for LlmError {}

/// Провайдер модели. `chat` по умолчанию = нестриминговый вызов `chat_stream`.
pub trait Provider: Send {
    fn name(&self) -> &str;
    fn model(&self) -> &str;
    fn chat(&mut self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        self.chat_stream(req, &mut |_| {})
    }
    /// Стриминговый вызов: текстовые дельты отдаются в `on_delta` по мере
    /// прибытия; итоговый ответ — после завершения.
    fn chat_stream(
        &mut self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmError>;
    fn tokens(&self) -> u64;
    /// Подменить ключ (для нестандартного `--api-key-env`).
    fn set_api_key(&mut self, _key: String) {}
    /// Стабильный id разговора (заголовки типа x-opencode-session).
    fn set_session(&mut self, _id: &str) {}
}

// ---------- транспорт ----------

/// HTTP POST поверх curl-subprocess: без shell, тело — в stdin, SSE — построчно.
#[derive(Clone, Debug, Default)]
pub struct CurlTransport {
    pub timeout_s: u64,
}

impl CurlTransport {
    pub fn new(timeout_s: u64) -> Self {
        Self {
            timeout_s: timeout_s.max(5),
        }
    }

    /// Выполнить POST. Если `on_line` задан — каждая строка stdout отдаётся
    /// туда по мере прибытия (стриминг), полный вывод возвращается и так.
    pub fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        mut on_line: Option<&mut dyn FnMut(&str)>,
    ) -> Result<String, LlmError> {
        use std::io::{BufRead, Write as _};
        use std::process::{Command, Stdio};

        let mut cmd = Command::new("curl");
        cmd.arg("-sS")
            .arg("-N")
            .arg("--max-time")
            .arg(self.timeout_s.to_string())
            .arg("--connect-timeout")
            .arg("10");
        for (k, v) in headers {
            cmd.arg("-H").arg(format!("{k}: {v}"));
        }
        cmd.arg("--data-binary").arg("@-").arg(url);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // curl.exe — консольный EXE: из GUI-процесса (windows_subsystem =
            // «windows») каждый вызов открывал чёрное окно консоли. Флаг
            // CREATE_NO_WINDOW (0x08000000) прячет его; stdout/stderr всё
            // равно идут через пайпы, вывод не теряется.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| LlmError::Transport(format!("curl недоступен: {e}")))?;
        {
            let mut stdin = child.stdin.take().expect("stdin");
            stdin
                .write_all(body.as_bytes())
                .map_err(|e| LlmError::Transport(format!("запись тела: {e}")))?;
        }

        let mut out = String::new();
        {
            let stdout = child.stdout.take().expect("stdout");
            let reader = std::io::BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        out.push_str(&l);
                        out.push('\n');
                        if let Some(cb) = on_line.as_deref_mut() {
                            cb(&l);
                        }
                    }
                    Err(e) => return Err(LlmError::Transport(format!("чтение: {e}"))),
                }
            }
        }
        let status = child
            .wait()
            .map_err(|e| LlmError::Transport(format!("ожидание: {e}")))?;
        if !status.success() {
            let stderr = {
                let mut s = String::new();
                if let Some(mut se) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = se.read_to_string(&mut s);
                }
                s
            };
            return Err(LlmError::Transport(format!(
                "curl код {}: {}",
                status.code().unwrap_or(-1),
                stderr.chars().take(300).collect::<String>()
            )));
        }
        Ok(out)
    }
}

/// Строка SSE → полезная нагрузка `data:` (или None).
impl CurlTransport {
    /// GET поверх curl-subprocess (листинг моделей, каталоги).
    pub fn get(&self, url: &str, headers: &[(String, String)]) -> Result<String, LlmError> {
        Ok(self.get_with_status(url, headers)?.1)
    }

    /// GET + HTTP-код (последняя строка stdout, curl -w «%{http_code}»):
    /// статус нужен, где 401/403 значимы (usage OpenCode Go).
    pub fn get_with_status(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<(String, String), LlmError> {
        use std::io::Read as _;
        use std::process::{Command, Stdio};

        let mut cmd = Command::new("curl");
        cmd.arg("-sS")
            .arg("--max-time")
            .arg(self.timeout_s.to_string())
            .arg("--connect-timeout")
            .arg("10");
        for (k, v) in headers {
            cmd.arg("-H").arg(format!("{k}: {v}"));
        }
        cmd.arg("-w").arg("\n%{http_code}").arg(url);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // curl.exe — консольный EXE: из GUI-процесса (windows_subsystem =
            // «windows») каждый вызов открывал чёрное окно консоли. Флаг
            // CREATE_NO_WINDOW (0x08000000) прячет его; stdout/stderr всё
            // равно идут через пайпы, вывод не теряется.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| LlmError::Transport(format!("curl недоступен: {e}")))?;
        let mut out = String::new();
        child
            .stdout
            .take()
            .ok_or_else(|| LlmError::Transport("нет stdout".into()))?
            .read_to_string(&mut out)
            .map_err(|e| LlmError::Transport(format!("чтение ответа: {e}")))?;
        let status = child
            .wait()
            .map_err(|e| LlmError::Transport(format!("curl: {e}")))?;
        if !status.success() && out.trim().is_empty() {
            return Err(LlmError::Transport(format!("curl exit {status}: {url}")));
        }
        let (text, code) = match out.trim_end().rsplit_once('\n') {
            Some((b, c)) if c.len() == 3 && c.chars().all(|ch| ch.is_ascii_digit()) => {
                (b.to_string(), c.to_string())
            }
            _ => (out, String::new()),
        };
        Ok((code, text))
    }
}

pub fn sse_data(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("data:")?;
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    Some(rest)
}

/// Повтор с экспоненциальной задержкой для retryable-ошибок.
pub fn with_retry<T, F>(attempts: u32, mut f: F) -> Result<T, LlmError>
where
    F: FnMut(u32) -> Result<T, LlmError>,
{
    let mut last = None;
    for i in 0..attempts.max(1) {
        match f(i) {
            Ok(v) => return Ok(v),
            Err(e) => {
                if e.is_retryable() && i + 1 < attempts.max(1) {
                    std::thread::sleep(Duration::from_millis(400 * (1 << i)));
                    continue;
                }
                last = Some(e);
                break;
            }
        }
    }
    Err(last.expect("ошибка должна быть зафиксирована"))
}

/// Разобрать `spec` в провайдера.
pub fn provider_from_spec(spec: &str) -> Result<Box<dyn Provider>, LlmError> {
    provider_from_spec_with_env(spec, &|name| {
        std::env::var(name).ok().filter(|k| !k.is_empty())
    })
}

/// Как `provider_from_spec`, но с настраиваемым доступом к окружению (для тестов).
/// Отрезать суффикс `?env=NAME` от базы спеки: имя переменной окружения
/// с ключом (openai-совместимые агрегаторы — openrouter, groq, mistral…).
/// Вернуть (база без суффикса, имя переменной).
pub(crate) fn split_env_suffix(base: Option<String>) -> (Option<String>, Option<String>) {
    match base {
        Some(b) => match b.split_once("?env=") {
            Some((b2, e)) => (Some(b2.to_string()), Some(e.to_string())),
            None => (Some(b), None),
        },
        None => (None, None),
    }
}

pub fn provider_from_spec_with_env(
    spec: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Box<dyn Provider>, LlmError> {
    let (scheme, rest) = spec
        .split_once("://")
        .ok_or_else(|| LlmError::Parse(format!("спека провайдера без схемы: {spec}")))?;
    let (model, base) = match rest.split_once('@') {
        Some((m, b)) => (m.to_string(), Some(b.to_string())),
        None => (rest.to_string(), None),
    };
    if model.is_empty() {
        return Err(LlmError::Parse(format!("в спеке нет модели: {spec}")));
    }
    match scheme {
        "mock" => match model.as_str() {
            "demo" | "scripted" => Ok(Box::new(MockProvider::script(MockProvider::demo()))),
            "plan" => Ok(Box::new(MockProvider::script(MockProvider::plan_demo()))),
            "task" => Ok(Box::new(MockProvider::script(MockProvider::task_demo()))),
            _ => Err(LlmError::Parse(format!(
                "mock:// поддерживает demo|plan|task, получено: {model}"
            ))),
        },
        "openai" => {
            let (base, env_name) = split_env_suffix(base);
            let env_name = env_name.unwrap_or_else(|| "OPENAI_API_KEY".into());
            let key = env(&env_name).ok_or_else(|| LlmError::NoKey(env_name.clone()))?;
            Ok(Box::new(OpenAiProvider::new(
                base.unwrap_or_else(|| "https://api.openai.com/v1".into()),
                Some(key),
                model,
            )))
        }
        "anthropic" => {
            let key =
                env("ANTHROPIC_API_KEY").ok_or_else(|| LlmError::NoKey("ANTHROPIC_API_KEY".into()))?;
            Ok(Box::new(AnthropicProvider::new(
                base.unwrap_or_else(|| "https://api.anthropic.com/v1".into()),
                Some(key),
                model,
            )))
        }
        // Подписка Claude Pro/Max: OAuth-токен учётки (Claude Code).
        "claude" => {
            let token = env("CLAUDE_OAUTH_TOKEN")
                .ok_or_else(|| LlmError::NoKey("CLAUDE_OAUTH_TOKEN".into()))?;
            Ok(Box::new(AnthropicProvider::new_oauth(
                base.unwrap_or_else(|| "https://api.anthropic.com/v1".into()),
                token,
                model,
            )))
        }
        // Подписка OpenCode Go/Zen — нативная интеграция (как в pi-mono):
        // chat через openai-совместимый gateway /inference/go/v1 (Bearer
        // OPENCODE_API_KEY, User-Agent sint-os/…, x-opencode-session) +
        // provider-native usage /usage (окна 5h/7d/month) — см. zen.rs.
        "zen" => {
            let key = env("OPENCODE_API_KEY")
                .ok_or_else(|| LlmError::NoKey("OPENCODE_API_KEY".into()))?;
            Ok(Box::new(zen::ZenProvider::with_base(
                base.unwrap_or_else(|| models::ZEN_BASE.into()),
                key,
                model,
            )))
        }
        // Подписка Google (gemini-cli OAuth → Code Assist API).
        "google" => {
            let token = env("GOOGLE_OAUTH_ACCESS_TOKEN")
                .ok_or_else(|| LlmError::NoKey("GOOGLE_OAUTH_ACCESS_TOKEN".into()))?;
            let mut p = gemini::GeminiCodeAssistProvider::new(
                base.unwrap_or_else(|| gemini::CODE_ASSIST_ENDPOINT.into()),
                token,
                model,
            );
            p.with_refresh(env("GOOGLE_OAUTH_REFRESH_TOKEN"), None);
            Ok(Box::new(p))
        }
        // Подписка ChatGPT Plus/Pro: Codex-бэкенд (Responses API).
        "codex" => {
            let token = env("CHATGPT_ACCESS_TOKEN")
                .ok_or_else(|| LlmError::NoKey("CHATGPT_ACCESS_TOKEN".into()))?;
            let mut p = codex::CodexProvider::new(
                base.unwrap_or_else(|| codex::CODEX_BASE.into()),
                token,
                env("CHATGPT_ACCOUNT_ID"),
                model,
            );
            p.with_refresh(env("CHATGPT_REFRESH_TOKEN"), None);
            Ok(Box::new(p))
        }
        // Gemini (AI Studio API key) — официальная OpenAI-совместимость.
        "gemini" => {
            let key = env("GEMINI_API_KEY").ok_or_else(|| LlmError::NoKey("GEMINI_API_KEY".into()))?;
            Ok(Box::new(OpenAiProvider::new(
                base.unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta/openai".into()),
                Some(key),
                model,
            )))
        }
        "local" => {
            let (base, env_name) = split_env_suffix(base);
            let base = base
                .ok_or_else(|| LlmError::Parse("local:// требует base: local://model@http://…".into()))?;
            let key = env(env_name.as_deref().unwrap_or("OPENAI_API_KEY"));
            Ok(Box::new(OpenAiProvider::new(base, key, model)))
        }
        other => Err(LlmError::Parse(format!(
            "неизвестная схема провайдера: {other} (openai|anthropic|claude|codex|gemini|local|mock)"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_spec_with_env_suffix() {
        // openai-совместимый агрегатор: ключ из нестандартной переменной
        let seen = std::cell::RefCell::new(Vec::new());
        let env = |n: &str| {
            seen.borrow_mut().push(n.to_string());
            if n == "OPENROUTER_API_KEY" {
                Some("sk-or-key".into())
            } else {
                None
            }
        };
        let p = provider_from_spec_with_env(
            "openai://openrouter/auto@https://openrouter.ai/api/v1?env=OPENROUTER_API_KEY",
            &env,
        )
        .expect("спека с ?env= должна строиться");
        assert_eq!(p.name(), "openai");
        assert_eq!(p.model(), "openrouter/auto");
        assert!(seen.borrow().contains(&"OPENROUTER_API_KEY".to_string()));
        // обычная спека без суффикса — прежняя переменная
        let p2 = provider_from_spec_with_env("openai://gpt-4o-mini", &|n| {
            (n == "OPENAI_API_KEY").then(|| "sk-oai".into())
        })
        .expect("спека без ?env= работает как раньше");
        assert_eq!(p2.model(), "gpt-4o-mini");
    }

    #[test]
    fn sse_lines() {
        assert_eq!(sse_data("data: {\"a\":1}"), Some("{\"a\":1}"));
        assert_eq!(sse_data("data:[DONE]"), Some("[DONE]"));
        assert_eq!(sse_data("data:"), None);
        assert_eq!(sse_data("event: message"), None);
    }

    #[test]
    fn retry_backoff_semantics() {
        let mut calls = 0u32;
        let res: Result<u32, LlmError> = with_retry(3, |_| {
            calls += 1;
            Err(LlmError::Transport("timeout".into()))
        });
        assert!(res.is_err());
        assert_eq!(calls, 3, "транспортные ошибки повторяются");

        let mut calls2 = 0u32;
        let res2: Result<u32, LlmError> = with_retry(3, |_| {
            calls2 += 1;
            Err(LlmError::Parse("плохой json".into()))
        });
        assert!(res2.is_err());
        assert_eq!(calls2, 1, "parse-ошибки не повторяются");

        let mut calls3 = 0u32;
        let res3: Result<u32, LlmError> = with_retry(3, |i| {
            calls3 += 1;
            if i == 0 {
                Err(LlmError::Http {
                    status: 500,
                    body: String::new(),
                })
            } else {
                Ok(7)
            }
        });
        assert_eq!(res3.unwrap(), 7);
        assert_eq!(calls3, 2);
    }

    #[test]
    fn spec_parsing() {
        let p = provider_from_spec_with_env("mock://demo", &|_| None).unwrap();
        assert_eq!(p.name(), "mock");
        assert_eq!(p.model(), "scripted");

        let p = provider_from_spec_with_env("local://qwen@http://127.0.0.1:8080/v1", &|_| None)
            .unwrap();
        assert_eq!(p.model(), "qwen");

        let err = provider_from_spec_with_env("openai://gpt-4o", &|_| None);
        assert!(matches!(err, Err(LlmError::NoKey(_))));

        let p = provider_from_spec_with_env("openai://gpt-4o", &|n| {
            (n == "OPENAI_API_KEY").then(|| "k".to_string())
        })
        .unwrap();
        assert_eq!(p.name(), "openai");

        assert!(provider_from_spec_with_env("no-scheme", &|_| None).is_err());
        assert!(provider_from_spec_with_env("vendor://x", &|_| None).is_err());
    }

    #[test]
    fn message_helpers_roundtrip_serde() {
        let m = Message::assistant_with_calls(
            "",
            vec![ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: "{\"command\":\"ls\"}".into(),
            }],
        );
        let s = serde_json::to_string(&m).unwrap();
        let back: Message = serde_json::from_str(&s).unwrap();
        assert_eq!(back, m);
        let t = Message::tool("c1", "bash", "exit=0");
        assert_eq!(t.tool_call_id.as_deref(), Some("c1"));
    }
}

// ━━━━━━━━━━ KeyStore: ключи провайдеров ━━━━━━━━━━

/// Хранилище ключей: сначала переменные окружения, затем файл
/// `.sint/keys.env` (формат `NAME=VALUE`, права 600). Даёт `sint login`
/// без экспорта секретов в shell.
#[derive(Clone, Debug, Default)]
pub struct KeyStore {
    pub path: Option<PathBuf>,
}

impl KeyStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    pub fn get(&self, name: &str) -> Option<String> {
        if let Ok(v) = std::env::var(name) {
            if !v.is_empty() {
                return Some(v);
            }
        }
        let path = self.path.as_ref()?;
        let text = std::fs::read_to_string(path).ok()?;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == name {
                    return Some(v.trim().to_string());
                }
            }
        }
        None
    }

    /// Записать/обновить ключ в файле (создаёт каталог, chmod 600).
    pub fn set(&self, name: &str, value: &str) -> Result<(), std::io::Error> {
        let path = self.path.clone().expect("KeyStore::set без пути");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut lines: Vec<String> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter(|l| {
                let t = l.trim();
                !(t.starts_with(name) && t.contains('=') && t.split('=').next() == Some(name))
            })
            .map(str::to_string)
            .collect();
        lines.push(format!("{name}={value}"));
        std::fs::write(&path, lines.join("\n") + "\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Удалить переменную из файла (для «Отключить» у подключений).
    /// Файла нет — ок; ключа нет — ок.
    pub fn remove(&self, name: &str) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let lines: Vec<&str> = text
            .lines()
            .filter(|l| {
                let t = l.trim();
                !(t.starts_with(name) && t.contains('=') && t.split('=').next() == Some(name))
            })
            .collect();
        let _ = std::fs::write(path, lines.join("\n") + "\n");
    }
}

/// Как `provider_from_spec`, но ключи берутся и из KeyStore.
pub fn provider_from_spec_keystore(
    spec: &str,
    ks: &KeyStore,
) -> Result<Box<dyn Provider>, LlmError> {
    provider_from_spec_with_env(spec, &|name| ks.get(name))
}

#[cfg(test)]
mod keystore_tests {
    use super::*;

    #[test]
    fn keystore_env_first_then_file() {
        std::env::remove_var("SINT_TEST_KEY_A");
        let dir = std::env::temp_dir().join(format!("ks-{:x}", std::process::id()));
        let ks = KeyStore::new(dir.join("keys.env"));
        assert!(ks.get("SINT_TEST_KEY_A").is_none());
        ks.set("SINT_TEST_KEY_A", "file-value").unwrap();
        assert_eq!(ks.get("SINT_TEST_KEY_A").unwrap(), "file-value");
        ks.set("SINT_TEST_KEY_A", "updated").unwrap();
        assert_eq!(ks.get("SINT_TEST_KEY_A").unwrap(), "updated");
        std::env::set_var("SINT_TEST_KEY_A", "env-value");
        assert_eq!(
            ks.get("SINT_TEST_KEY_A").unwrap(),
            "env-value",
            "окружение приоритетнее"
        );
        std::env::remove_var("SINT_TEST_KEY_A");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keystore_builds_provider_from_file_key() {
        let dir = std::env::temp_dir().join(format!("ks2-{:x}", std::process::id()));
        let ks = KeyStore::new(dir.join("keys.env"));
        ks.set("ANTHROPIC_API_KEY", "k-test").unwrap();
        // anthropic:// требует ANTHROPIC_API_KEY — берём его из файла keystore:
        std::env::remove_var("ANTHROPIC_API_KEY");
        let p = provider_from_spec_with_env("anthropic://claude-x", &|n| ks.get(n));
        assert!(p.is_ok(), "ключ из файла подхватился");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
