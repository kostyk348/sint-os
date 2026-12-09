//! sint-llm/src/zen.rs — OpenCode Go/Zen: нативная интеграция подписки.
//!
//! По образцу pi-mono (pi-ai провайдер `opencode` + расширение
//! pi-subs-usage, лицензия MIT, © Mario Zechner):
//! * chat — OpenAI-совместимый gateway `https://opencode.ai/inference/go/v1`
//!   (Bearer OPENCODE_API_KEY, User-Agent `sint-os/…`, стабильный
//!   x-opencode-session — заголовки собраны в openai.rs, `headers()`);
//! * usage — `GET /inference/go/v1/usage` →
//!   `{"usage":{"rolling":{"percent":3,"resetInSec":600},…}}`: окна
//!   rolling (5 часов) / weekly / monthly; percent — шкала 0–100
//!   (0.5 значит 0.5%), сброс — resetInSec или resetsAt (ISO/epoch).
//!
//! Ошибки: 401 — ключ отклонён; 403 — EntitlementError (нет подписки Go).

use crate::models::ZEN_BASE;
use crate::openai::OpenAiProvider;
use crate::CurlTransport;
use crate::{ChatRequest, ChatResponse, LlmError, Provider, StreamDelta};
use serde_json::Value;

pub const USER_AGENT: &str = concat!("sint-os/", env!("CARGO_PKG_VERSION"));

/// Окно расхода подписки (как в pi-subs-usage: consumed, шкала 0–100+).
#[derive(Clone, Debug, PartialEq)]
pub struct GoWindow {
    /// "5h" | "7d" | "month" (метки как в Pi).
    pub label: &'static str,
    /// Шкала API 0–100; 0.5 = 0.5%, значения >100 — платный overage.
    pub percent: f64,
    /// Сброс: resetAt/resetsAt/reset_at как вернул API (ISO или epoch).
    pub resets_at: Option<Value>,
    /// Относительный сброс resetInSec/resetInSeconds (секунды).
    pub resets_in_sec: Option<u64>,
}

/// Расход подписки OpenCode Go.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GoUsage {
    pub windows: Vec<GoWindow>,
}

/// Порт pi-subs-usage/src/parse.ts → go() (MIT, © Mario Zechner):
/// usage.rolling обязателен; отсутствующие weekly/monthly пропускаются;
/// percent: percent ?? usagePercent ?? usedPercent (0–100 000, overage);
/// сброс: ISO (resetAt|resetsAt|reset_at) или resetInSec|resetInSeconds.
pub fn parse_go_usage(v: &Value) -> Result<GoUsage, LlmError> {
    const ERR_INVALID: &str = "usage: некорректные данные квоты";
    let Some(usage) = v["usage"].as_object() else {
        return Err(LlmError::Parse(ERR_INVALID.into()));
    };
    if usage.get("rolling").map(|x| x.is_null()).unwrap_or(true) {
        return Err(LlmError::Parse(ERR_INVALID.into()));
    }
    let mut windows = Vec::new();
    for (key, label) in [("rolling", "5h"), ("weekly", "7d"), ("monthly", "month")] {
        let Some(raw) = usage.get(key).and_then(Value::as_object) else {
            continue; // отсутствующее окно пропускается (как в Pi)
        };
        let percent = raw
            .get("percent")
            .or_else(|| raw.get("usagePercent"))
            .or_else(|| raw.get("usedPercent"))
            .and_then(Value::as_f64)
            .ok_or_else(|| LlmError::Parse("usage: нет percent".into()))?;
        // Порог как в Pi: requiredPercent допускает overage до 100 000.
        if !(0.0..=100_000.0).contains(&percent) {
            return Err(LlmError::Parse("usage: percent вне диапазона".into()));
        }
        let resets_at = ["resetAt", "resetsAt", "reset_at"]
            .iter()
            .find_map(|k| raw.get(*k).filter(|x| !x.is_null()).cloned());
        let resets_in_sec = raw
            .get("resetInSec")
            .or_else(|| raw.get("resetInSeconds"))
            .and_then(Value::as_u64);
        windows.push(GoWindow {
            label,
            percent,
            resets_at,
            resets_in_sec,
        });
    }
    if windows.is_empty() {
        return Err(LlmError::Parse("usage: окна недоступны".into()));
    }
    Ok(GoUsage { windows })
}

/// Запрос usage у OpenCode Go: GET {base}/usage с Bearer-ключом.
/// 401/403 превращаются в понятные сообщения (как в pi http.ts:
/// access denied), тело ответа — не больше 512 КиБ.
pub fn fetch_go_usage(key: &str, base: &str) -> Result<GoUsage, LlmError> {
    let transport = CurlTransport::new(20);
    let url = format!("{}/usage", base.trim_end_matches('/'));
    let headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), USER_AGENT.to_string()),
        ("Authorization".to_string(), format!("Bearer {key}")),
    ];
    let (code, body) = transport.get_with_status(&url, &headers)?;
    match code.as_str() {
        "200" => {}
        "401" => {
            return Err(LlmError::Http {
                status: 401,
                body: "ключ OPENCODE_API_KEY отклонён (401) — проверьте ключ в Console".into(),
            })
        }
        "403" => {
            let msg = if body.contains("EntitlementError") || body.contains("subscription") {
                "нужна активная подписка OpenCode Go (403 EntitlementError)".to_string()
            } else {
                "доступ запрещён (403)".to_string()
            };
            return Err(LlmError::Http {
                status: 403,
                body: msg,
            });
        }
        other => {
            return Err(LlmError::Http {
                status: other.parse().unwrap_or(0),
                body: body.chars().take(200).collect(),
            })
        }
    }
    let v: Value = serde_json::from_str(body.trim())
        .map_err(|e| LlmError::Parse(format!("usage: json: {e}")))?;
    parse_go_usage(&v)
}

/// Провайдер OpenCode Go/Zen: chat — делегирование OpenAiProvider
/// (openai-совместимый gateway, Bearer + UA + x-opencode-session),
/// плюс нативные окна расхода подписки.
pub struct ZenProvider {
    inner: OpenAiProvider,
    key: String,
    base: String,
}

impl ZenProvider {
    pub fn new(key: impl Into<String>, model: impl Into<String>) -> Self {
        Self::with_base(ZEN_BASE, key, model)
    }

    pub fn with_base(
        base: impl Into<String>,
        key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        let base = base.into().trim_end_matches('/').to_string();
        let key = key.into();
        Self {
            inner: OpenAiProvider::new(base.clone(), Some(key.clone()), model),
            key,
            base,
        }
    }

    /// Окна расхода подписки: rolling (5ч) / weekly / monthly.
    pub fn usage(&self) -> Result<GoUsage, LlmError> {
        fetch_go_usage(&self.key, &self.base)
    }
}

impl Provider for ZenProvider {
    fn name(&self) -> &str {
        "zen"
    }
    fn model(&self) -> &str {
        self.inner.model()
    }
    fn set_session(&mut self, id: &str) {
        self.inner.set_session(id);
    }
    fn tokens(&self) -> u64 {
        self.inner.tokens()
    }
    fn set_api_key(&mut self, key: String) {
        self.key = key.clone();
        self.inner.set_api_key(key);
    }
    fn chat(&mut self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        self.inner.chat(req)
    }
    fn chat_stream(
        &mut self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmError> {
        self.inner.chat_stream(req, on_delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_go_usage_pi_fixture() {
        // Фикстура pi-subs-usage/tests/fixtures.mjs (opencode-go).
        let v = json!({"usage": {
            "rolling": {"percent": 3, "resetInSec": 600},
            "weekly": {"percent": 1, "resetInSec": 3600},
            "monthly": {"percent": 0.5, "resetInSec": 86400},
        }});
        let u = parse_go_usage(&v).unwrap();
        let labels: Vec<&str> = u.windows.iter().map(|w| w.label).collect();
        assert_eq!(labels, ["5h", "7d", "month"]);
        assert_eq!(u.windows[0].percent, 3.0);
        assert_eq!(u.windows[1].percent, 1.0);
        assert_eq!(u.windows[2].percent, 0.5, "0.5 = 0.5%, шкала 0–100");
        assert_eq!(u.windows[0].resets_in_sec, Some(600));
        assert_eq!(u.windows[2].resets_in_sec, Some(86400));
    }

    #[test]
    fn parse_go_usage_iso_and_overage() {
        // resetAt ISO (по докам) + альтернативные имена полей + overage >100.
        let v = json!({"usage": {
            "rolling": {"percent": 125.5, "resetsAt": "2026-12-09T15:00:00Z"},
            "weekly": {"usagePercent": 40, "reset_at": 1765300000u64},
            "monthly": {"usedPercent": 7},
        }});
        let u = parse_go_usage(&v).unwrap();
        assert_eq!(u.windows.len(), 3);
        assert_eq!(
            u.windows[0].percent, 125.5,
            "overage пропускается (до 100 000)"
        );
        assert_eq!(
            u.windows[0].resets_at.as_ref().and_then(Value::as_str),
            Some("2026-12-09T15:00:00Z")
        );
        assert_eq!(u.windows[1].percent, 40.0);
        assert_eq!(
            u.windows[1].resets_at.as_ref().and_then(Value::as_i64),
            Some(1765300000)
        );
        assert_eq!(u.windows[2].percent, 7.0);
        assert_eq!(u.windows[2].resets_in_sec, None);
    }

    #[test]
    fn parse_go_usage_errors() {
        // нет rolling — invalid quota data (как в pi go())
        assert!(parse_go_usage(&json!({})).is_err());
        assert!(parse_go_usage(&json!({"usage": {}})).is_err());
        assert!(parse_go_usage(&json!({"usage": {"rolling": null}})).is_err());
        // percent отсутствует
        assert!(parse_go_usage(&json!({"usage": {"rolling": {"resetInSec": 60}}})).is_err());
        // percent за пределами допустимого
        assert!(parse_go_usage(&json!({"usage": {"rolling": {"percent": -1}}})).is_err());
        assert!(parse_go_usage(&json!({"usage": {"rolling": {"percent": 1e6}}})).is_err());
    }

    #[test]
    fn zen_provider_spec_shape() {
        let env = |n: &str| (n == "OPENCODE_API_KEY").then(|| "oc-key-test".to_string());
        let p = crate::provider_from_spec_with_env("zen://glm-5.2", &env).unwrap();
        assert_eq!(p.name(), "zen", "нативный провайдер, не openai");
        assert_eq!(p.model(), "glm-5.2");
        // base override сохраняется
        let p2 =
            crate::provider_from_spec_with_env("zen://m@https://127.0.0.1:1/v1", &env).unwrap();
        assert_eq!(p2.name(), "zen");
        // нет ключа → NoKey
        let env2 = |_n: &str| None;
        match crate::provider_from_spec_with_env("zen://glm-5.2", &env2) {
            Err(crate::LlmError::NoKey(k)) => assert_eq!(k, "OPENCODE_API_KEY"),
            Err(crate::LlmError::Parse(m)) => panic!("ожидали NoKey, получено Parse: {m}"),
            Err(crate::LlmError::Http { status, body }) => {
                panic!("ожидали NoKey, Http {status}: {body}")
            }
            Err(crate::LlmError::Transport(m)) => panic!("ожидали NoKey, Transport: {m}"),
            Err(crate::LlmError::Stream(m)) => panic!("ожидали NoKey, Stream: {m}"),
            Err(crate::LlmError::NoKey(k)) => panic!("ожидали другой ключ, получено NoKey({k})"),
            Ok(_) => panic!("ожидали NoKey, получили Ok"),
        }
    }
}
