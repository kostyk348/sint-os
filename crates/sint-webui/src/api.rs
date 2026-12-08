//! API v1 SINT-OS: полноценный программный доступ — чат со стримингом,
//! навыки, SXP, расход токенов. Авторизация Bearer-ключами, тарифные планы
//! с лимитами токенов, журнал расхода (ledger).
//!
//! Модель подписок: `keys.json` = [{key, plan, tokens_limit, tokens_used}].
//! free — 50k токенов, pro — 1M. Каждый запрос чата списывает фактический
//! расход дельты сессии и пишет запись в `usage.jsonl`. Без `keys.json`
//! сервер работает в локальном режиме без авторизации (inspector-стиль).

use std::io::Write as _;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::bots::{self, Bot};
use sint_agent::{Agent, AgentConfig, AgentEvent, ProviderFactory};
use sint_llm::{KeyStore, Provider};
use sint_skills::{load_dir as skills_load, set_enabled as skill_set_enabled, Router as SkillsRouter};

/// Конфигурация сервера.
#[derive(Clone, Debug, Default)]
pub struct ServeCtx {
    /// Ваулт .eml (инспектор прогонов).
    pub vault: PathBuf,
    /// Каталог JSONL-сессий агента.
    pub sessions: PathBuf,
    /// Workspace для живого чата (None — только инспектор).
    pub workspace: Option<PathBuf>,
    /// Спека провайдера (openai://… | anthropic://… | local://… | mock://demo).
    pub provider_spec: Option<String>,
    /// Файл ключей провайдеров (.sint/keys.env).
    pub keystore: Option<PathBuf>,
    /// Файл API-ключей с планами (None — без авторизации).
    pub keys_file: Option<PathBuf>,
}

// ━━━━━━━━━━ API-ключи и тарифы ━━━━━━━━━━

#[derive(Clone, Debug)]
pub struct ApiKey {
    pub key: String,
    pub plan: String,
    pub tokens_limit: u64,
    pub tokens_used: u64,
}

pub const PLAN_LIMITS: &[(&str, u64)] = &[("free", 50_000), ("pro", 1_000_000), ("team", 10_000_000)];

pub fn plan_limit(plan: &str) -> u64 {
    PLAN_LIMITS
        .iter()
        .find(|(p, _)| *p == plan)
        .map(|(_, l)| *l)
        .unwrap_or(50_000)
}

#[derive(Clone, Debug, Default)]
pub struct ApiKeys {
    pub keys: Vec<ApiKey>,
}

impl ApiKeys {
    pub fn load(path: &Path) -> ApiKeys {
        let mut out = ApiKeys::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return out;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return out;
        };
        for k in v["keys"].as_array().cloned().unwrap_or_default() {
            let plan = k["plan"].as_str().unwrap_or("free").to_string();
            out.keys.push(ApiKey {
                key: k["key"].as_str().unwrap_or_default().to_string(),
                plan: plan.clone(),
                tokens_limit: k["tokens_limit"].as_u64().unwrap_or_else(|| plan_limit(&plan)),
                tokens_used: k["tokens_used"].as_u64().unwrap_or(0),
            });
        }
        out
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let v = json!({"keys": self.keys.iter().map(|k| json!({
            "key": k.key, "plan": k.plan,
            "tokens_limit": k.tokens_limit, "tokens_used": k.tokens_used,
        })).collect::<Vec<_>>()});
        std::fs::write(path, v.to_string()).map_err(|e| e.to_string())
    }

    pub fn create(path: &Path, plan: &str) -> Result<ApiKey, String> {
        let mut ks = Self::load(path);
        let mut raw = format!("sk-sint-{:x}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64);
        raw.truncate(38);
        let k = ApiKey {
            key: raw,
            plan: plan.to_string(),
            tokens_limit: plan_limit(plan),
            tokens_used: 0,
        };
        ks.keys.push(k.clone());
        ks.save(path)?;
        Ok(k)
    }

    pub fn verify(&self, token: &str) -> Option<ApiKey> {
        self.keys.iter().find(|k| k.key == token).cloned()
    }
}

// ━━━━━━━━━━ журнал расхода ━━━━━━━━━━

pub struct Ledger;

impl Ledger {
    pub fn append(dir: &Path, entry: &Value) {
        let path = dir.join("usage.jsonl");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{entry}");
        }
    }

    /// Сводка: по каждому ключу — запросов и токенов.
    pub fn summary(dir: &Path) -> Value {
        let path = dir.join("usage.jsonl");
        let mut per: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
                let key = v["key"].as_str().unwrap_or("anonymous").to_string();
                let e = per.entry(key).or_default();
                e.0 += 1;
                e.1 += v["tokens"].as_u64().unwrap_or(0);
            }
        }
        json!({
            "entries": per.iter().map(|(k, (req, tok))| json!({
                "key": k, "requests": req, "tokens": tok,
            })).collect::<Vec<_>>(),
        })
    }
}

// ━━━━━━━━━━ фабрика провайдеров ━━━━━━━━━━

pub fn build_factory(ctx: &ServeCtx) -> Result<ProviderFactory, String> {
    build_factory_for(ctx, None)
}

/// Фабрика провайдера: спецификация бота переопределяет серверную.
pub fn build_factory_for(ctx: &ServeCtx, bot_spec: Option<&str>) -> Result<ProviderFactory, String> {
    let ks = KeyStore { path: ctx.keystore.clone() };
    let spec = if let Some(spec) = bot_spec {
        spec.to_string()
    } else if let Some(spec) = &ctx.provider_spec {
        spec.clone()
    } else if ctx.keystore.is_some() {
        // Нет явной спеки: используем первый доступный облачный провайдер.
        if ks.get("OPENAI_API_KEY").is_some() {
            "openai://gpt-4o-mini".to_string()
        } else if ks.get("ANTHROPIC_API_KEY").is_some() {
            "anthropic://claude-sonnet-4-5".to_string()
        } else {
            return Err("нет провайдера: укажите --provider или выполните sint login".into());
        }
    } else {
        "mock://demo".to_string()
    };
    let provider = sint_llm::provider_from_spec_keystore(&spec, &ks)
        .map_err(|e| format!("провайдер «{spec}»: {e}"))?;
    Ok(Arc::new(move || {
        // Фабрика пересобирает провайдера по спеке; для локальных серверов —
        // это дешёвый spawn, для облака — новый HTTP-контекст.
        let _ = &provider;
        match sint_llm::provider_from_spec_keystore(&spec, &ks) {
            Ok(p) => p,
            Err(_) => Box::new(sint_llm::MockProvider::script(sint_llm::MockProvider::demo()))
                as Box<dyn Provider>,
        }
    }))
}

// ━━━━━━━━━━ маршруты /api/v1 ━━━━━━━━━━

pub struct V1Response {
    pub status: u16,
    pub body: Vec<u8>,
}

fn ok(v: Value) -> V1Response {
    V1Response { status: 200, body: v.to_string().into_bytes() }
}
fn err(status: u16, msg: &str) -> V1Response {
    V1Response { status, body: json!({"error": msg}).to_string().into_bytes() }
}

/// Обработать запрос /api/v1/*. `stream` — сокет для чата (NDJSON-стриминг);
/// если чат выполнен, возвращается None (ответ уже ушел в сокет).
pub fn handle(
    ctx: &ServeCtx,
    method: &str,
    path_full: &str,
    body: &Value,
    auth: Option<&str>,
    stream: &mut TcpStream,
) -> Option<V1Response> {
    let keys = ctx.keys_file.as_ref().map(|p| ApiKeys::load(p));
    let (path, query) = match path_full.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path_full, ""),
    };
    let query_param = |key: &str| -> Option<String> {
        query.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == key).then(|| percent_decode(v))
        })
    };

    // Авторизация: если keys_file задан — только с валидным Bearer.
    let mut auth_key: Option<ApiKey> = None;
    if let Some(ks) = &keys {
        let token = auth
            .and_then(|a| a.strip_prefix("Bearer "))
            .map(str::trim);
        match token.and_then(|t| ks.verify(t)) {
            Some(k) => auth_key = Some(k),
            None => return Some(err(401, "нужен валидный Bearer-ключ (sint api keys add)")),
        }
    }

    match (method, path.trim_start_matches("/api/v1")) {
        ("GET", "/status") => Some(ok(json!({
            "proto": "sint-api/v1",
            "version": env!("CARGO_PKG_VERSION"),
            "workspace": ctx.workspace.as_ref().map(|w| w.display().to_string()),
            "provider": ctx.provider_spec,
            "auth": keys.is_some(),
            "bots": ctx.workspace.as_ref().map(|w| bots::load(w).len()).unwrap_or(0),
        }))),

        // ━━ боты: профили агентов ━━
        ("GET", "/bots") => {
            let Some(ws) = ctx.workspace.clone() else {
                return Some(err(400, "боты выключены: нужен --workspace"));
            };
            let list = bots::load(&ws);
            Some(ok(json!({
                "bots": list.iter().map(|b| b.to_json()).collect::<Vec<_>>(),
            })))
        }
        ("POST", "/bots") => {
            let Some(ws) = ctx.workspace.clone() else {
                return Some(err(400, "боты выключены: нужен --workspace"));
            };
            let name = body["name"].as_str().unwrap_or_default().trim().to_string();
            if name.is_empty() || name.len() > 48 {
                return Some(err(400, "нужно непустое name (до 48 символов)"));
            }
            let b = Bot {
                name: name.clone(),
                system: body["system"].as_str().unwrap_or_default().to_string(),
                provider: body["provider"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
                skills: body["skills"].as_array().map(|a| {
                    a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()
                }).unwrap_or_default(),
                max_turns: body["max_turns"].as_u64().unwrap_or(24).clamp(1, 96) as u32,
                budget_tokens: body["budget_tokens"].as_u64().unwrap_or(0),
                color: body["color"].as_str()
                    .filter(|c| c.starts_with('#') && c.len() == 7)
                    .unwrap_or("#58a6ff")
                    .to_string(),
                created: now(),
            };
            if let Err(e) = bots::upsert(&ws, b.clone()) {
                return Some(err(500, &e));
            }
            Some(ok(json!({"ok": true, "bot": b.to_json()})))
        }
        ("DELETE", "/bots") => {
            let Some(ws) = ctx.workspace.clone() else {
                return Some(err(400, "боты выключены"));
            };
            let name = query_param("name").unwrap_or_default();
            match bots::delete(&ws, &name) {
                Ok(true) => Some(ok(json!({"ok": true, "deleted": name}))),
                Ok(false) => Some(err(404, "бот не найден")),
                Err(e) => Some(err(500, &e)),
            }
        }

        // ━━ чат со стримингом ━━
        ("POST", "/chat") => {
            let Some(ws) = ctx.workspace.clone() else {
                return Some(err(400, "чат выключен: запустите serve с --workspace и --provider"));
            };
            // Квота подписки.
            if let Some(k) = &auth_key {
                if k.tokens_used >= k.tokens_limit {
                    Ledger::append(
                        &ctx.sessions.parent().unwrap_or(Path::new(".")),
                        &json!({"ts": now(), "key": mask(&k.key), "endpoint": "chat", "tokens": 0, "ok": false}),
                    );
                    return Some(err(
                        402,
                        &format!(
                            "лимит плана «{}» исчерпан ({} токенов)",
                            k.plan, k.tokens_limit
                        ),
                    ));
                }
            }
            let task = body["task"].as_str().unwrap_or_default().to_string();
            if task.is_empty() {
                return Some(err(400, "нужно поле task"));
            }
            // Профиль бота: системный промпт, провайдер, навыки, лимиты.
            let bot = body["bot"]
                .as_str()
                .filter(|n| !n.is_empty())
                .and_then(|name| bots::find(&ws, name));
            if body["bot"].as_str().filter(|n| !n.is_empty()).is_some() && bot.is_none() {
                return Some(err(404, "бот не найден — создайте его в панели «Боты»"));
            }
            let factory = match build_factory_for(ctx, bot.as_ref().and_then(|b| b.provider.as_deref())) {
                Ok(f) => f,
                Err(e) => return Some(err(400, &e)),
            };
            let mut cfg = AgentConfig::new(ws);
            if let Some(b) = &bot {
                if !b.system.trim().is_empty() {
                    cfg.system = b.system.clone();
                }
                cfg.max_turns = b.max_turns;
                // Allowlist навыков: временный каталог-«вид» не создаём —
                // фильтр через отключение не делаем; вместо этого бот получает
                // промпт-ограничение и список разрешённых навыков.
                if !b.skills.is_empty() {
                    cfg.system = format!(
                        "{}\n\nРазрешённые навыки: {}.",
                        cfg.system,
                        b.skills.join(", ")
                    );
                }
            }
            let session_id = body["session"].as_str().map(str::to_string);
            let agent = match &session_id {
                Some(id) => Agent::resume(cfg.clone(), factory, sint_agent::standard_registry(), None, id),
                None => Agent::new(cfg.clone(), factory, sint_agent::standard_registry(), None),
            };
            let mut agent = match agent {
                Ok(a) => a,
                Err(e) => return Some(err(400, &format!("агент: {e}"))),
            };
            let tokens_before = agent.session().tokens;
            // NDJSON-стриминг событий прямо в сокет.
            let _ = writeln!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.flush();
            let outcome = agent.run(&task, &mut |e| {
                let line = match &e {
                    AgentEvent::TurnStart(t) => json!({"t": "turn", "n": t}),
                    AgentEvent::Delta(text) => json!({"t": "delta", "text": text}),
                    AgentEvent::ToolCall { name, arguments } => {
                        json!({"t": "tool_call", "name": name, "arguments": arguments})
                    }
                    AgentEvent::ToolResult { name, ok, output } => {
                        json!({"t": "tool_result", "name": name, "ok": ok, "output": output})
                    }
                    AgentEvent::SkillMatched { name, injected_tokens } => {
                        json!({"t": "skill", "name": name, "injected_tokens": injected_tokens})
                    }
                    AgentEvent::ApprovalRequested { name, arguments } => {
                        json!({"t": "approval", "name": name, "arguments": arguments})
                    }
                    AgentEvent::Final(text) => json!({"t": "assistant_final", "text": text}),
                };
                let _ = writeln!(stream, "{line}");
                let _ = stream.flush();
            });
            match outcome {
                Ok(o) => {
                    let delta = o.tokens.saturating_sub(tokens_before);
                    if let Some(k) = &auth_key {
                        consume(ctx, &k.key, delta);
                    }
                    Ledger::append(
                        &ctx.sessions.parent().unwrap_or(Path::new(".")),
                        &json!({"ts": now(), "key": auth_key.as_ref().map(|k| mask(&k.key)).unwrap_or_else(|| "local".into()), "endpoint": "chat", "tokens": delta, "ok": o.done}),
                    );
                    let budget_hit = bot.as_ref().map_or(false, |b| {
                        b.budget_tokens > 0 && o.tokens > b.budget_tokens
                    });
                    let _ = writeln!(stream, "{}", json!({
                        "t": "final", "done": o.done, "session": o.session_id,
                        "turns": o.turns, "tokens": o.tokens, "skill": o.skill,
                        "bot": bot.as_ref().map(|b| b.name.clone()),
                        "budget_hit": budget_hit,
                        "final": o.final_text,
                        "oracle": o.oracle.as_ref().map(|x| json!({"pass": x.pass})),
                    }));
                    let _ = stream.flush();
                    None // ответ полностью ушел в стрим
                }
                Err(e) => {
                    let _ = writeln!(stream, "{}", json!({"t": "error", "error": e.to_string()}));
                    let _ = stream.flush();
                    None
                }
            }
        }

        // ━━ сессии ━━
        ("GET", "/sessions") => Some(ok(json!({"sessions": sint_agent::list_sessions(&ctx.sessions)}))),
        ("GET", "/sessions/get") => {
            let id = query_param("id").unwrap_or_default();
            match sint_agent::read_session(&ctx.sessions, &id) {
                Some(evs) => Some(ok(json!({"events": evs}))),
                None => Some(err(404, "сессия не найдена")),
            }
        }
        ("DELETE", "/sessions") => {
            let id = query_param("id").unwrap_or_default();
            // защита от path traversal: только имя файла без пути
            if id.is_empty() || id.contains('/') || id.contains("..") {
                return Some(err(400, "плохой id сессии"));
            }
            match std::fs::remove_file(ctx.sessions.join(format!("{id}.jsonl"))) {
                Ok(()) => Some(ok(json!({"ok": true, "deleted": id}))),
                Err(_) => Some(err(404, "сессия не найдена")),
            }
        }

        // ━━ навыки ━━
        ("GET", "/skills") => {
            let dir = skills_dir(ctx);
            let (skills, issues) = skills_load(&dir);
            Some(ok(json!({
                "skills": skills.iter().map(|s| json!({
                    "name": s.name, "description": s.description,
                    "triggers": s.triggers, "tools": s.tools,
                    "version": s.version, "enabled": s.enabled,
                    "uses": s.stats.uses, "ok": s.stats.ok, "fail": s.stats.fail,
                })).collect::<Vec<_>>(),
                "issues": issues,
            })))
        }
        ("POST", "/skills") => {
            let dir = skills_dir(ctx);
            let name = body["name"].as_str().unwrap_or_default();
            if name.is_empty() {
                return Some(err(400, "нужно поле name"));
            }
            match skill_set_enabled(&dir, name, body["enabled"].as_bool().unwrap_or(true)) {
                Ok(()) => Some(ok(json!({"ok": true, "name": name}))),
                Err(e) => Some(err(400, &e)),
            }
        }
        ("GET", "/skills/router") => {
            // Прогон роутера по пробной фразе (?prompt=...): видно, что
            // активируется и сколько токенов инъецируется.
            let prompt = query_param("prompt").unwrap_or_default();
            let dir = skills_dir(ctx);
            let r = SkillsRouter::load(&dir);
            match r.match_prompt(&prompt) {
                Some(m) => Some(ok(json!({
                    "matched": true, "name": m.skill.name, "score": m.score,
                    "hits": m.hits, "injected_tokens": m.injected_tokens(),
                }))),
                None => Some(ok(json!({"matched": false, "injected_tokens": 0}))),
            }
        }

        // ━━ SXP ━━
        ("GET", "/sxp") => {
            let Some(dir) = &ctx.sxp_dir_of() else {
                return Some(err(400, "SXP выключен"));
            };
            let enabled: Vec<Value> = sint_sxp::Registry::enabled_servers(dir)
                .into_iter()
                .map(|(n, c)| json!({"name": n, "cmd": c}))
                .collect();
            let reg = sint_sxp::Registry::load(dir);
            Some(ok(json!({
                "enabled": enabled,
                "servers": reg.servers.iter().map(|(n, s)| json!({
                    "name": n, "fingerprint": s.fingerprint,
                    "tools": s.tools.iter().map(|t| json!({"name": t.name, "summary": t.summary})).collect::<Vec<_>>(),
                    "cached_schemas": s.schemas.len(),
                })).collect::<Vec<_>>(),
            })))
        }
        ("POST", "/sxp") => {
            let Some(dir) = &ctx.sxp_dir_of() else {
                return Some(err(400, "SXP выключен"));
            };
            let name = body["name"].as_str().unwrap_or_default();
            if name.is_empty() {
                return Some(err(400, "нужно поле name"));
            }
            if body["enable"].as_bool() == Some(false) {
                let _ = sint_sxp::Registry::disable(dir, name);
                return Some(ok(json!({"ok": true, "enabled": false})));
            }
            let cmd = body["cmd"].as_str().unwrap_or_default();
            if cmd.is_empty() {
                return Some(err(400, "нужно поле cmd (команда запуска SXP-сервера)"));
            }
            let mut reg = sint_sxp::Registry::load(dir);
            match reg.connect(name, cmd) {
                Ok(tools) => match sint_sxp::Registry::enable(dir, name, cmd) {
                    Ok(()) => Some(ok(json!({
                        "ok": true, "name": name, "tools": tools.iter().map(|t| json!({
                            "name": t.name, "summary": t.summary,
                        })).collect::<Vec<_>>(),
                    }))),
                    Err(e) => Some(err(500, &e)),
                },
                Err(e) => Some(err(400, &e)),
            }
        }

        // ━━ расход ━━
        ("GET", "/usage") => Some(ok(Ledger::summary(&ctx.sessions.parent().unwrap_or(Path::new("."))))),
        ("GET", "/keys") => {
            let Some(kf) = &ctx.keys_file else {
                return Some(err(400, "авторизация выключена"));
            };
            let ks = ApiKeys::load(kf);
            Some(ok(json!({"keys": ks.keys.iter().map(|k| json!({
                "key": mask(&k.key), "plan": k.plan,
                "tokens_limit": k.tokens_limit, "tokens_used": k.tokens_used,
            })).collect::<Vec<_>>()})))
        }
        _ => Some(err(404, "нет такого маршрута /api/v1")),
    }
}

/// Минимальный percent-decode для query-параметров (UTF-8, без зависимостей).
fn percent_decode(v: &str) -> String {
    let bytes = v.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 < bytes.len() {
                    let hi = (bytes[i + 1] as char).to_digit(16);
                    let lo = (bytes[i + 2] as char).to_digit(16);
                    if let (Some(h), Some(l)) = (hi, lo) {
                        out.push(((h << 4) | l) as u8);
                        i += 3;
                        continue;
                    }
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn consume(ctx: &ServeCtx, key: &str, delta: u64) {
    let Some(kf) = &ctx.keys_file else { return };
    let mut ks = ApiKeys::load(kf);
    if let Some(k) = ks.keys.iter_mut().find(|k| k.key == key) {
        k.tokens_used += delta;
    }
    let _ = ks.save(kf);
}

fn mask(key: &str) -> String {
    let n = key.chars().count();
    if n <= 8 {
        "*".repeat(n)
    } else {
        let head: String = key.chars().take(6).collect();
        format!("{head}…{}", "*".repeat(4))
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn skills_dir(ctx: &ServeCtx) -> PathBuf {
    ctx.workspace
        .as_ref()
        .map(|w| w.join(".sint").join("skills"))
        .unwrap_or_else(|| PathBuf::from(".sint/skills"))
}

impl ServeCtx {
    fn sxp_dir_of(&self) -> Option<PathBuf> {
        self.workspace
            .as_ref()
            .map(|w| w.join(".sint").join("sxp"))
    }
}
