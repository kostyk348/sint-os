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
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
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
        std::fs::write(path, serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?)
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
    let claude_path = home.clone().map(|h| h.join(".claude").join(".credentials.json"));
    let codex_path = home.clone().map(|h| h.join(".codex").join("auth.json"));
    let opencode_path = home.map(|h| h.join(".local/share/opencode").join("auth.json"));
    let ks = KeyStore { path: ctx.keystore.clone() };
    let gemini_set = ks.get("GEMINI_API_KEY").is_some() || std::env::var("GEMINI_API_KEY").ok().filter(|k| !k.is_empty()).is_some();
    vec![
        ImportSource {
            service: "claude",
            title: "Claude Code (Pro/Max)",
            path: claude_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            found: claude_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "macOS: токен в Keychain, файл не остаётся — вставьте токен вручную",
        },
        ImportSource {
            service: "chatgpt",
            title: "Codex CLI (ChatGPT Plus/Pro)",
            path: codex_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            found: codex_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "access-токен + авто-refresh по refresh_token",
        },
        ImportSource {
            service: "opencode",
            title: "OpenCode (ключи провайдеров)",
            path: opencode_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            found: opencode_path.as_ref().map(|p| check(p)).unwrap_or(false),
            note: "переносим ключи anthropic/openai/google из auth.json",
        },
        ImportSource {
            service: "gemini",
            title: "Gemini API (AI Studio)",
            path: "GEMINI_API_KEY (env или вставка)".into(),
            found: gemini_set,
            note: "Google-аккаунт (gemini-cli OAuth) не поддерживается: нужен ключ AI Studio",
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
    format!("{service}-{}", &blake3::hash(raw.as_bytes()).to_hex().to_string()[..6])
}

/// Импорт учётки из файла CLI-инструмента. Возвращает готовую запись.
pub fn import_from_cli(ctx: &ServeCtx, service: &str) -> Result<Connection, String> {
    let Some(keystore) = ctx.keystore.clone() else {
        return Err("нужен workspace: ключи пишутся в <workspace>/.sint/keys.env".into());
    };
    let ks = KeyStore { path: Some(keystore.clone()) };
    let home = home_dir().ok_or("не найден домашний каталог (HOME)")?;
    let store_path = connection_store_path(ctx);

    // Не плодим дубликаты: один сервис = одна активная учётка.
    let mut store = Connections::load(&store_path);
    if let Some(old) = store.connections.iter().find(|c| c.service == service).cloned() {
        disconnect(ctx, &old.id)?;
    }

    let conn = match service {
        "claude" => {
            let path = home.join(".claude").join(".credentials.json");
            let text = std::fs::read_to_string(&path)
                .map_err(|_| format!("нет файла {}: подключите Claude Code или вставьте токен вручную", path.display()))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let oauth = &v["claudeAiOauth"];
            let access = oauth["accessToken"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("в {} нет claudeAiOauth.accessToken", path.display()))?;
            ks.set("CLAUDE_OAUTH_TOKEN", access).map_err(|e| e.to_string())?;
            let mut keys = vec!["CLAUDE_OAUTH_TOKEN".to_string()];
            if let Some(rt) = oauth["refreshToken"].as_str().filter(|s| !s.is_empty()) {
                ks.set("CLAUDE_REFRESH_TOKEN", rt).map_err(|e| e.to_string())?;
                keys.push("CLAUDE_REFRESH_TOKEN".to_string());
            }
            let sub = oauth["subscriptionType"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| "pro/max".into());
            let expires_at = oauth["expiresAt"].as_u64();
            Connection {
                id: new_conn_id("claude"),
                service: "claude".into(),
                label: format!("импорт из {}", path.display()),
                subscription: sub,
                spec: "claude://claude-sonnet-4-5".into(),
                refreshable: false,
                expires_at,
                keys_written: keys,
                created: now_ms(),
            }
        }
        "chatgpt" => {
            let path = home.join(".codex").join("auth.json");
            let text = std::fs::read_to_string(&path)
                .map_err(|_| format!("нет файла {}: выполните codex login или вставьте токен вручную", path.display()))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let tokens = &v["tokens"];
            let access = tokens["access_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("в {} нет tokens.access_token (возможно, вход по API-ключу)", path.display()))?;
            ks.set("CHATGPT_ACCESS_TOKEN", access).map_err(|e| e.to_string())?;
            let mut keys = vec!["CHATGPT_ACCESS_TOKEN".to_string()];
            if let Some(acc) = tokens["account_id"].as_str().filter(|s| !s.is_empty()) {
                ks.set("CHATGPT_ACCOUNT_ID", acc).map_err(|e| e.to_string())?;
                keys.push("CHATGPT_ACCOUNT_ID".to_string());
            }
            let mut refreshable = false;
            if let Some(rt) = tokens["refresh_token"].as_str().filter(|s| !s.is_empty()) {
                ks.set("CHATGPT_REFRESH_TOKEN", rt).map_err(|e| e.to_string())?;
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
        }
        "opencode" => {
            let path = home.join(".local/share/opencode").join("auth.json");
            let text = std::fs::read_to_string(&path)
                .map_err(|_| format!("нет файла {}: настройте провайдеров в opencode (opencode auth login)", path.display()))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            // {providerId: {type: "api", key: "…"}} — переносим известные нам.
            const MAP: &[(&str, &str)] = &[
                ("anthropic", "ANTHROPIC_API_KEY"),
                ("openai", "OPENAI_API_KEY"),
                ("google", "GEMINI_API_KEY"),
            ];
            let mut transferred: Vec<String> = Vec::new();
            let mut keys = Vec::new();
            if let Some(obj) = v.as_object() {
                for (provider, rec) in obj {
                    let Some(env_name) = MAP.iter().find(|(p, _)| p == provider).map(|(_, e)| *e) else {
                        continue;
                    };
                    let key = rec["key"].as_str().or(rec["access"].as_str()).unwrap_or_default();
                    if key.is_empty() {
                        continue;
                    }
                    ks.set(env_name, key).map_err(|e| e.to_string())?;
                    keys.push(env_name.to_string());
                    transferred.push(provider.to_string());
                }
            }
            if transferred.is_empty() {
                return Err(format!(
                    "в {} нет ключей anthropic/openai/google — переносить нечего",
                    path.display()
                ));
            }
            let spec = if keys.iter().any(|k| k == "ANTHROPIC_API_KEY") {
                "anthropic://claude-sonnet-4-5"
            } else if keys.iter().any(|k| k == "GEMINI_API_KEY") {
                "gemini://gemini-2.5-pro"
            } else {
                "openai://gpt-4o-mini"
            };
            Connection {
                id: new_conn_id("opencode"),
                service: "opencode".into(),
                label: format!("импорт из {} → {}", path.display(), transferred.join(", ")),
                subscription: "—".into(),
                spec: spec.into(),
                refreshable: false,
                expires_at: None,
                keys_written: keys,
                created: now_ms(),
            }
        }
        other => return Err(format!("неизвестный сервис импорта: {other} (claude|chatgpt|opencode)")),
    };
    store.connections.retain(|c| c.service != service);
    store.connections.push(conn.clone());
    store.save(&store_path)?;
    Ok(conn)
}

/// Ручное подключение: вставленный токен / API-ключ.
pub fn connect_manual(ctx: &ServeCtx, service: &str, token: &str, account_id: &str) -> Result<Connection, String> {
    let Some(keystore) = ctx.keystore.clone() else {
        return Err("нужен workspace: ключи пишутся в <workspace>/.sint/keys.env".into());
    };
    let ks = KeyStore { path: Some(keystore) };
    let store_path = connection_store_path(ctx);
    let token = token.trim();
    if token.is_empty() {
        return Err("токен пуст".into());
    }
    let mut store = Connections::load(&store_path);
    if let Some(old) = store.connections.iter().find(|c| c.service == service).cloned() {
        disconnect(ctx, &old.id)?;
    }
    let conn = match service {
        "claude" => {
            if !token.starts_with("sk-ant-oat01-") {
                return Err("OAuth-токен Claude начинается с sk-ant-oat01- (claude setup-token или экспорт из Claude Code)".into());
            }
            ks.set("CLAUDE_OAUTH_TOKEN", token).map_err(|e| e.to_string())?;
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
            ks.set("CHATGPT_ACCESS_TOKEN", &access).map_err(|e| e.to_string())?;
            let mut keys = vec!["CHATGPT_ACCESS_TOKEN".to_string()];
            let mut refreshable = false;
            if let Some(rt) = refresh {
                ks.set("CHATGPT_REFRESH_TOKEN", &rt).map_err(|e| e.to_string())?;
                keys.push("CHATGPT_REFRESH_TOKEN".to_string());
                refreshable = true;
            }
            if !account_id.trim().is_empty() {
                ks.set("CHATGPT_ACCOUNT_ID", account_id.trim()).map_err(|e| e.to_string())?;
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
        other => return Err(format!("неизвестный сервис: {other} (claude|chatgpt|gemini)")),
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
        "chatgpt" => {
            let ks = KeyStore { path: ctx.keystore.clone() };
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
            let v: Value = serde_json::from_str(raw.trim()).map_err(|e| format!("ответ токена: {e}"))?;
            let access = v["access_token"]
                .as_str()
                .ok_or_else(|| format!("нет access_token в ответе: {}", &raw[..raw.len().min(160)]))?;
            let ksw = KeyStore { path: ctx.keystore.clone() };
            ksw.set("CHATGPT_ACCESS_TOKEN", access).map_err(|e| e.to_string())?;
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
        let ks = KeyStore { path: Some(ks_path.clone()) };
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
            ks.parent().map(|p| p.join("connections.json")).unwrap_or_else(|| PathBuf::from("connections.json"))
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
        let f = |s: &str| sources.iter().find(|x| x.service == s).map(|x| x.found).unwrap_or(false);
        assert!(f("claude") && f("chatgpt") && f("opencode"), "все источники найдены");

        // импорт Claude
        let c = import_from_cli(&ctx, "claude").unwrap();
        assert!(c.spec.starts_with("claude://"));
        assert_eq!(c.subscription, "max");
        let ks = KeyStore { path: Some(ws.join(".sint/keys.env")) };
        assert_eq!(ks.get("CLAUDE_OAUTH_TOKEN").as_deref(), Some("sk-ant-oat01-test"));
        // статус отдаёт запись
        let st = status(&ctx);
        assert_eq!(st["connections"].as_array().unwrap().len(), 1);
        assert_eq!(st["connections"][0]["service"], json!("claude"));

        // импорт ChatGPT
        let c2 = import_from_cli(&ctx, "chatgpt").unwrap();
        assert!(c2.refreshable, "есть refresh_token → авто-обновление");
        assert!(c2.spec.starts_with("codex://"));
        assert_eq!(ks.get("CHATGPT_ACCOUNT_ID").as_deref(), Some("acc-1"));

        // импорт OpenCode: антропик + опенай переехали, copilot — нет
        let c3 = import_from_cli(&ctx, "opencode").unwrap();
        assert!(c3.label.contains("anthropic") && c3.label.contains("openai"));
        assert!(!c3.label.contains("copilot"));
        assert_eq!(ks.get("ANTHROPIC_API_KEY").as_deref(), Some("sk-ant-api03-oc"));

        // дубликат: повторный импорт claude заменяет запись (не плодит)
        let _ = import_from_cli(&ctx, "claude").unwrap();
        let st = status(&ctx);
        assert_eq!(st["connections"].as_array().unwrap().len(), 3, "claude+chatgpt+opencode");
        assert_eq!(
            st["connections"].as_array().unwrap().iter().filter(|c| c["service"] == json!("claude")).count(),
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
        assert_eq!(st["connections"].as_array().unwrap().len(), 2);
        assert!(ks.get("CLAUDE_OAUTH_TOKEN").is_none(), "ключ убран из keys.env");

        // ручное подключение chatgpt парой access|refresh
        let cm = connect_manual(&ctx, "chatgpt", "at-manual-1234567|rt-manual-7654321", "acc-9").unwrap();
        assert!(cm.refreshable);
        assert_eq!(ks.get("CHATGPT_ACCESS_TOKEN").as_deref(), Some("at-manual-1234567"));
        assert_eq!(ks.get("CHATGPT_REFRESH_TOKEN").as_deref(), Some("rt-manual-7654321"));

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
        assert_eq!(back.connections[0].keys_written, vec!["CHATGPT_ACCESS_TOKEN"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
