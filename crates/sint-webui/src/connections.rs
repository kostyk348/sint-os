//! Подключения подписок: Claude Pro/Max, ChatGPT Plus, Gemini, OpenCode.
//!
//! Идея: пользователь платит за подписки (Claude Pro/Max, ChatGPT Plus/Pro,
//! Google AI Studio) и/или настроил ключи в других CLI-инструментах
//! (Claude Code, Codex CLI, OpenCode). SINT-OS импортирует учётки оттуда —
//! без ручной возни с файлами — и обслуживает их как провайдеров:
//! - `claude://модель`   — OAuth-токен Claude Code (Bearer + oauth beta);
//! - `codex://модель`    — Codex-бэкенд ChatGPT (Responses API);
//! - `gemini://модель`   — Gemini API (OpenAI-совместимый эндпоинт).
//!
//! Секреты живут в `.sint/keys.env` (права 600, KeyStore);
//! `connections.json` хранит только метаданные: сервис, метку, срок,
//! какие ключи записал импорт (чтобы «Отключить» их убирал).

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::api::ServeCtx;
use sint_llm::{codex, CurlTransport, KeyStore};

/// Одна учётка-подключение (без секретов).
#[derive(Clone, Debug)]
pub struct Connection {
    pub id: String,
    /// claude | chatgpt | gemini | opencode
    pub service: String,
    /// Человекочитаемая метка (путь-источник, тип подписки).
    pub label: String,
    /// Что известно о плане: max, pro, plus, free, «—».
    pub subscription: String,
    /// Готовая спека провайдера для чата/ботов.
    pub spec: String,
    /// Может ли токен обновляться автоматически.
    pub refreshable: bool,
    /// Срок действия access-токена (epoch ms), если известен.
    pub expires_at: Option<u64>,
    /// Какие имена ключей импорт записал в keys.env (для «Отключить»).
    pub keys_written: Vec<String>,
    pub created: u64,
}

impl Connection {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "service": self.service, "label": self.label,
            "subscription": self.subscription, "spec": self.spec,
            "refreshable": self.refreshable, "expires_at": self.expires_at,
            "keys_written": self.keys_written, "created": self.created,
        })
    }

    fn from_json(v: &Value) -> Option<Connection> {
        Some(Connection {
            id: v["id"].as_str()?.to_string(),
            service: v["service"].as_str().unwrap_or("?").to_string(),
            label: v["label"].as_str().unwrap_or("").to_string(),
            subscription: v["subscription"].as_str().unwrap_or("—").to_string(),
            spec: v["spec"].as_str().unwrap_or("").to_string(),
            refreshable: v["refreshable"].as_bool().unwrap_or(false),
            expires_at: v["expires_at"].as_u64(),
            keys_written: v["keys_written"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            created: v["created"].as_u64().unwrap_or(0),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Connections {
    pub connections: Vec<Connection>,
}

impl Connections {
    pub fn load(path: &Path) -> Connections {
        let mut out = Connections::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return out;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return out;
        };
        for c in v["connections"].as_array().cloned().unwrap_or_default() {
            if let Some(c) = Connection::from_json(&c) {
                out.connections.push(c);
            }
        }
        out
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let v = json!({"connections": self.connections.iter().map(Connection::to_json).collect::<Vec<_>>()});
        std::fs::write(
            path,
            serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
}

/// Home-каталог пользователя (Linux/macOS/Windows).
fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .map(PathBuf::from)
}

/// Источник импорта для GUI: где искать учётку конкретного сервиса.
pub struct ImportSource {
    pub service: &'static str,
    pub title: &'static str,
    pub path: String,
    pub found: bool,
    pub note: &'static str,
}

/// Скан источников учёток в домашнем каталоге (реальные файлы CLI-инструментов).
pub fn import_sources(ctx: &ServeCtx) -> Vec<ImportSource> {
    let home = home_dir();
    let check = |p: &Path| p.exists();
    let claude_path = home
        .clone()
        .map(|h| h.join(".claude").join(".credentials.json"));
    let codex_path = home.clone().map(|h| h.join(".codex").join("auth.json"));
    let opencode_path = home
        .clone()
        .map(|h| h.join(".local/share/opencode").join("auth.json"));
    let google_path = home
        .clone()
        .map(|h| h.join(".gemini").join("oauth_creds.json"));
    let ks = KeyStore {
        path: ctx.keystore.clone(),
    };
    let gemini_set = ks.get("GEMINI_API_KEY").is_some()
        || std::env::var("GEMINI_API_KEY")
            .ok()
            .filter(|k| !k.is_empty())
            .is_some();
    vec![
        ImportSource {
            service: "claude",
            title: "Claude Code (Pro/Max)",
            path: claude_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            found: claude_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "macOS: токен в Keychain, файл не остаётся — вставьте токен вручную",
        },
        ImportSource {
            service: "chatgpt",
            title: "Codex CLI (ChatGPT Plus/Pro)",
            path: codex_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            found: codex_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "access-токен + авто-refresh по refresh_token",
        },
        ImportSource {
            service: "opencode",
            title: "OpenCode (ключи провайдеров)",
            path: opencode_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            found: opencode_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "переносим ключи anthropic/openai/google из auth.json",
        },
        ImportSource {
            service: "gemini",
            title: "Gemini API (AI Studio)",
            path: "GEMINI_API_KEY (env или вставка)".into(),
            found: gemini_set,
            note: "ключ AI Studio; Google-аккаунт — отдельный источник «Google» ниже",
        },
        ImportSource {
            service: "google",
            title: "Google (gemini-cli OAuth — подписка)",
            path: google_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            found: google_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "учётка Google из gemini-cli → Code Assist API; авто-refresh по refresh_token",
        },
    ]
}

/// now_ms: метка времени для полей created/expires.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Новый id записи: сервис + 6 hex из blake3 (время + pid). Не секрет.
fn new_conn_id(service: &str) -> String {
    let raw = format!(
        "{service}-{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    );
    format!(
        "{service}-{}",
        &blake3::hash(raw.as_bytes()).to_hex().to_string()[..6]
    )
}

/// OpenAI-совместимые провайдеры, чьи ключи переносим (OpenCode и др.):
/// (id каталога, env-имя ключа, базовый URL, модель по умолчанию).
/// Спека такого подключения — openai://модель@base?env=ИМЯ_ПЕРЕМЕННОЙ.
const OAI_COMPAT: &[(&str, &str, &str, &str)] = &[
    (
        "openrouter",
        "OPENROUTER_API_KEY",
        "https://openrouter.ai/api/v1",
        "openrouter/auto",
    ),
    (
        "groq",
        "GROQ_API_KEY",
        "https://api.groq.com/openai/v1",
        "llama-3.3-70b-versatile",
    ),
    (
        "mistral",
        "MISTRAL_API_KEY",
        "https://api.mistral.ai/v1",
        "mistral-large-latest",
    ),
    (
        "deepseek",
        "DEEPSEEK_API_KEY",
        "https://api.deepseek.com/v1",
        "deepseek-chat",
    ),
    ("xai", "XAI_API_KEY", "https://api.x.ai/v1", "grok-3"),
    (
        "together",
        "TOGETHER_API_KEY",
        "https://api.together.xyz/v1",
        "meta-llama/Llama-3.3-70B-Instruct-Turbo",
    ),
];

/// Импорт учётки из файла CLI-инструмента. Возвращает готовую запись.
pub fn import_from_cli(ctx: &ServeCtx, service: &str) -> Result<Connection, String> {
    let Some(keystore) = ctx.keystore.clone() else {
        return Err("нужен workspace: ключи пишутся в <workspace>/.sint/keys.env".into());
    };
    let ks = KeyStore {
        path: Some(keystore.clone()),
    };
    let home = home_dir().ok_or("не найден домашний каталог (HOME)")?;
    let store_path = connection_store_path(ctx);

    let conns: Vec<Connection> = match service {
        "claude" => {
            let path = home.join(".claude").join(".credentials.json");
            let text = std::fs::read_to_string(&path).map_err(|_| {
                format!(
                    "нет файла {}: подключите Claude Code или вставьте токен вручную",
                    path.display()
                )
            })?;
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let oauth = &v["claudeAiOauth"];
            let access = oauth["accessToken"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("в {} нет claudeAiOauth.accessToken", path.display()))?;
            ks.set("CLAUDE_OAUTH_TOKEN", access)
                .map_err(|e| e.to_string())?;
            let mut keys = vec!["CLAUDE_OAUTH_TOKEN".to_string()];
            if let Some(rt) = oauth["refreshToken"].as_str().filter(|s| !s.is_empty()) {
                ks.set("CLAUDE_REFRESH_TOKEN", rt)
                    .map_err(|e| e.to_string())?;
                keys.push("CLAUDE_REFRESH_TOKEN".to_string());
            }
            let sub = oauth["subscriptionType"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| "pro/max".into());
            let expires_at = oauth["expiresAt"].as_u64();
            vec![Connection {
                id: new_conn_id("claude"),
                service: "claude".into(),
                label: format!("импорт из {}", path.display()),
                subscription: sub,
                spec: "claude://claude-sonnet-4-5".into(),
                refreshable: false,
                expires_at,
                keys_written: keys,
                created: now_ms(),
            }]
        }
        "chatgpt" => {
            let path = home.join(".codex").join("auth.json");
            let text = std::fs::read_to_string(&path).map_err(|_| {
                format!(
                    "нет файла {}: выполните codex login или вставьте токен вручную",
                    path.display()
                )
            })?;
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let tokens = &v["tokens"];
            let access = tokens["access_token"].as_str().filter(|s| !s.is_empty());
            let conn = if access.is_none() {
                // Вход по API-ключу: в auth.json вместо tokens лежит
                // OPENAI_API_KEY — переносим как обычный облачный ключ.
                let api_key = v["OPENAI_API_KEY"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!(
                        "в {} нет ни tokens.access_token (вход по подписке), ни OPENAI_API_KEY (вход по API-ключу)",
                        path.display()
                    ))?;
                ks.set("OPENAI_API_KEY", api_key)
                    .map_err(|e| e.to_string())?;
                Connection {
                    id: new_conn_id("chatgpt"),
                    service: "chatgpt".into(),
                    label: format!("API-ключ из {}", path.display()),
                    subscription: "api".into(),
                    spec: "openai://gpt-4o-mini".into(),
                    refreshable: false,
                    expires_at: None,
                    keys_written: vec!["OPENAI_API_KEY".into()],
                    created: now_ms(),
                }
            } else {
                let access = access.unwrap();
                ks.set("CHATGPT_ACCESS_TOKEN", access)
                    .map_err(|e| e.to_string())?;
                let mut keys = vec!["CHATGPT_ACCESS_TOKEN".to_string()];
                if let Some(acc) = tokens["account_id"].as_str().filter(|s| !s.is_empty()) {
                    ks.set("CHATGPT_ACCOUNT_ID", acc)
                        .map_err(|e| e.to_string())?;
                    keys.push("CHATGPT_ACCOUNT_ID".to_string());
                }
                let mut refreshable = false;
                if let Some(rt) = tokens["refresh_token"].as_str().filter(|s| !s.is_empty()) {
                    ks.set("CHATGPT_REFRESH_TOKEN", rt)
                        .map_err(|e| e.to_string())?;
                    keys.push("CHATGPT_REFRESH_TOKEN".to_string());
                    refreshable = true;
                }
                Connection {
                    id: new_conn_id("chatgpt"),
                    service: "chatgpt".into(),
                    label: format!("импорт из {}", path.display()),
                    subscription: "plus/pro".into(),
                    spec: "codex://gpt-5-codex".into(),
                    refreshable,
                    expires_at: None,
                    keys_written: keys,
                    created: now_ms(),
                }
            };
            vec![conn]
        }
        "opencode" => {
            let path = home.join(".local/share/opencode").join("auth.json");
            let text = std::fs::read_to_string(&path).map_err(|_| {
                format!(
                    "нет файла {}: настройте провайдеров в opencode (opencode auth login)",
                    path.display()
                )
            })?;
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            // {providerId: {type: "api", key: "…"}} — нативные провайдеры
            // (anthropic/openai/google) + openai-совместимые агрегаторы;
            // oauth-записи без переносимого ключа — пропускаем честно.
            let mut records: Vec<Connection> = Vec::new();
            let mut skipped: Vec<String> = Vec::new();
            if let Some(obj) = v.as_object() {
                for (provider, rec) in obj {
                    let key = rec["key"]
                        .as_str()
                        .or(rec["access"].as_str())
                        .unwrap_or_default();
                    if key.is_empty() {
                        continue;
                    }
                    // Go/Zen: провайдер "opencode" — api-ключ или oauth access,
                    // оба работают как Bearer на inference/go (если 401 —
                    // создайте ключ в Console: opencode.ai/console).
                    if matches!(
                        provider.as_str(),
                        "opencode" | "opencode-go" | "opencode-zen"
                    ) {
                        ks.set("OPENCODE_API_KEY", key).map_err(|e| e.to_string())?;
                        records.push(Connection {
                            id: new_conn_id("opencode"),
                            service: "opencode".into(),
                            label: format!("opencode: {provider} (Go/Zen)"),
                            subscription: "go".into(),
                            spec: "zen://gpt-5.3-codex".into(),
                            refreshable: false,
                            expires_at: None,
                            keys_written: vec!["OPENCODE_API_KEY".into()],
                            created: now_ms(),
                        });
                        continue;
                    }
                    let native: Option<(&str, &str)> = match provider.as_str() {
                        "anthropic" => Some(("ANTHROPIC_API_KEY", "anthropic://claude-sonnet-4-5")),
                        "openai" => Some(("OPENAI_API_KEY", "openai://gpt-4o-mini")),
                        "google" => Some(("GEMINI_API_KEY", "gemini://gemini-2.5-pro")),
                        _ => None,
                    };
                    let (env_name, spec) = match native {
                        Some((e, s)) => (e.to_string(), s.to_string()),
                        None => match OAI_COMPAT.iter().find(|(id, ..)| *id == provider) {
                            Some((_, env_name, base, model)) => {
                                let env_name = env_name.to_string();
                                let spec = format!("openai://{model}@{base}?env={env_name}");
                                (env_name, spec)
                            }
                            None => {
                                skipped.push(provider.clone());
                                continue;
                            }
                        },
                    };
                    ks.set(&env_name, key).map_err(|e| e.to_string())?;
                    records.push(Connection {
                        id: new_conn_id("opencode"),
                        service: "opencode".into(),
                        label: format!("opencode: {provider}"),
                        subscription: "—".into(),
                        spec,
                        refreshable: false,
                        expires_at: None,
                        keys_written: vec![env_name],
                        created: now_ms(),
                    });
                }
            }
            if records.is_empty() {
                let note = if skipped.is_empty() {
                    String::new()
                } else {
                    format!(
                        " (пропущены без переносимого ключа: {})",
                        skipped.join(", ")
                    )
                };
                return Err(format!(
                    "в {} нет переносимых ключей{}; поддержаны: anthropic, openai, google, openai-совместимые ({})",
                    path.display(),
                    note,
                    OAI_COMPAT.iter().map(|(id, ..)| *id).collect::<Vec<_>>().join(", ")
                ));
            }
            records
        }
        "google" => {
            let path = home.join(".gemini").join("oauth_creds.json");
            let text = std::fs::read_to_string(&path).map_err(|_| {
                format!(
                    "нет файла {}: выполните вход в gemini-cli (Google) или вставьте токен вручную",
                    path.display()
                )
            })?;
            let v: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let access = v["access_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("в {} нет access_token", path.display()))?;
            ks.set("GOOGLE_OAUTH_ACCESS_TOKEN", access)
                .map_err(|e| e.to_string())?;
            let mut keys = vec!["GOOGLE_OAUTH_ACCESS_TOKEN".to_string()];
            let mut refreshable = false;
            if let Some(rt) = v["refresh_token"].as_str().filter(|s| !s.is_empty()) {
                ks.set("GOOGLE_OAUTH_REFRESH_TOKEN", rt)
                    .map_err(|e| e.to_string())?;
                keys.push("GOOGLE_OAUTH_REFRESH_TOKEN".to_string());
                refreshable = true;
            }
            vec![Connection {
                id: new_conn_id("google"),
                service: "google".into(),
                label: format!("импорт из {} (Google-аккаунт)", path.display()),
                subscription: "code assist".into(),
                spec: "google://gemini-2.5-pro".into(),
                refreshable,
                expires_at: v["expiry_date"].as_u64(),
                keys_written: keys,
                created: now_ms(),
            }]
        }
        other => {
            return Err(format!(
                "неизвестный сервис импорта: {other} (claude|chatgpt|opencode|google)"
            ))
        }
    };
    // Не плодим дубликаты: прежние записи этого сервиса (для opencode — все
    // его провайдеры) отключаются — их ключи вычищаются из keys.env.
    let store = Connections::load(&store_path);
    let old_ids: Vec<String> = store
        .connections
        .iter()
        .filter(|c| c.service == service)
        .map(|c| c.id.clone())
        .collect();
    for id in old_ids {
        let _ = disconnect(ctx, &id);
    }
    let mut store = Connections::load(&store_path);
    store.connections.extend(conns.iter().cloned());
    store.save(&store_path)?;
    Ok(conns[0].clone())
}

/// Ручное подключение: вставленный токен / API-ключ.
pub fn connect_manual(
    ctx: &ServeCtx,
    service: &str,
    token: &str,
    account_id: &str,
) -> Result<Connection, String> {
    let Some(keystore) = ctx.keystore.clone() else {
        return Err("нужен workspace: ключи пишутся в <workspace>/.sint/keys.env".into());
    };
    let ks = KeyStore {
        path: Some(keystore),
    };
    let store_path = connection_store_path(ctx);
    let token = token.trim();
    if token.is_empty() {
        return Err("токен пуст".into());
    }
    let mut store = Connections::load(&store_path);
    if let Some(old) = store
        .connections
        .iter()
        .find(|c| c.service == service)
        .cloned()
    {
        disconnect(ctx, &old.id)?;
    }
    let conn = match service {
        "claude" => {
            if !token.starts_with("sk-ant-oat01-") {
                return Err("OAuth-токен Claude начинается с sk-ant-oat01- (claude setup-token или экспорт из Claude Code)".into());
            }
            ks.set("CLAUDE_OAUTH_TOKEN", token)
                .map_err(|e| e.to_string())?;
            Connection {
                id: new_conn_id("claude"),
                service: "claude".into(),
                label: "вставленный OAuth-токен".into(),
                subscription: "pro/max".into(),
                spec: "claude://claude-sonnet-4-5".into(),
                refreshable: false,
                expires_at: None,
                keys_written: vec!["CLAUDE_OAUTH_TOKEN".into()],
                created: now_ms(),
            }
        }
        "chatgpt" => {
            // формат пары "access|refresh" — удобно для ручного ввода
            let (access, refresh) = match body_refresh_hint(token) {
                Some(rt) => {
                    let (a, _) = token.split_once('|').unwrap_or((token, ""));
                    (a.trim().to_string(), Some(rt))
                }
                None => (token.to_string(), None),
            };
            ks.set("CHATGPT_ACCESS_TOKEN", &access)
                .map_err(|e| e.to_string())?;
            let mut keys = vec!["CHATGPT_ACCESS_TOKEN".to_string()];
            let mut refreshable = false;
            if let Some(rt) = refresh {
                ks.set("CHATGPT_REFRESH_TOKEN", &rt)
                    .map_err(|e| e.to_string())?;
                keys.push("CHATGPT_REFRESH_TOKEN".to_string());
                refreshable = true;
            }
            if !account_id.trim().is_empty() {
                ks.set("CHATGPT_ACCOUNT_ID", account_id.trim())
                    .map_err(|e| e.to_string())?;
                keys.push("CHATGPT_ACCOUNT_ID".to_string());
            }
            Connection {
                id: new_conn_id("chatgpt"),
                service: "chatgpt".into(),
                label: "вставленный токен".into(),
                subscription: "plus/pro".into(),
                spec: "codex://gpt-5-codex".into(),
                refreshable,
                expires_at: None,
                keys_written: keys,
                created: now_ms(),
            }
        }
        "gemini" => {
            ks.set("GEMINI_API_KEY", token).map_err(|e| e.to_string())?;
            Connection {
                id: new_conn_id("gemini"),
                service: "gemini".into(),
                label: "ключ AI Studio".into(),
                subscription: "free/paid".into(),
                spec: "gemini://gemini-2.5-pro".into(),
                refreshable: false,
                expires_at: None,
                keys_written: vec!["GEMINI_API_KEY".into()],
                created: now_ms(),
            }
        }
        "opencode" => {
            // Ключ Go/Zen (personal API key из Console или oauth access):
            // спека задаётся ЯВНО, чтобы effective не зависел от auto-chain.
            ks.set("OPENCODE_API_KEY", token)
                .map_err(|e| e.to_string())?;
            Connection {
                id: new_conn_id("opencode"),
                service: "opencode".into(),
                label: "ключ OpenCode Go/Zen (вставлен вручную)".into(),
                subscription: "go".into(),
                spec: "zen://gpt-5.3-codex".into(),
                refreshable: false,
                expires_at: None,
                keys_written: vec!["OPENCODE_API_KEY".into()],
                created: now_ms(),
            }
        }
        "google" => {
            // Формат пары "access|refresh" — как у chatgpt; один access тоже
            // принимается (без авто-refresh).
            let (access, refresh) = match body_refresh_hint(token) {
                Some(rt) => {
                    let (a, _) = token.split_once('|').unwrap_or((token, ""));
                    (a.trim().to_string(), Some(rt))
                }
                None => (token.to_string(), None),
            };
            ks.set("GOOGLE_OAUTH_ACCESS_TOKEN", &access)
                .map_err(|e| e.to_string())?;
            let mut keys = vec!["GOOGLE_OAUTH_ACCESS_TOKEN".to_string()];
            let mut refreshable = false;
            if let Some(rt) = refresh.filter(|t| !t.is_empty()) {
                ks.set("GOOGLE_OAUTH_REFRESH_TOKEN", &rt)
                    .map_err(|e| e.to_string())?;
                keys.push("GOOGLE_OAUTH_REFRESH_TOKEN".to_string());
                refreshable = true;
            }
            Connection {
                id: new_conn_id("google"),
                service: "google".into(),
                label: "Google-токен (вставлен вручную)".into(),
                subscription: "code assist".into(),
                spec: "google://gemini-2.5-pro".into(),
                refreshable,
                expires_at: None,
                keys_written: keys,
                created: now_ms(),
            }
        }
        other => {
            return Err(format!(
                "неизвестный сервис: {other} (claude|chatgpt|gemini|opencode|google)"
            ))
        }
    };
    store.connections.retain(|c| c.service != service);
    store.connections.push(conn.clone());
    store.save(&store_path)?;
    Ok(conn)
}

/// Ручной ввод пары токенов: "access|refresh" → Some(refresh).
fn body_refresh_hint(token: &str) -> Option<String> {
    let (a, b) = token.split_once('|')?;
    if a.len() > 10 && b.len() > 10 {
        Some(b.to_string())
    } else {
        None
    }
}

/// Обновить токен учётки (пока поддержан только ChatGPT — endpoint и
/// client_id Codex CLI проверены по публичным источникам).
pub fn refresh(ctx: &ServeCtx, id: &str) -> Result<Connection, String> {
    let store_path = connection_store_path(ctx);
    let store = Connections::load(&store_path);
    let Some(conn) = store.connections.iter().find(|c| c.id == id).cloned() else {
        return Err("подключение не найдено".into());
    };
    if !conn.refreshable {
        return Err(format!(
            "авто-обновление для «{}» не поддержано: подключите учётку заново (импорт берёт свежий токен)",
            conn.service
        ));
    }
    match conn.service.as_str() {
        "google" => {
            let ks = KeyStore {
                path: ctx.keystore.clone(),
            };
            let rt = ks
                .get("GOOGLE_OAUTH_REFRESH_TOKEN")
                .filter(|t| !t.is_empty())
                .ok_or("нет GOOGLE_OAUTH_REFRESH_TOKEN в keys.env")?;
            let (access, new_rt) = sint_llm::gemini::refresh_google(&rt)
                .map_err(|e| format!("запрос обновления токена: {e}"))?;
            let ksw = KeyStore {
                path: ctx.keystore.clone(),
            };
            ksw.set("GOOGLE_OAUTH_ACCESS_TOKEN", &access)
                .map_err(|e| e.to_string())?;
            if let Some(nr) = new_rt {
                let _ = ksw.set("GOOGLE_OAUTH_REFRESH_TOKEN", &nr);
            }
            Ok(conn)
        }
        "chatgpt" => {
            let ks = KeyStore {
                path: ctx.keystore.clone(),
            };
            let rt = ks
                .get("CHATGPT_REFRESH_TOKEN")
                .filter(|t| !t.is_empty())
                .ok_or("нет CHATGPT_REFRESH_TOKEN в keys.env")?;
            let body = json!({
                "grant_type": "refresh_token",
                "refresh_token": rt,
                "client_id": codex::CODEX_CLIENT_ID,
            });
            let transport = CurlTransport::new(30);
            let raw = transport
                .post(
                    codex::OPENAI_AUTH_REFRESH_URL,
                    &[("Content-Type".into(), "application/json".into())],
                    &body.to_string(),
                    None,
                )
                .map_err(|e| format!("запрос обновления токена: {e}"))?;
            let v: Value =
                serde_json::from_str(raw.trim()).map_err(|e| format!("ответ токена: {e}"))?;
            let access = v["access_token"].as_str().ok_or_else(|| {
                format!("нет access_token в ответе: {}", &raw[..raw.len().min(160)])
            })?;
            let ksw = KeyStore {
                path: ctx.keystore.clone(),
            };
            ksw.set("CHATGPT_ACCESS_TOKEN", access)
                .map_err(|e| e.to_string())?;
            if let Some(nt) = v["refresh_token"].as_str() {
                let _ = ksw.set("CHATGPT_REFRESH_TOKEN", nt);
            }
            Ok(conn)
        }
        other => Err(format!("обновление для {other} не поддержано")),
    }
}

/// Отключить: удалить запись и вычистить ключи, которые записал импорт.
pub fn disconnect(ctx: &ServeCtx, id: &str) -> Result<(), String> {
    let store_path = connection_store_path(ctx);
    let mut store = Connections::load(&store_path);
    let Some(conn) = store.connections.iter().find(|c| c.id == id).cloned() else {
        return Err("подключение не найдено".into());
    };
    if let Some(ks_path) = &ctx.keystore {
        let ks = KeyStore {
            path: Some(ks_path.clone()),
        };
        for k in &conn.keys_written {
            let _ = ks.remove(k);
        }
    }
    store.connections.retain(|c| c.id != id);
    store.save(&store_path)
}

/// Путь к хранилищу метаданных подключений.
pub fn connection_store_path(ctx: &ServeCtx) -> PathBuf {
    match (&ctx.workspace, &ctx.keystore) {
        (Some(ws), _) => ws.join(".sint").join("connections.json"),
        (None, Some(ks)) => {
            // рядом с keys.env — чтобы «отключить» работало и без workspace
            ks.parent()
                .map(|p| p.join("connections.json"))
                .unwrap_or_else(|| PathBuf::from("connections.json"))
        }
        _ => PathBuf::from(".sint/connections.json"),
    }
}

/// Срок истечения для GUI: просрочено/скоро/ок.
pub fn expiry_note(expires_at: Option<u64>) -> &'static str {
    match expires_at {
        None => "срок неизвестен",
        Some(ms) => {
            let now = now_ms();
            if ms <= now {
                "истёк — обновите подключение"
            } else if ms - now < 3600_000 {
                "истекает — обновите подключение"
            } else {
                "действует"
            }
        }
    }
}

/// Все доступные спеки провайдеров workspace: облачные ключи, подписки
/// и openai-совместимые ключи (OpenCode и др.) — для GUI и API-клиентов.
pub fn available_specs(ctx: &ServeCtx) -> Vec<Value> {
    let ks = KeyStore {
        path: ctx.keystore.clone(),
    };
    let has = |n: &str| ks.get(n).is_some();
    let mut out: Vec<Value> = Vec::new();
    if has("OPENAI_API_KEY") {
        out.push(json!({"spec": "openai://gpt-4o-mini", "source": "ключ OpenAI"}));
    }
    if has("ANTHROPIC_API_KEY") {
        out.push(json!({"spec": "anthropic://claude-sonnet-4-5", "source": "ключ Anthropic"}));
    }
    if has("CLAUDE_OAUTH_TOKEN") {
        out.push(
            json!({"spec": "claude://claude-sonnet-4-5", "source": "подписка Claude Pro/Max"}),
        );
    }
    if has("CHATGPT_ACCESS_TOKEN") {
        out.push(json!({"spec": "codex://gpt-5-codex", "source": "подписка ChatGPT Plus/Pro"}));
    }
    if has("GEMINI_API_KEY") {
        out.push(json!({"spec": "gemini://gemini-2.5-pro", "source": "ключ Gemini AI Studio"}));
    }
    if has("OPENCODE_API_KEY") {
        out.push(json!({"spec": "zen://gpt-5.3-codex", "source": "подписка OpenCode Go/Zen"}));
    }
    if has("GOOGLE_OAUTH_ACCESS_TOKEN") {
        out.push(
            json!({"spec": "google://gemini-2.5-pro", "source": "подписка Google (Code Assist)"}),
        );
    }
    for (id, env_name, base, model) in OAI_COMPAT {
        if has(env_name) {
            out.push(json!({
                "spec": format!("openai://{model}@{base}?env={env_name}"),
                "source": format!("ключ {id} (openai-совместимый)"),
            }));
        }
    }
    out
}

/// Текущее состояние подключений для API/GUI.
pub fn status(ctx: &ServeCtx) -> Value {
    let store = Connections::load(&connection_store_path(ctx));
    let conns: Vec<Value> = store
        .connections
        .iter()
        .map(|c| {
            let mut v = c.to_json();
            v["expiry"] = json!(expiry_note(c.expires_at));
            v
        })
        .collect();
    let sources: Vec<Value> = import_sources(ctx)
        .iter()
        .map(|s| json!({"service": s.service, "title": s.title, "path": s.path, "found": s.found, "note": s.note}))
        .collect();
    json!({
        "connections": conns,
        "sources": sources,
        "available_specs": available_specs(ctx),
        "specs": {
            "claude": "claude://claude-sonnet-4-5",
            "chatgpt": "codex://gpt-5-codex",
            "gemini": "gemini://gemini-2.5-pro",
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    /// Оба импорт-теста подменяют глобальный HOME — гоняем их по очереди.
    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct FakeHome(PathBuf);
    impl Drop for FakeHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp_home(tag: &str) -> FakeHome {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "sint-conn-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&d).unwrap();
        FakeHome(d)
    }

    fn ctx_with(hd: &Path) -> (ServeCtx, PathBuf) {
        let ws = hd.join("ws");
        std::fs::create_dir_all(ws.join(".sint")).unwrap();
        let ctx = ServeCtx {
            vault: ws.join("vault"),
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            keystore: Some(ws.join(".sint").join("keys.env")),
            ..Default::default()
        };
        (ctx, ws)
    }

    /// Импорт под своим HOME (env swap, безопасно в однопоточных тестах
    /// этого модуля — ставим общий лок через seq, но env глобален, поэтому
    /// держим импорт-тесты в одном тесте последовательно).
    #[test]
    fn import_claude_chatgpt_opencode_lifecycle() {
        let _home_guard = HOME_LOCK.lock().unwrap();
        let hd = tmp_home("lc");
        let home = hd.0.clone();
        // Claude Code учётка
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude/.credentials.json"),
            json!({"claudeAiOauth": {
                "accessToken": "sk-ant-oat01-test", "refreshToken": "sk-ant-ort01-test",
                "expiresAt": now_ms() + 86400_000, "scopes": ["user:inference"],
                "subscriptionType": "max"
            }})
            .to_string(),
        )
        .unwrap();
        // Codex учётка
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(
            home.join(".codex/auth.json"),
            json!({"OPENAI_API_KEY": null, "tokens": {
                "id_token": "i", "access_token": "at-test", "refresh_token": "rt-test",
                "account_id": "acc-1"
            }, "last_refresh": "2026-12-08"})
            .to_string(),
        )
        .unwrap();
        // OpenCode учётка
        std::fs::create_dir_all(home.join(".local/share/opencode")).unwrap();
        std::fs::write(
            home.join(".local/share/opencode/auth.json"),
            json!({
                "anthropic": {"type": "api", "key": "sk-ant-api03-oc"},
                "openai": {"type": "api", "key": "sk-oc-openai"},
                "openrouter": {"type": "api", "key": "sk-or-test"},
                "copilot": {"type": "oauth", "access": "x"}
            })
            .to_string(),
        )
        .unwrap();

        // подменяем HOME на время импорта
        let old_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &home);
        let (ctx, ws) = ctx_with(&home);

        // скан источников видит все три файла
        let sources = import_sources(&ctx);
        let f = |s: &str| {
            sources
                .iter()
                .find(|x| x.service == s)
                .map(|x| x.found)
                .unwrap_or(false)
        };
        assert!(
            f("claude") && f("chatgpt") && f("opencode"),
            "все источники найдены"
        );

        // импорт Claude
        let c = import_from_cli(&ctx, "claude").unwrap();
        assert!(c.spec.starts_with("claude://"));
        assert_eq!(c.subscription, "max");
        let ks = KeyStore {
            path: Some(ws.join(".sint/keys.env")),
        };
        assert_eq!(
            ks.get("CLAUDE_OAUTH_TOKEN").as_deref(),
            Some("sk-ant-oat01-test")
        );
        // статус отдаёт запись
        let st = status(&ctx);
        assert_eq!(st["connections"].as_array().unwrap().len(), 1);
        assert_eq!(st["connections"][0]["service"], json!("claude"));

        // импорт ChatGPT
        let c2 = import_from_cli(&ctx, "chatgpt").unwrap();
        assert!(c2.refreshable, "есть refresh_token → авто-обновление");
        assert!(c2.spec.starts_with("codex://"));
        assert_eq!(ks.get("CHATGPT_ACCOUNT_ID").as_deref(), Some("acc-1"));

        // импорт OpenCode: по записи на провайдера, copilot пропущен
        let c3 = import_from_cli(&ctx, "opencode").unwrap();
        assert_eq!(c3.label, "opencode: anthropic", "первая запись — антропик");
        assert_eq!(
            ks.get("ANTHROPIC_API_KEY").as_deref(),
            Some("sk-ant-api03-oc")
        );
        assert_eq!(ks.get("OPENROUTER_API_KEY").as_deref(), Some("sk-or-test"));
        let st_oc = status(&ctx);
        let oc: Vec<&Value> = st_oc["connections"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["service"] == json!("opencode"))
            .collect();
        assert_eq!(oc.len(), 3, "anthropic + openai + openrouter");
        assert!(
            oc.iter().any(|c| c["spec"]
                .as_str()
                .unwrap()
                .contains("?env=OPENROUTER_API_KEY")),
            "спека openai-совместимого с ?env="
        );
        assert!(st_oc["available_specs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["spec"]
                .as_str()
                .unwrap()
                .contains("?env=OPENROUTER_API_KEY")));

        // дубликат: повторный импорт claude заменяет запись (не плодит)
        let _ = import_from_cli(&ctx, "claude").unwrap();
        let st = status(&ctx);
        assert_eq!(
            st["connections"].as_array().unwrap().len(),
            5,
            "claude+chatgpt+opencode×3 (по записи на провайдера)"
        );
        assert_eq!(
            st["connections"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["service"] == json!("claude"))
                .count(),
            1
        );

        // отключение claude чистит его ключи (id ищем по сервису — порядок
        // записей меняется после повторного импорта)
        let cid = st["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["service"] == json!("claude"))
            .map(|c| c["id"].as_str().unwrap().to_string())
            .unwrap();
        disconnect(&ctx, &cid).unwrap();
        let st = status(&ctx);
        assert_eq!(st["connections"].as_array().unwrap().len(), 4);
        assert!(
            ks.get("CLAUDE_OAUTH_TOKEN").is_none(),
            "ключ убран из keys.env"
        );

        // ручное подключение chatgpt парой access|refresh
        let cm = connect_manual(
            &ctx,
            "chatgpt",
            "at-manual-1234567|rt-manual-7654321",
            "acc-9",
        )
        .unwrap();
        assert!(cm.refreshable);
        assert_eq!(
            ks.get("CHATGPT_ACCESS_TOKEN").as_deref(),
            Some("at-manual-1234567")
        );
        assert_eq!(
            ks.get("CHATGPT_REFRESH_TOKEN").as_deref(),
            Some("rt-manual-7654321")
        );

        // ручное подключение gemini ключом
        let cg = connect_manual(&ctx, "gemini", "AIza-test", "").unwrap();
        assert!(cg.spec.starts_with("gemini://"));
        assert_eq!(ks.get("GEMINI_API_KEY").as_deref(), Some("AIza-test"));

        // неверный формат токена claude отклоняется
        assert!(connect_manual(&ctx, "claude", "wrong-token", "").is_err());

        // disconnect gemini чистит GEMINI_API_KEY
        disconnect(&ctx, &cg.id).unwrap();
        assert!(ks.get("GEMINI_API_KEY").is_none());

        if let Some(h) = old_home {
            std::env::set_var("HOME", h);
        }
    }

    #[test]
    fn manual_opencode_google_connect() {
        let hd = tmp_home("manual-og");
        let (ctx, _s) = ctx_with(&hd.0);
        let ks = KeyStore {
            path: Some(ctx.keystore.clone().unwrap()),
        };
        // OpenCode Go: ключ → OPENCODE_API_KEY + ЯВНАЯ спека zen://
        // (effective не должен оставаться mock://demo ни на одной версии).
        let oc = connect_manual(&ctx, "opencode", "oc-manual-key-123", "").unwrap();
        assert_eq!(oc.spec, "zen://gpt-5.3-codex");
        assert!(oc.subscription.contains("go"));
        assert_eq!(
            ks.get("OPENCODE_API_KEY").as_deref(),
            Some("oc-manual-key-123")
        );
        // Google: пара "access|refresh" → оба ключа + refreshable
        let g = connect_manual(&ctx, "google", "gac-manual-123|grt-manual-456", "").unwrap();
        assert_eq!(g.spec, "google://gemini-2.5-pro");
        assert!(g.refreshable);
        assert_eq!(
            ks.get("GOOGLE_OAUTH_ACCESS_TOKEN").as_deref(),
            Some("gac-manual-123")
        );
        assert_eq!(
            ks.get("GOOGLE_OAUTH_REFRESH_TOKEN").as_deref(),
            Some("grt-manual-456")
        );
        // только access — без refresh, честно refreshable: false
        let g2 = connect_manual(&ctx, "google", "gac-only-789", "").unwrap();
        assert!(!g2.refreshable);
        assert!(ks.get("GOOGLE_OAUTH_REFRESH_TOKEN").is_none());
        assert!(connect_manual(&ctx, "opencode", "  ", "").is_err());
        // Повторное подключение ЗАМЕНЯЕТ запись того же сервиса (старая
        // удаляется вместе с ключами) — disconnect по старому id не нужен.
        let oc2 = connect_manual(&ctx, "opencode", "oc-manual-key-456", "").unwrap();
        assert_eq!(
            ks.get("OPENCODE_API_KEY").as_deref(),
            Some("oc-manual-key-456")
        );
        disconnect(&ctx, &oc2.id).unwrap();
        assert_eq!(ks.get("OPENCODE_API_KEY"), None);
        disconnect(&ctx, &g2.id).unwrap();
        assert_eq!(ks.get("GOOGLE_OAUTH_ACCESS_TOKEN"), None);
    }

    #[test]
    fn import_codex_api_key_fallback() {
        let _home_guard = HOME_LOCK.lock().unwrap();
        let hd = tmp_home("codexkey");
        let home = hd.0.clone();
        // codex login по API-ключу: в auth.json tokens нет, есть OPENAI_API_KEY
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(
            home.join(".codex/auth.json"),
            json!({"OPENAI_API_KEY": "sk-codex-key", "tokens": null}).to_string(),
        )
        .unwrap();
        let old_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &home);
        let (ctx, ws) = ctx_with(&home);
        let c = import_from_cli(&ctx, "chatgpt").unwrap();
        assert_eq!(c.spec, "openai://gpt-4o-mini");
        assert_eq!(c.subscription, "api");
        assert!(c.label.contains("API-ключ"));
        let ks = KeyStore {
            path: Some(ws.join(".sint/keys.env")),
        };
        assert_eq!(ks.get("OPENAI_API_KEY").as_deref(), Some("sk-codex-key"));
        // повторный импорт не плодит записи
        let _ = import_from_cli(&ctx, "chatgpt").unwrap();
        let st = status(&ctx);
        assert_eq!(
            st["connections"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["service"] == json!("chatgpt"))
                .count(),
            1
        );
        if let Some(h) = old_home {
            std::env::set_var("HOME", h);
        }
    }

    #[test]
    fn connections_store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("sint-conn-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("connections.json");
        let mut st = Connections::default();
        st.connections.push(Connection {
            id: "chatgpt-abc123".into(),
            service: "chatgpt".into(),
            label: "тест".into(),
            subscription: "plus".into(),
            spec: "codex://gpt-5-codex".into(),
            refreshable: true,
            expires_at: Some(123),
            keys_written: vec!["CHATGPT_ACCESS_TOKEN".into()],
            created: 1,
        });
        st.save(&p).unwrap();
        let back = Connections::load(&p);
        assert_eq!(back.connections.len(), 1);
        assert_eq!(back.connections[0].subscription, "plus");
        assert_eq!(
            back.connections[0].keys_written,
            vec!["CHATGPT_ACCESS_TOKEN"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
