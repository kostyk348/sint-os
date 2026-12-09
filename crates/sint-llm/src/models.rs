//! Авто-подтягивание списка моделей по спеке провайдера (как в Hermes):
//! openai-совместимые — GET {base}/models, Anthropic/Claude — GET /v1/models,
//! Gemini — нативный /v1beta/models, OpenCode Go/Zen — живой каталог
//! models.opencode.ai/api.json, Codex/Google — статические семейства
//! (у этих бэкендов публичного листинга нет).

use crate::anthropic::{AnthropicProvider, AuthMode};
use serde_json::Value;

/// База OpenCode Go (подписка): OpenAI-совместимый inference с Bearer-ключом.
pub const ZEN_BASE: &str = "https://opencode.ai/inference/go/v1";
/// Живой каталог моделей OpenCode (публичный JSON: {provider: {models: {…}}}).
pub const OPENCODE_CATALOG_URL: &str = "https://models.opencode.ai/api.json";

/// Ошибка листинга: в ответе нет ожидаемого поля — это не «пустой список»,
/// а отказ API (401/403/…). Короткое тело в сообщении.
fn listing_error(url: &str, raw: &str, field: &str) -> crate::LlmError {
    let v: Value = serde_json::from_str(raw.trim()).unwrap_or(Value::Null);
    let msg = v["error"]["message"]
        .as_str()
        .or(v["message"].as_str())
        .or(v["detail"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| raw.chars().take(160).collect());
    crate::LlmError::Http {
        status: 400,
        body: format!("{url}: в ответе нет «{field}»: {msg}"),
    }
}

/// Список моделей по спеке. Ключ берётся тем же env-замыканием, что и чат.
pub fn list_models(
    spec: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<String>, crate::LlmError> {
    let (scheme, rest) = spec
        .split_once("://")
        .ok_or_else(|| crate::LlmError::Parse(format!("спека провайдера без схемы: {spec}")))?;
    let (_model, base) = match rest.split_once('@') {
        Some((m, b)) => (m.to_string(), Some(b.to_string())),
        None => (rest.to_string(), None),
    };
    let transport = super::CurlTransport::new(30);
    match scheme {
        "openai" | "local" | "zen" => {
            let (base, env_name) = super::split_env_suffix(base);
            let default_base = match scheme {
                "zen" => ZEN_BASE.to_string(),
                _ => "https://api.openai.com/v1".to_string(),
            };
            let default_env = match scheme {
                "zen" => "OPENCODE_API_KEY",
                _ => "OPENAI_API_KEY",
            };
            let url = format!(
                "{}/models",
                base.unwrap_or(default_base).trim_end_matches('/')
            );
            let env_name = env_name.unwrap_or_else(|| default_env.into());
            let key = env(&env_name);
            let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
            if let Some(k) = &key {
                headers.push(("Authorization".to_string(), format!("Bearer {k}")));
            }
            let raw = transport.get(&url, &headers)?;
            let v: Value = serde_json::from_str(raw.trim())
                .map_err(|e| crate::LlmError::Parse(format!("{url}: {e}")))?;
            if v["data"].as_array().is_none() {
                // У OpenCode Go нет открытого /models для всех моделей (401/403
                // без ключа или entitlement) — публичный каталог показывает
                // весь список Go/Zen.
                if scheme == "zen" {
                    return opencode_catalog();
                }
                return Err(listing_error(&url, &raw, "data"));
            }
            let list = openai_models_json(&v);
            if scheme == "zen" && list.is_empty() {
                return opencode_catalog();
            }
            Ok(list)
        }
        "anthropic" => {
            let key = env("ANTHROPIC_API_KEY")
                .ok_or_else(|| crate::LlmError::NoKey("ANTHROPIC_API_KEY".into()))?;
            let p = AnthropicProvider::new(
                base.unwrap_or_else(|| "https://api.anthropic.com/v1".into()),
                Some(key),
                "x",
            );
            let url = format!("{}/models", p.base_url.trim_end_matches('/'));
            let raw = transport.get(&url, &p.headers())?;
            let v: Value = serde_json::from_str(raw.trim())
                .map_err(|e| crate::LlmError::Parse(format!("{url}: {e}")))?;
            if v["data"].as_array().is_none() {
                return Err(listing_error(&url, &raw, "data"));
            }
            Ok(anthropic_models_json(&v))
        }
        // Подписка Claude: OAuth Bearer + beta-флаг, тот же /v1/models.
        "claude" => {
            let token = env("CLAUDE_OAUTH_TOKEN")
                .ok_or_else(|| crate::LlmError::NoKey("CLAUDE_OAUTH_TOKEN".into()))?;
            let mut p = AnthropicProvider::new(
                base.unwrap_or_else(|| "https://api.anthropic.com/v1".into()),
                Some(token),
                "x",
            );
            p.auth = AuthMode::OAuthBearer;
            let url = format!("{}/models", p.base_url.trim_end_matches('/'));
            let raw = transport.get(&url, &p.headers())?;
            let v: Value = serde_json::from_str(raw.trim())
                .map_err(|e| crate::LlmError::Parse(format!("{url}: {e}")))?;
            if v["data"].as_array().is_none() {
                return Err(listing_error(&url, &raw, "data"));
            }
            Ok(anthropic_models_json(&v))
        }
        "codex" => {
            // У Codex-бэкенда публичного листинга нет: семейство gpt-5.x-codex.
            Ok(vec![
                "gpt-5-codex".into(),
                "gpt-5.1-codex".into(),
                "gpt-5.1-codex-mini".into(),
                "gpt-5.3-codex".into(),
            ])
        }
        "gemini" => {
            let key = env("GEMINI_API_KEY")
                .ok_or_else(|| crate::LlmError::NoKey("GEMINI_API_KEY".into()))?;
            let url = format!(
                "{}/models?key={}",
                base.unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta".into())
                    .trim_end_matches('/'),
                key
            );
            let raw = transport.get(&url, &[])?;
            let v: Value = serde_json::from_str(raw.trim())
                .map_err(|e| crate::LlmError::Parse(format!("{url}: {e}")))?;
            if v["models"].as_array().is_none() {
                return Err(listing_error(&url, &raw, "models"));
            }
            Ok(gemini_models_json(&v))
        }
        // Подписка Google (Code Assist): публичного листинга нет — текущие
        // модели gemini-cli.
        "google" => Ok(vec!["gemini-2.5-pro".into(), "gemini-2.5-flash".into()]),
        "mock" => Ok(vec!["demo".into()]),
        other => Err(crate::LlmError::Parse(format!(
            "неизвестная схема провайдера: {other}"
        ))),
    }
}

/// Live-каталог OpenCode (публичный): {provider: {models: {id: …}}} —
/// берём провайдера `opencode` (Go/Zen-модели).
pub fn opencode_catalog() -> Result<Vec<String>, crate::LlmError> {
    let transport = super::CurlTransport::new(30);
    let raw = transport.get(OPENCODE_CATALOG_URL, &[])?;
    let v: Value = serde_json::from_str(raw.trim())
        .map_err(|e| crate::LlmError::Parse(format!("каталог opencode: {e}")))?;
    Ok(opencode_catalog_json(&v))
}

// ── парсеры (публичные для тестов на canned-JSON) ─────────────────────────

pub fn openai_models_json(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

pub fn anthropic_models_json(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

pub fn gemini_models_json(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["name"].as_str().map(str::to_string))
                .map(|n| n.trim_start_matches("models/").to_string())
                .filter(|n| {
                    // только текстовые generate-модели: прочее — embeddings/tts/media
                    !["embedding", "embed", "tts", "imagen", "veo", "aqa", "live"]
                        .iter()
                        .any(|x| n.contains(x))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

pub fn opencode_catalog_json(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["opencode"]["models"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

/// Спека с заменой модели: `openai://X@base?env=Y` + `m` → `openai://m@base?env=Y`,
/// `claude://X` + `m` → `claude://m`. Для GUI-подтягивания моделей.
pub fn spec_with_model(spec: &str, model: &str) -> String {
    match spec.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('@') {
            Some((_, tail)) => format!("{scheme}://{model}@{tail}"),
            None => format!("{scheme}://{model}"),
        },
        None => spec.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gemini;
    use crate::openai::OpenAiProvider;
    use serde_json::json;

    #[test]
    fn parsers_canned_json() {
        let openai = json!({"data": [{"id": "b"}, {"id": "a"}, {"id": "a"}, {"object": "x"}]});
        assert_eq!(openai_models_json(&openai), vec!["a", "b"]);
        let anthropic = json!({"data": [{"type": "model", "id": "claude-opus-5"}, {"id": "claude-haiku-5.5"}], "has_more": false});
        assert_eq!(
            anthropic_models_json(&anthropic),
            vec!["claude-haiku-5.5", "claude-opus-5"]
        );
        let gemini = json!({"models": [
            {"name": "models/gemini-2.5-pro"},
            {"name": "models/text-embedding-005"},
            {"name": "models/gemini-2.5-flash"},
            {"name": "models/gemini-2.5-flash-tts"}
        ]});
        assert_eq!(
            gemini_models_json(&gemini),
            vec!["gemini-2.5-flash", "gemini-2.5-pro"]
        );
        let catalog = json!({"opencode": {"models": {"gpt-5.3-codex": {}, "glm-5.2": {}, "claude-opus-5": {}}}, "mistral": {"models": {"m": {}}}});
        let oc = opencode_catalog_json(&catalog);
        assert_eq!(
            oc,
            vec!["claude-opus-5", "glm-5.2", "gpt-5.3-codex"],
            "только провайдер opencode"
        );
        assert!(opencode_catalog_json(&json!({"mistral": {}})).is_empty());
        // отсутствие ожидаемого поля — ошибка, не пустой список
        let e = listing_error("u", r#"{"error":{"message":"invalid key"}}"#, "data");
        assert!(e.to_string().contains("invalid key"));
    }

    #[test]
    fn spec_with_model_keeps_base_and_env() {
        assert_eq!(
            spec_with_model("claude://claude-sonnet-4-5", "claude-opus-5"),
            "claude://claude-opus-5"
        );
        assert_eq!(
            spec_with_model(
                "openai://openrouter/auto@https://openrouter.ai/api/v1?env=OPENROUTER_API_KEY",
                "qwen/qwen3"
            ),
            "openai://qwen/qwen3@https://openrouter.ai/api/v1?env=OPENROUTER_API_KEY"
        );
        assert_eq!(spec_with_model("mock://demo", "demo"), "mock://demo");
    }

    #[test]
    fn static_families_no_network() {
        let env = |_: &str| None;
        assert!(list_models("codex://gpt-5-codex", &env)
            .unwrap()
            .contains(&"gpt-5.3-codex".to_string()));
        assert!(list_models("google://gemini-2.5-pro", &env)
            .unwrap()
            .contains(&"gemini-2.5-pro".to_string()));
        assert_eq!(list_models("mock://demo", &env).unwrap(), vec!["demo"]);
        assert!(list_models("xxx://a", &env).is_err());
    }

    #[test]
    fn openai_scheme_env_passthrough_no_network() {
        // Недоступный хост: Transport-ошибка без сети; замыкание получило
        // имя переменной из ?env= до запроса.
        let seen = std::cell::RefCell::new(Vec::new());
        let env = |n: &str| {
            seen.borrow_mut().push(n.to_string());
            None
        };
        let r = list_models("openai://m@https://127.0.0.1:1/v1?env=CUSTOM_KEY", &env);
        assert!(r.is_err(), "127.0.0.1:1 недоступен → Transport");
        assert!(seen.borrow().contains(&"CUSTOM_KEY".to_string()));
        let r2 = list_models("zen://x@https://127.0.0.1:1/v1", &env);
        assert!(r2.is_err(), "zen на недоступном хосте тоже Transport");
    }

    #[test]
    fn zen_base_is_go_inference() {
        assert_eq!(ZEN_BASE, "https://opencode.ai/inference/go/v1");
        // провайдер zen строится как openai-совместимый на Go-базе
        let p = OpenAiProvider::new(ZEN_BASE, Some("k".into()), "gpt-5.3-codex");
        assert!(p.base_url.contains("opencode.ai/inference/go"));
    }

    #[test]
    fn code_assist_consts() {
        assert_eq!(
            gemini::CODE_ASSIST_ENDPOINT,
            "https://cloudcode-pa.googleapis.com"
        );
        assert_eq!(gemini::CODE_ASSIST_API_VERSION, "v1internal");
    }
}
