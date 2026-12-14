//! API v1 SINT-OS: полноценный программный доступ — чат со стримингом,
//! навыки, SXP, расход токенов. Авторизация Bearer-ключами, тарифные планы
//! с лимитами токенов, журнал расхода (ledger).
//!
//! Модель подписок: `keys.json` = [{key, plan, tokens_limit, tokens_used}].
//! free — 50k токенов, pro — 1M. Каждый запрос чата списывает фактический
//! расход дельты сессии и пишет запись в `usage.jsonl`. Без `keys.json`
//! сервер работает в локальном режиме без авторизации (inspector-стиль).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::bots::{self, Bot};
use sint_agent::{Agent, AgentConfig, AgentEvent, ProviderFactory};
use sint_llm::{KeyStore, Provider};
use sint_memory::{
    load_dir as memory_load, remove as memory_remove, save as memory_save, search as memory_search,
    Memory as MemoryEntry, KINDS as MEMORY_KINDS,
};
use sint_skills::{
    doctor as skills_doctor, lint_skill as skills_lint, load_dir as skills_load,
    remove as skills_remove, sanitize_name as skills_sanitize, save as skills_save,
    set_enabled as skill_set_enabled, Router as SkillsRouter,
};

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
    /// Токен-бюджет контекста для чата (0 — умолчание агента 100k).
    pub budget: u64,
}

// ━━━━━━━━━━ API-ключи и тарифы ━━━━━━━━━━

#[derive(Clone, Debug)]
pub struct ApiKey {
    /// Стабильный не-секретный id (12 hex из blake3 ключа): GUI видит только
    /// маску, а менять план/отзывать по маске нельзя — управляются по id.
    /// Полный ключ владельцем тоже принимается (CLI-совместимость).
    pub id: String,
    pub key: String,
    pub plan: String,
    pub tokens_limit: u64,
    pub tokens_used: u64,
}

/// id = первые 12 hex blake3(полный ключ): не секрет, восстановить ключ нельзя.
fn key_id(key: &str) -> String {
    let h = blake3::hash(key.as_bytes()).to_hex();
    h.to_string()[..12].to_string()
}

pub const PLAN_LIMITS: &[(&str, u64)] =
    &[("free", 50_000), ("pro", 1_000_000), ("team", 10_000_000)];

pub fn plan_limit(plan: &str) -> u64 {
    PLAN_LIMITS
        .iter()
        .find(|(p, _)| *p == plan)
        .map(|(_, l)| *l)
        .unwrap_or(50_000)
}

/// Файл подписок для АВТОРИЗАЦИИ: явный `--keys` приоритетен; иначе
/// автопуть `workspace/.sint/api-keys.json` — но только если он уже
/// существует. Первый ключ, созданный через GUI, включает авторизацию
/// со следующего запроса (режим подписок).
fn keys_file_effective(ctx: &ServeCtx) -> Option<PathBuf> {
    if let Some(p) = &ctx.keys_file {
        return Some(p.clone());
    }
    let ws = ctx.workspace.as_ref()?;
    let p = ws.join(".sint").join("api-keys.json");
    p.exists().then_some(p)
}

/// Файл подписок для МЕНЕДЖМЕНТА (создать/отозвать): как effective,
/// но автопуть возвращается даже если файла ещё нет (нужен workspace).
fn keys_file_manage(ctx: &ServeCtx) -> Option<PathBuf> {
    if let Some(p) = &ctx.keys_file {
        return Some(p.clone());
    }
    ctx.workspace
        .as_ref()
        .map(|ws| ws.join(".sint").join("api-keys.json"))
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
            let key = k["key"].as_str().unwrap_or_default().to_string();
            out.keys.push(ApiKey {
                id: k["id"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| key_id(&key)),
                key,
                plan: plan.clone(),
                tokens_limit: k["tokens_limit"]
                    .as_u64()
                    .unwrap_or_else(|| plan_limit(&plan)),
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
            "id": k.id, "key": k.key, "plan": k.plan,
            "tokens_limit": k.tokens_limit, "tokens_used": k.tokens_used,
        })).collect::<Vec<_>>()});
        std::fs::write(path, v.to_string()).map_err(|e| e.to_string())
    }

    pub fn create(path: &Path, plan: &str) -> Result<ApiKey, String> {
        let mut ks = Self::load(path);
        let mut raw = format!(
            "sk-sint-{:x}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64
        );
        raw.truncate(38);
        let k = ApiKey {
            id: key_id(&raw),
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
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "{entry}");
        }
    }

    /// Сводка: по каждому ключу — запросов и токенов.
    pub fn summary(dir: &Path) -> Value {
        let path = dir.join("usage.jsonl");
        let mut per: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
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

/// Каталог по умолчанию для desktop-запуска (.exe из «Пуска»: cwd —
/// случайный, поэтому дефолт живёт в домашнем каталоге пользователя).
pub fn default_workspace_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    home.join(".sint-os").join("workspace")
}

/// Провайдер первого запуска desktop: явный `--provider`/`--mock` приоритетен;
/// если ни одного бэкенда нет (ключи/подключения пусты) — детерминированный
/// mock, чтобы рабочий стол был полезен сразу, а реальную модель подключали
/// в GUI «Подключения»/«Настройки». Есть хоть один бэкенд — None (авто-выбор).
pub fn first_run_provider(
    workspace: &Path,
    explicit: Option<String>,
    mock: bool,
) -> Option<String> {
    if mock {
        return Some("mock://demo".into());
    }
    if let Some(spec) = explicit {
        return Some(spec);
    }
    let ks = KeyStore {
        path: Some(workspace.join(".sint").join("keys.env")),
    };
    for k in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "CLAUDE_OAUTH_TOKEN",
        "CHATGPT_ACCESS_TOKEN",
        "GEMINI_API_KEY",
    ] {
        if ks.get(k).is_some() {
            return None;
        }
    }
    Some("mock://demo".into())
}

/// Кеш листингов моделей: спека → (секунда записи, модели). TTL 300 с
/// проверяется в маршруте; общий на жизнь сервера.
static MODELS_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, (u64, Vec<String>)>>,
> = std::sync::OnceLock::new();

/// Кеш usage-окон подписки (TTL 60с; Pi опрашивает раз в 2 мин).
static USAGE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, (u64, serde_json::Value)>>,
> = std::sync::OnceLock::new();

pub fn build_factory(ctx: &ServeCtx) -> Result<ProviderFactory, String> {
    build_factory_for(ctx, None)
}

/// Фабрика провайдера: спецификация бота переопределяет серверную.
/// Единая auto-цепочка «первый доступный бэкенд по ключам keystore».
/// Одна точка правды для /provider (display) и build_factory_for
/// (рантайм чата): раньше это были две копии, и zen/google доехали
/// только в display-версию (v1.5.3) — GUI показывал chat_ready:true,
/// а чат с ключом OpenCode/Google отвечал «нет провайдера».
pub fn auto_spec(ks: &KeyStore) -> &'static str {
    let has = |name: &str| ks.get(name).map(|s| !s.trim().is_empty()).unwrap_or(false);
    if has("OPENAI_API_KEY") {
        "openai://gpt-4o-mini"
    } else if has("ANTHROPIC_API_KEY") {
        "anthropic://claude-sonnet-4-5"
    } else if has("CLAUDE_OAUTH_TOKEN") {
        "claude://claude-sonnet-4-5"
    } else if has("CHATGPT_ACCESS_TOKEN") {
        "codex://gpt-5-codex"
    } else if has("GEMINI_API_KEY") {
        "gemini://gemini-2.5-pro"
    } else if has("OPENCODE_API_KEY") {
        "zen://gpt-5.3-codex"
    } else if has("GOOGLE_OAUTH_ACCESS_TOKEN") {
        "google://gemini-2.5-pro"
    } else {
        "mock://demo"
    }
}

pub fn build_factory_for(
    ctx: &ServeCtx,
    bot_spec: Option<&str>,
) -> Result<ProviderFactory, String> {
    let ks = KeyStore {
        path: ctx.keystore.clone(),
    };
    // Override из GUI (.sint/provider.txt) приоритетнее серверной спеки.
    let gui_override: Option<String> = ctx.workspace.as_ref().and_then(|ws| {
        std::fs::read_to_string(ws.join(".sint").join("provider.txt"))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    });
    let spec = if let Some(spec) = bot_spec {
        spec.to_string()
    } else if let Some(spec) = &gui_override {
        spec.clone()
    } else if let Some(spec) = &ctx.provider_spec {
        spec.clone()
    } else if ctx.keystore.is_some() {
        // Нет явной спеки: та же единая auto-цепочка, что и в /provider
        // (см. auto_spec — до v1.5.5 здесь была урезанная копия без
        // zen/google, и чат не видел вставленный ключ OpenCode).
        let s = auto_spec(&ks);
        if s == "mock://demo" {
            return Err(
                "нет провайдера: подключите подписку в окне «Подключения» GUI \
                        или задайте модель и ключ в «Настройках»"
                    .into(),
            );
        }
        s.to_string()
    } else {
        "mock://demo".to_string()
    };
    // Валидация спеки сразу (не ждать первого чата): ключ на месте?
    if spec.starts_with("codex://") {
        if ks.get("CHATGPT_ACCESS_TOKEN").is_none() {
            return Err("codex://: нет CHATGPT_ACCESS_TOKEN — подключите учётку ChatGPT в окне «Подключения»".into());
        }
    } else {
        sint_llm::provider_from_spec_keystore(&spec, &ks)
            .map_err(|e| format!("провайдер «{spec}»: {e}"))?;
    }
    Ok(Arc::new(move || {
        // Фабрика пересобирает провайдера по спеке на каждый запрос — ключи
        // могли обновиться (авто-refresh подписки пишет access-токен в keys.env).
        codex_or_spec_provider(&spec, &ks)
    }))
}

/// Провайдер по спеке; для codex:// — напрямую, чтобы передать keystore
/// (авто-refresh перезаписывает access-токен в keys.env).
fn codex_or_spec_provider(spec: &str, ks: &KeyStore) -> Box<dyn Provider> {
    if spec.starts_with("codex://") {
        if let Some(ks_path) = ks.path.clone() {
            let (_, rest) = spec.split_once("://").unwrap_or(("", ""));
            let (model, base) = match rest.split_once('@') {
                Some((m, b)) => (m.to_string(), Some(b.to_string())),
                None => (rest.to_string(), None),
            };
            if let Some(access) = ks.get("CHATGPT_ACCESS_TOKEN") {
                let mut p = sint_llm::codex::CodexProvider::new(
                    base.unwrap_or_else(|| sint_llm::codex::CODEX_BASE.into()),
                    access,
                    ks.get("CHATGPT_ACCOUNT_ID"),
                    model,
                );
                p.with_refresh(ks.get("CHATGPT_REFRESH_TOKEN"), Some(ks_path));
                return Box::new(p);
            }
        }
    }
    match sint_llm::provider_from_spec_keystore(spec, ks) {
        Ok(p) => p,
        Err(_) => Box::new(sint_llm::MockProvider::script(
            sint_llm::MockProvider::demo(),
        )) as Box<dyn Provider>,
    }
}

// ━━━━━━━━━━ маршруты /api/v1 ━━━━━━━━━━

pub struct V1Response {
    pub status: u16,
    pub body: Vec<u8>,
}

fn ok(v: Value) -> V1Response {
    V1Response {
        status: 200,
        body: v.to_string().into_bytes(),
    }
}
fn err(status: u16, msg: &str) -> V1Response {
    V1Response {
        status,
        body: json!({"error": msg}).to_string().into_bytes(),
    }
}

/// Ответ подключения: метаданные + человекочитаемый срок действия.
fn conn_resp(c: crate::connections::Connection) -> Value {
    let mut cv = c.to_json();
    cv["expiry"] = json!(crate::connections::expiry_note(c.expires_at));
    json!({"ok": true, "connection": cv})
}

/// Обработать запрос /api/v1/*. `stream` — сокет для чата (NDJSON-стриминг);
/// если чат выполнен, возвращается None (ответ уже ушел в сокет).
/// Дженерик по Write — вместо TcpStream тесты подставляют заглушку.
/// Отмена прогона чата. GUI-■ и закрытие вкладки рвут TCP; `watch_tcp`
/// замечает EOF (peek с тайм-аутом) и ставит флаг — агент завершается на
/// ближайшей границе хода/тул-колла без расхода токенов дальше.
#[derive(Clone)]
pub struct CancelHandle {
    pub flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CancelHandle {
    pub fn new() -> Self {
        Self {
            flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Для тестов и не-сокетных стримов: отмена не срабатывает никогда.
    pub fn disabled() -> Self {
        Self::new()
    }

    /// Следить за EOF сокета. set_read_timeout(300ms) на клоне-дескрипторе
    /// меняет SO_RCVTIMEO всего сокета, но соединение одноразовое, а тело
    /// запроса уже прочитано — чтений больше не будет, записи не затронуты.
    ///
    /// `stop` — сигнал завершения прогона: получив его (или потеряв
    /// отправителя), поток дропает клон сокета, и клиент видит EOF.
    /// Без этого клон держал бы соединение открытым после ответа.
    pub fn watch_tcp(&self, probe: std::net::TcpStream, stop: std::sync::mpsc::Receiver<()>) {
        let flag = self.flag.clone();
        let _ = probe.set_read_timeout(Some(std::time::Duration::from_millis(300)));
        std::thread::spawn(move || {
            let mut buf = [0u8; 1];
            use std::sync::mpsc::RecvTimeoutError as R;
            // ~8 часов максимума; живёт, пока открыто соединение чата
            for _ in 0..48_000 {
                match probe.peek(&mut buf) {
                    Ok(0) => {
                        flag.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        use std::io::ErrorKind as K;
                        if !matches!(e.kind(), K::WouldBlock | K::TimedOut) {
                            // соединение разорвано — тоже отмена
                            flag.store(true, std::sync::atomic::Ordering::Relaxed);
                            break;
                        }
                    }
                }
                match stop.recv_timeout(std::time::Duration::from_millis(300)) {
                    Ok(()) | Err(R::Disconnected) => break,
                    Err(R::Timeout) => {}
                }
            }
            drop(probe); // fd закрыт — клиент видит конец потока
        });
    }
}

pub fn handle<W: std::io::Write>(
    ctx: &ServeCtx,
    method: &str,
    path_full: &str,
    body: &Value,
    auth: Option<&str>,
    stream: &mut W,
    cancel: &CancelHandle,
) -> Option<V1Response> {
    // Авторизация активна, если есть файл ключей И в нём хотя бы один ключ:
    // пустой файл (всё отозвано) возвращает сервер в локальный режим.
    let keys = keys_file_effective(ctx)
        .map(|p| ApiKeys::load(&p))
        .filter(|ks| !ks.keys.is_empty());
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
        let token = auth.and_then(|a| a.strip_prefix("Bearer ")).map(str::trim);
        match token.and_then(|t| ks.verify(t)) {
            Some(k) => auth_key = Some(k),
            None => return Some(err(401, "нужен валидный Bearer-ключ: создайте его в GUI («⚙ Настройки → Ключи») или через sint login")),
        }
    }

    match (method, path.trim_start_matches("/api/v1")) {
        ("GET", "/status") => {
            let kf_eff = keys_file_effective(ctx);
            Some(ok(json!({
                "proto": "sint-api/v1",
                "version": env!("CARGO_PKG_VERSION"),
                "workspace": ctx.workspace.as_ref().map(|w| w.display().to_string()),
                "provider": ctx.provider_spec,
                "auth": kf_eff.is_some(),
                "bots": ctx.workspace.as_ref().map(|w| bots::load(w).len()).unwrap_or(0),
                "features": {
                    "chat": ctx.workspace.is_some(),
                    "bots": ctx.workspace.is_some(),
                    "skills": ctx.workspace.is_some(),
                    "sxp": ctx.workspace.is_some(),
                },
                "keys_file": kf_eff.as_ref().map(|p| p.display().to_string()),
            })))
        }

        // ━━ провайдер: модель + ключи прямо из GUI ━━
        ("GET", "/provider") => Some(ok(provider_status(ctx))),
        ("POST", "/provider") => {
            let Some(ws) = ctx.workspace.clone() else {
                return Some(err(400, "провайдер живёт в workspace: нужен --workspace"));
            };
            let sint = ws.join(".sint");
            // Ключи провайдера: пишем в .sint/keys.env (права 600, KeyStore).
            if let Some(map) = body["set_keys"].as_object() {
                let ks = KeyStore {
                    path: Some(sint.join("keys.env")),
                };
                for (name, v) in map {
                    let val = v.as_str().unwrap_or_default().trim().to_string();
                    if val.is_empty() {
                        continue;
                    }
                    let valid_name = !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                    if !valid_name {
                        return Some(err(
                            400,
                            "имя переменной ключа: ЗАГЛАВНЫЕ_БУКВЫ, цифры и «_»",
                        ));
                    }
                    if let Err(e) = ks.set(name, &val) {
                        return Some(err(500, &format!("запись {name} в keys.env: {e}")));
                    }
                }
            }
            // Спека модели: пишем в .sint/provider.txt; пустая строка — убрать.
            if body
                .as_object()
                .map(|o| o.contains_key("spec"))
                .unwrap_or(false)
            {
                let spec = body["spec"].as_str().map(str::trim).unwrap_or_default();
                let spec_path = sint.join("provider.txt");
                if spec.is_empty() {
                    let _ = std::fs::remove_file(&spec_path);
                } else if !spec.contains("://") {
                    return Some(err(
                        400,
                        "спека провайдера: mock://demo · openai://модель · anthropic://модель · local://модель@http://…",
                    ));
                } else {
                    let _ = std::fs::create_dir_all(&sint);
                    if let Err(e) = std::fs::write(&spec_path, spec) {
                        return Some(err(500, &format!("запись provider.txt: {e}")));
                    }
                }
            }
            Some(ok(provider_status(ctx)))
        }

        // ━━ авто-модели по спеке (как в Hermes; кеш 5 минут) ━━
        ("GET", "/models") => {
            let spec = query_param("spec").unwrap_or_default();
            if spec.is_empty() {
                return Some(err(
                    400,
                    "нужен ?spec=… (openai|anthropic|claude|codex|gemini|google|zen|local|mock)",
                ));
            }
            let ks = KeyStore {
                path: ctx.keystore.clone(),
            };
            let now = now();
            let cache = MODELS_CACHE.get_or_init(Default::default);
            let mut c = cache.lock().unwrap();
            if let Some((t, v)) = c.get(&spec) {
                if now.saturating_sub(*t) < 300 {
                    return Some(ok(json!({"spec": spec, "models": v, "cached": true})));
                }
            }
            match sint_llm::models::list_models(&spec, &|n| ks.get(n)) {
                Ok(models) => {
                    c.insert(spec.clone(), (now, models.clone()));
                    Some(ok(json!({"spec": spec, "models": models, "cached": false})))
                }
                Err(e) => Some(err(400, &format!("модели «{spec}»: {e}"))),
            }
        }

        // ━━ расход подписки OpenCode Go: окна 5h/неделя/месяц (как в pi-subs-usage).
        // Путь /usage занят учётом токенов сессий — квоты живут в /quota ━━
        ("GET", "/quota") => {
            let service = query_param("service").unwrap_or_default();
            if service != "opencode" {
                return Some(err(
                    400,
                    "пока только service=opencode (окна Go: 5h/7d/month)",
                ));
            }
            let ks = KeyStore {
                path: ctx.keystore.clone(),
            };
            let Some(key) = ks
                .get("OPENCODE_API_KEY")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            else {
                return Some(err(
                    400,
                    "нет ключа OPENCODE_API_KEY — подключите OpenCode («⌨ Вставить токен» или импорт auth.json)",
                ));
            };
            let now = now();
            let cache = USAGE_CACHE.get_or_init(Default::default);
            let mut c = cache.lock().unwrap();
            if let Some((t, v)) = c.get("go") {
                if now.saturating_sub(*t) < 60 {
                    let mut v = v.clone();
                    v["cached"] = json!(true);
                    return Some(ok(v));
                }
            }
            match sint_llm::zen::fetch_go_usage(&key, sint_llm::models::ZEN_BASE) {
                Ok(u) => {
                    let windows: Vec<Value> = u
                        .windows
                        .iter()
                        .map(|w| {
                            json!({
                                "label": w.label,
                                "percent": w.percent,
                                "resets_at": w.resets_at,
                                "resets_in_sec": w.resets_in_sec,
                            })
                        })
                        .collect();
                    let v = json!({"service": "opencode", "windows": windows, "cached": false, "fetched": now});
                    c.insert("go".into(), (now, v.clone()));
                    Some(ok(v))
                }
                Err(e) => Some(err(502, &format!("usage opencode: {e}"))),
            }
        }

        // ━━ подключения подписок: Claude / ChatGPT / Gemini / OpenCode ━━
        ("GET", "/connections") => Some(ok(crate::connections::status(ctx))),
        ("POST", "/connections/import") => {
            let service = body["service"].as_str().unwrap_or_default();
            match crate::connections::import_from_cli(ctx, service) {
                Ok(c) => Some(ok(conn_resp(c))),
                Err(e) => Some(err(400, &e)),
            }
        }
        ("POST", "/connections") => {
            let service = body["service"].as_str().unwrap_or_default();
            let token = body["token"].as_str().unwrap_or_default();
            let account = body["account_id"].as_str().unwrap_or_default();
            match crate::connections::connect_manual(ctx, service, token, account) {
                Ok(c) => Some(ok(conn_resp(c))),
                Err(e) => Some(err(400, &e)),
            }
        }
        ("POST", "/connections/refresh") => {
            let id = body["id"].as_str().unwrap_or_default();
            match crate::connections::refresh(ctx, id) {
                Ok(c) => Some(ok(json!({"ok": true, "connection": c.to_json()}))),
                Err(e) => Some(err(400, &e)),
            }
        }
        ("DELETE", "/connections") => {
            let id = query_param("id").unwrap_or_default();
            match crate::connections::disconnect(ctx, &id) {
                Ok(()) => Some(ok(json!({"ok": true, "disconnected": id}))),
                Err(e) => Some(err(400, &e)),
            }
        }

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
                provider: body["provider"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                skills: body["skills"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                max_turns: body["max_turns"].as_u64().unwrap_or(24).clamp(1, 96) as u32,
                budget_tokens: body["budget_tokens"].as_u64().unwrap_or(0),
                color: body["color"]
                    .as_str()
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
                return Some(err(
                    400,
                    "чат выключен: запустите serve с --workspace и --provider",
                ));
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
            let factory =
                match build_factory_for(ctx, bot.as_ref().and_then(|b| b.provider.as_deref())) {
                    Ok(f) => f,
                    Err(e) => return Some(err(400, &e)),
                };
            let mut cfg = AgentConfig::new(ws);
            if ctx.budget > 0 {
                cfg.context_budget = ctx.budget;
            }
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
                Some(id) => Agent::resume(
                    cfg.clone(),
                    factory,
                    sint_agent::standard_registry(),
                    None,
                    id,
                ),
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
            // Реальная отмена: ■ в GUI / закрытие вкладки закрывает TCP —
            // CancelHandle (watch_tcp в handle_conn) ставит флаг, агент
            // останавливается на ближайшей границе, токены не горят.
            agent.set_cancel(cancel.flag.clone());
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
                    AgentEvent::SkillMatched {
                        name,
                        injected_tokens,
                    } => {
                        json!({"t": "skill", "name": name, "injected_tokens": injected_tokens})
                    }
                    AgentEvent::MemoryInjected {
                        count,
                        injected_tokens,
                    } => {
                        json!({"t": "memory", "count": count, "injected_tokens": injected_tokens})
                    }
                    AgentEvent::Plan { steps } => {
                        let done = steps.iter().filter(|s| s.status == "done").count();
                        json!({
                            "t": "plan",
                            "steps": steps.iter().map(|s| json!({
                                "title": s.title, "status": s.status,
                            })).collect::<Vec<_>>(),
                            "done": done,
                            "total": steps.len(),
                        })
                    }
                    AgentEvent::SubagentStart { prompt, budget } => {
                        json!({"t": "subagent_start", "prompt": prompt, "budget": budget})
                    }
                    AgentEvent::SubagentDone { done, turns, tokens } => {
                        json!({"t": "subagent_done", "done": done, "turns": turns, "tokens": tokens})
                    }
                    AgentEvent::Cache { read, write, input, ctx_used, ctx_budget } => {
                        let denom = read + write + input;
                        let share = if denom > 0 { read * 100 / denom } else { 0 };
                        json!({"t": "cache", "read": read, "write": write, "input": input, "share": share, "ctx_used": ctx_used, "ctx_budget": ctx_budget})
                    }
                    AgentEvent::CacheBust { reason } => {
                        json!({"t": "cache_bust", "reason": reason})
                    }
                    AgentEvent::Compact { before, after } => {
                        json!({"t": "compact", "before": before, "after": after, "saved": (*before).saturating_sub(*after)})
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
                    let budget_hit = bot
                        .as_ref()
                        .map_or(false, |b| b.budget_tokens > 0 && o.tokens > b.budget_tokens);
                    let _ = writeln!(
                        stream,
                        "{}",
                        json!({
                            "t": "final", "done": o.done, "session": o.session_id,
                            "turns": o.turns, "tokens": o.tokens, "skill": o.skill,
                            "bot": bot.as_ref().map(|b| b.name.clone()),
                            "budget_hit": budget_hit,
                            "final": o.final_text,
                            "oracle": o.oracle.as_ref().map(|x| json!({"pass": x.pass})),
                        })
                    );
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
        ("GET", "/sessions") => Some(ok(
            json!({"sessions": sint_agent::list_sessions(&ctx.sessions)}),
        )),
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
            let _ = sint_skills::ensure_defaults(&dir);
            let (skills, issues) = skills_load(&dir);
            Some(ok(json!({
                "skills": skills.iter().map(|s| json!({
                    "name": s.name, "description": s.description,
                    "triggers": s.triggers, "tools": s.tools,
                    "version": s.version, "enabled": s.enabled,
                    "uses": s.stats.uses, "ok": s.stats.ok, "fail": s.stats.fail,
                    "source": s.source,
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
            // Обновление контента (description/instructions/triggers) —
            // пересмотр навыка из GUI: версия растёт, статистика живёт.
            let wants_update = body.get("description").is_some()
                || body.get("instructions").is_some()
                || body.get("triggers").is_some();
            if wants_update {
                let (skills, _) = skills_load(&dir);
                let Some(mut s) = skills.into_iter().find(|s| s.name == name) else {
                    return Some(err(404, "навык не найден"));
                };
                if let Some(d) = body["description"].as_str() {
                    s.description = d.chars().take(200).collect();
                }
                if let Some(i) = body["instructions"].as_str() {
                    s.instructions = i.chars().take(16000).collect();
                }
                if let Some(t) = body["triggers"].as_array() {
                    let mut trig: Vec<String> = t
                        .iter()
                        .filter_map(|x| x.as_str())
                        .map(|x| x.trim().chars().take(40).collect::<String>())
                        .filter(|x| !x.is_empty())
                        .take(6)
                        .collect();
                    trig.sort();
                    trig.dedup();
                    s.triggers = trig;
                }
                let rejects: Vec<_> = skills_lint(&s)
                    .into_iter()
                    .filter(|i| i.starts_with("reject"))
                    .collect();
                if !rejects.is_empty() {
                    return Some(err(400, &rejects.join("; ")));
                }
                s.version += 1;
                return match skills_save(&dir, &s) {
                    Ok(_) => Some(ok(
                        json!({"ok": true, "name": s.name, "version": s.version}),
                    )),
                    Err(e) => Some(err(500, &e)),
                };
            }
            match skill_set_enabled(&dir, name, body["enabled"].as_bool().unwrap_or(true)) {
                Ok(()) => Some(ok(json!({"ok": true, "name": name}))),
                Err(e) => Some(err(400, &e)),
            }
        }
        // Удаление плохого навыка из GUI (штатные пересеются при рестарте).
        ("DELETE", "/skills") => {
            let dir = skills_dir(ctx);
            let name = query_param("name").unwrap_or_default();
            if name.is_empty() || name.contains('/') || name.contains("..") {
                return Some(err(400, "нужно поле name"));
            }
            let safe = skills_sanitize(&name);
            if skills_remove(&dir, &safe) {
                Some(ok(json!({"ok": true, "deleted": safe})))
            } else {
                Some(err(404, "навык не найден"))
            }
        }
        // Doctor: битые манифесты, коллизии триггеров, «спящие чемпионы»
        // + линт-замечания по каждому навыку (уроки без структуры и т.п.).
        ("GET", "/skills/doctor") => {
            let dir = skills_dir(ctx);
            let _ = sint_skills::ensure_defaults(&dir);
            let (skills, _) = skills_load(&dir);
            let lint: Vec<serde_json::Value> = skills
                .iter()
                .filter(|s| !skills_lint(s).is_empty())
                .map(|s| json!({"name": s.name, "issues": skills_lint(s)}))
                .collect();
            Some(ok(json!({
                "issues": skills_doctor(&dir),
                "lint": lint,
                "total": skills.len(),
            })))
        }
        ("GET", "/skills/router") => {
            // Прогон роутера по пробной фразе (?prompt=...): видно, что
            // активируется и сколько токенов инъецируется.
            let prompt = query_param("prompt").unwrap_or_default();
            let dir = skills_dir(ctx);
            let _ = sint_skills::ensure_defaults(&dir);
            let r = SkillsRouter::load(&dir);
            match r.match_prompt(&prompt) {
                Some(m) => Some(ok(json!({
                    "matched": true, "name": m.skill.name, "score": m.score,
                    "hits": m.hits, "injected_tokens": m.injected_tokens(),
                }))),
                None => Some(ok(json!({"matched": false, "injected_tokens": 0}))),
            }
        }
        ("GET", "/skills/get") => {
            // Полный навык для просмотра в GUI: метаданные + instructions —
            // компактный рецепт (SKILL.md), инъектируемый в контекст агента.
            let name = query_param("name").unwrap_or_default();
            let dir = skills_dir(ctx);
            let _ = sint_skills::ensure_defaults(&dir);
            let (skills, _) = skills_load(&dir);
            match skills.into_iter().find(|s| s.name == name) {
                Some(s) => Some(ok(json!({
                    "name": s.name, "description": s.description,
                    "triggers": s.triggers, "tags": s.tags,
                    "tools": s.tools, "version": s.version,
                    "enabled": s.enabled,
                    "uses": s.stats.uses, "ok": s.stats.ok, "fail": s.stats.fail,
                    "source": s.source,
                    "instructions": s.instructions,
                }))),
                None => Some(err(404, "навык не найден")),
            }
        }

        // ━━ память (ТЗ-2.0 §P1) ━━
        ("GET", "/memory") => {
            let dir = memory_dir(ctx);
            sint_memory::ensure_dir(&dir);
            let (mems, issues) = memory_load(&dir);
            Some(ok(json!({
                "memories": mems.iter().map(|m| json!({
                    "id": m.id, "title": m.title, "kind": m.kind,
                    "tags": m.tags, "body": m.body,
                    "created": m.created, "updated": m.updated, "hits": m.hits,
                })).collect::<Vec<_>>(),
                "kinds": MEMORY_KINDS.to_vec(),
                "issues": issues,
            })))
        }
        ("POST", "/memory") => {
            let dir = memory_dir(ctx);
            let title = body["title"].as_str().unwrap_or_default().trim();
            let mbody = body["body"].as_str().unwrap_or_default().trim();
            if title.is_empty() || mbody.is_empty() {
                return Some(err(400, "нужны title и body"));
            }
            let kind = body["kind"].as_str().unwrap_or("fact").to_string();
            let tags: Vec<String> = body["tags"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .take(8)
                        .collect()
                })
                .unwrap_or_default();
            // Обновление по id; без id — дедуп по названию (как memory_save).
            let mut entry: Option<MemoryEntry> = None;
            if let Some(id) = body["id"].as_str() {
                let (mems, _) = memory_load(&dir);
                entry = mems.into_iter().find(|m| m.id == id);
                if entry.is_none() {
                    return Some(err(404, "запись не найдена"));
                }
            } else {
                // Без id — дедуп по названию: обновляем существующую запись.
                let (mems, _) = memory_load(&dir);
                entry = mems
                    .into_iter()
                    .find(|m| m.title.eq_ignore_ascii_case(title));
            }
            let mut m =
                entry.unwrap_or_else(|| MemoryEntry::new(title, &kind, tags.clone(), mbody));
            if !m.id.is_empty() {
                m.title = title.to_string();
            }
            m.kind = kind;
            m.tags = tags;
            m.body = mbody.to_string();
            if body["id"].as_str().is_some() {
                m.updated = sint_memory::now_ts();
            }
            match memory_save(&dir, &m) {
                Ok(_) => Some(ok(json!({"ok": true, "id": m.id, "title": m.title}))),
                Err(e) => Some(err(400, &e)),
            }
        }
        ("DELETE", "/memory") => {
            let dir = memory_dir(ctx);
            let id = query_param("id").unwrap_or_default();
            if id.is_empty() || id.contains('/') || id.contains("..") {
                return Some(err(400, "нужен id записи"));
            }
            if memory_remove(&dir, &id) {
                Some(ok(json!({"ok": true, "forgotten": id})))
            } else {
                Some(err(404, "запись не найдена"))
            }
        }
        // Проба: что вспомнится на фразу (top-K со скорами).
        ("GET", "/memory/probe") => {
            let dir = memory_dir(ctx);
            let prompt = query_param("prompt").unwrap_or_default();
            let hits = memory_search(&dir, &prompt, sint_memory::MAX_INJECT);
            Some(ok(json!({
                "hits": hits.iter().map(|(m, s)| json!({
                    "id": m.id, "title": m.title, "kind": m.kind,
                    "score": (s * 10.0).round() / 10.0,
                })).collect::<Vec<_>>(),
            })))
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
        ("GET", "/usage") => Some(ok(Ledger::summary(
            &ctx.sessions.parent().unwrap_or(Path::new(".")),
        ))),
        ("GET", "/keys") => {
            let Some(kf) = keys_file_effective(ctx) else {
                return Some(err(
                    400,
                    "подписки выключены: ни одного ключа не создано (Настройки → «Создать первый ключ»)",
                ));
            };
            let ks = ApiKeys::load(&kf);
            Some(ok(json!({
                "auth": keys.is_some(),
                "source": if ctx.keys_file.is_some() { "cli" } else { "auto" },
                "file": kf.display().to_string(),
                "keys": ks.keys.iter().map(|k| json!({
                    "id": k.id, "key": mask(&k.key), "plan": k.plan,
                    "tokens_limit": k.tokens_limit, "tokens_used": k.tokens_used,
                })).collect::<Vec<_>>(),
            })))
        }
        // Создать ключ подписки. В локальном режиме (авторизация выключена)
        // доступно любому локальному клиенту — это и есть «включить подписки»;
        // при включённой авторизации нужен валидный Bearer (проверен выше).
        ("POST", "/keys") => {
            let Some(kf) = keys_file_manage(ctx) else {
                return Some(err(400, "нужен --workspace или --keys для хранения ключей"));
            };
            let plan = body["plan"].as_str().unwrap_or("free");
            if !PLAN_LIMITS.iter().any(|(p, _)| *p == plan) {
                return Some(err(400, "план: free | pro | team"));
            }
            let k = match ApiKeys::create(&kf, plan) {
                Ok(k) => k,
                Err(e) => return Some(err(500, &e)),
            };
            Some(ok(json!({
                "ok": true, "key": k.key, "plan": k.plan, "tokens_limit": k.tokens_limit,
                "note": "полный ключ показан один раз; с этим запросом подписки включены",
            })))
        }
        // Отозвать ключ: идентифицируем полным ключом (?key=sk-sint-…).
        ("DELETE", "/keys") => {
            let Some(kf) = keys_file_manage(ctx) else {
                return Some(err(400, "нужен --workspace или --keys"));
            };
            let key = query_param("key").unwrap_or_default();
            if key.is_empty() {
                return Some(err(400, "нужен ?key= — полный ключ или его id"));
            }
            let mut ks = ApiKeys::load(&kf);
            let before = ks.keys.len();
            // идентифицируем полным ключом или стабильным id (GUI знает id)
            ks.keys.retain(|k| k.key != key && k.id != key);
            if ks.keys.len() == before {
                return Some(err(404, "ключ не найден"));
            }
            if let Err(e) = ks.save(&kf) {
                return Some(err(500, &e));
            }
            Some(ok(json!({"ok": true, "revoked": mask(&key)})))
        }
        // Смена тарифа: лимит пересчитывается, расход сохраняется.
        ("POST", "/keys/plan") => {
            let Some(kf) = keys_file_manage(ctx) else {
                return Some(err(400, "нужен --workspace или --keys"));
            };
            let key = body["key"].as_str().unwrap_or_default();
            let plan = body["plan"].as_str().unwrap_or_default();
            if key.is_empty() {
                return Some(err(400, "нужно поле key"));
            }
            if !PLAN_LIMITS.iter().any(|(p, _)| *p == plan) {
                return Some(err(400, "план: free | pro | team"));
            }
            let limit = plan_limit(plan);
            let mut ks = ApiKeys::load(&kf);
            let mut found = false;
            for k in ks.keys.iter_mut() {
                if k.key == key || k.id == key {
                    k.plan = plan.to_string();
                    k.tokens_limit = limit;
                    found = true;
                    break;
                }
            }
            if !found {
                return Some(err(404, "ключ не найден"));
            }
            if let Err(e) = ks.save(&kf) {
                return Some(err(500, &e));
            }
            Some(ok(json!({"ok": true, "plan": plan, "tokens_limit": limit})))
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

/// Состояние провайдера для GET/POST /provider: эффективная спека
/// (override GUI > серверная > авто по наличию ключей), наличие ключей.
fn provider_status(ctx: &ServeCtx) -> Value {
    let keystore = ctx
        .workspace
        .as_ref()
        .map(|ws| ws.join(".sint").join("keys.env"));
    let ks = keystore.as_ref().map(|p| KeyStore {
        path: Some(p.clone()),
    });
    let has = |name: &str| ks.as_ref().map(|k| k.get(name).is_some()).unwrap_or(false);
    let override_spec: Option<String> = ctx.workspace.as_ref().and_then(|ws| {
        std::fs::read_to_string(ws.join(".sint").join("provider.txt"))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    });
    let openai = has("OPENAI_API_KEY");
    let anthropic = has("ANTHROPIC_API_KEY");
    let claude = has("CLAUDE_OAUTH_TOKEN");
    let chatgpt = has("CHATGPT_ACCESS_TOKEN");
    let gemini = has("GEMINI_API_KEY");
    let opencode = has("OPENCODE_API_KEY");
    let google = has("GOOGLE_OAUTH_ACCESS_TOKEN");
    // Единая auto-цепочка (была вторая копия этой же if-лестницы).
    let auto = ks.as_ref().map(|k| auto_spec(k)).unwrap_or("mock://demo");
    json!({
        "workspace": ctx.workspace.as_ref().map(|w| w.display().to_string()),
        "keystore": keystore.as_ref().map(|p| p.display().to_string()),
        "keys": {"openai": openai, "anthropic": anthropic, "claude": claude, "chatgpt": chatgpt, "gemini": gemini, "opencode": opencode, "google": google},
        "override": override_spec,
        "server": ctx.provider_spec,
        "effective": override_spec.clone().or_else(|| ctx.provider_spec.clone()).unwrap_or_else(|| auto.to_string()),
        "chat_ready": ctx.workspace.is_some(),
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn memory_dir(ctx: &ServeCtx) -> PathBuf {
    ctx.workspace
        .as_ref()
        .map(|w| w.join(".sint").join("memory"))
        .unwrap_or_else(|| PathBuf::from(".sint/memory"))
}

fn skills_dir(ctx: &ServeCtx) -> PathBuf {
    ctx.workspace
        .as_ref()
        .map(|w| w.join(".sint").join("skills"))
        .unwrap_or_else(|| PathBuf::from(".sint/skills"))
}

impl ServeCtx {
    fn sxp_dir_of(&self) -> Option<PathBuf> {
        self.workspace.as_ref().map(|w| w.join(".sint").join("sxp"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_provider_fallbacks() {
        let dir = std::env::temp_dir().join(format!("first-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".sint")).unwrap();
        // пусто → mock: первый запуск desktop живой
        assert_eq!(
            first_run_provider(&dir, None, false).as_deref(),
            Some("mock://demo")
        );
        // явный --provider приоритетен
        assert_eq!(
            first_run_provider(&dir, Some("anthropic://claude-sonnet-4-5".into()), false)
                .as_deref(),
            Some("anthropic://claude-sonnet-4-5")
        );
        // --mock побеждает всё
        assert_eq!(
            first_run_provider(&dir, Some("openai://gpt-4o-mini".into()), true).as_deref(),
            Some("mock://demo")
        );
        // есть хоть один бэкенд → None: авто-выбор серверной фабрики
        let ks = KeyStore {
            path: Some(dir.join(".sint").join("keys.env")),
        };
        ks.set("CLAUDE_OAUTH_TOKEN", "sk-ant-oat01-t").unwrap();
        assert_eq!(first_run_provider(&dir, None, false), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_workspace_dir_under_home() {
        let d = default_workspace_dir();
        assert!(
            d.ends_with(".sint-os/workspace"),
            "дефолт в домашнем каталоге: {}",
            d.display()
        );
    }

    use serde_json::json;

    /// Уникальный tmp-workspace: тесты параллельны, общие папки вызывали
    /// гонки (см. bots.rs::tmp).
    fn tmp_ws() -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "sint-api-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".sint")).unwrap();
        d
    }

    fn call(ctx: &ServeCtx, method: &str, path: &str, body: Value) -> (u16, Value) {
        call_auth(ctx, method, path, body, None)
    }

    fn call_auth(
        ctx: &ServeCtx,
        method: &str,
        path: &str,
        body: Value,
        key: Option<&str>,
    ) -> (u16, Value) {
        let mut sink = Vec::new();
        let mut fake_stream = FakeStream(&mut sink);
        let r = handle(
            ctx,
            method,
            path,
            &body,
            key,
            &mut fake_stream,
            &CancelHandle::disabled(),
        )
        .expect("без чата — всегда Some");
        let v = serde_json::from_slice(&r.body).unwrap_or(json!({}));
        (r.status, v)
    }

    /// Заглушка TcpStream: для маршрутов без чата сокет не пишется.
    struct FakeStream<'a>(&'a mut Vec<u8>);
    impl std::io::Write for FakeStream<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn skills_get_returns_full_skill() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            vault: ws.join("vault"),
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        let (st, v) = call(&ctx, "GET", "/skills", json!({}));
        assert_eq!(st, 200, "список навыков: {}", v);
        let name = v["skills"][0]["name"].as_str().unwrap().to_string();
        let (st, v) = call(&ctx, "GET", &format!("/skills/get?name={name}"), json!({}));
        assert_eq!(st, 200, "skills/get: {}", v);
        assert_eq!(v["name"], json!(name));
        assert!(
            !v["instructions"].as_str().unwrap_or_default().is_empty(),
            "инструкции навыка не пустые"
        );
        let (st, _) = call(&ctx, "GET", "/skills/get?name=no-such-skill", json!({}));
        assert_eq!(st, 404, "несуществующий навык — 404");
    }

    #[test]
    fn keys_create_list_revoke_plan() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            vault: ws.join("vault"),
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        // список пустых: подписки выключены
        let (st, _) = call(&ctx, "GET", "/keys", json!({}));
        assert_eq!(st, 400, "нет файла ключей — подписки выключены");
        // создать pro-ключ
        let (st, v) = call(&ctx, "POST", "/keys", json!({"plan": "pro"}));
        assert_eq!(st, 200, "{v}");
        let full = v["key"].as_str().unwrap().to_string();
        assert!(full.starts_with("sk-sint-"));
        let bearer = format!("Bearer {full}");
        assert_eq!(v["tokens_limit"], 1_000_000);
        // файл появился в автопути → авторизация включена: без Bearer — 401
        assert!(ws.join(".sint/api-keys.json").exists());
        let (st, _) = call(&ctx, "GET", "/keys", json!({}));
        assert_eq!(st, 401, "подписки включены — анонимам отказ");
        // с валидным Bearer — работает
        let (st, v) = call_auth(&ctx, "GET", "/keys", json!({}), Some(&bearer));
        assert_eq!(st, 200);
        assert_eq!(v["auth"], json!(true));
        assert_eq!(v["source"], json!("auto"));
        assert_eq!(v["keys"].as_array().unwrap().len(), 1);
        assert!(
            v["keys"][0]["key"].as_str().unwrap().contains('…'),
            "ключ маскируется"
        );
        let kid = v["keys"][0]["id"].as_str().unwrap().to_string();
        assert_eq!(kid.len(), 12, "стабильный id из blake3");
        assert!(!kid.starts_with("sk-sin"), "id — не ключ");
        // смена плана: лимит пересчитан, расход 0
        // GUI управляет по id (маску шлать нельзя — она не идентифицирует)
        let (st, v) = call_auth(
            &ctx,
            "POST",
            "/keys/plan",
            json!({"key": kid, "plan": "team"}),
            Some(&bearer),
        );
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["tokens_limit"], 10_000_000);
        // полный ключ тоже принимается (CLI-совместимость)
        let (st, v) = call_auth(
            &ctx,
            "POST",
            "/keys/plan",
            json!({"key": full, "plan": "free"}),
            Some(&bearer),
        );
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["tokens_limit"], 50_000);
        // отозвать по id (под своим же Bearer)
        let (st, v) = call_auth(
            &ctx,
            "DELETE",
            &format!("/keys?key={kid}"),
            json!({}),
            Some(&bearer),
        );
        assert_eq!(st, 200, "{v}");
        // файл пуст → сервер вернулся в локальный режим, а не заперся навсегда
        let (st, v) = call(&ctx, "GET", "/keys", json!({}));
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["auth"], json!(false));
        assert_eq!(v["keys"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn keys_bad_plan_rejected() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        let (st, v) = call(&ctx, "POST", "/keys", json!({"plan": "ultra"}));
        assert_eq!(st, 400);
        assert!(v["error"].as_str().unwrap().contains("free"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn provider_spec_and_keys_roundtrip() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        // изначально — авто (нет ключей): mock
        let (st, v) = call(&ctx, "GET", "/provider", json!({}));
        assert_eq!(st, 200);
        assert_eq!(v["effective"], json!("mock://demo"));
        // пишем ключ: авто-спека меняется на openai
        let (st, v) = call(
            &ctx,
            "POST",
            "/provider",
            json!({"set_keys": {"OPENAI_API_KEY": "sk-test-123"}}),
        );
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["keys"]["openai"], json!(true));
        assert_eq!(v["effective"], json!("openai://gpt-4o-mini"));
        // файл keys.env записан
        let text = std::fs::read_to_string(ws.join(".sint/keys.env")).unwrap();
        assert!(text.contains("OPENAI_API_KEY=sk-test-123"));
        // плохое имя переменной — 400
        let (st, _) = call(
            &ctx,
            "POST",
            "/provider",
            json!({"set_keys": {"bad-name": "x"}}),
        );
        assert_eq!(st, 400);
        // спека-override: валидная и невалидная
        let (st, v) = call(
            &ctx,
            "POST",
            "/provider",
            json!({"spec": "anthropic://claude-sonnet-4-5"}),
        );
        assert_eq!(st, 200);
        assert_eq!(v["effective"], json!("anthropic://claude-sonnet-4-5"));
        assert!(ws.join(".sint/provider.txt").exists());
        let (st, _) = call(&ctx, "POST", "/provider", json!({"spec": "галиматья"}));
        assert_eq!(st, 400);
        // очистка override: effective снова авто
        let (st, v) = call(&ctx, "POST", "/provider", json!({"spec": ""}));
        assert_eq!(st, 200);
        assert_eq!(v["effective"], json!("openai://gpt-4o-mini"));
        assert!(!ws.join(".sint/provider.txt").exists());
        // build_factory_for видит ключ → не падает
        assert!(build_factory_for(&ctx, None).is_ok());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn chat_runtime_auto_spec_matches_display() {
        // Регрессия v1.5.5: рантайм-гейт чата (build_factory_for) обязан
        // видеть те же подписки, что и display (/provider). До фикса
        // build_factory_for не знал про OPENCODE_API_KEY/GOOGLE_OAUTH —
        // чат с вставленным ключом OpenCode отвечал «нет провайдера»,
        // хотя GUI показывал chat_ready:true и спеку zen://.
        let ws = tmp_ws();
        let ctx = ServeCtx {
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        // Ключ OpenCode → чат строит factory по zen://
        let (st, _) = call(
            &ctx,
            "POST",
            "/provider",
            json!({"set_keys": {"OPENCODE_API_KEY": "oc-key"}}),
        );
        assert_eq!(st, 200);
        assert!(
            build_factory_for(&ctx, None).is_ok(),
            "ключ OpenCode: чат должен работать"
        );
        // Ключ Google → тоже
        let ws2 = tmp_ws();
        let ctx2 = ServeCtx {
            sessions: ws2.join(".sint").join("sessions"),
            workspace: Some(ws2.clone()),
            ..Default::default()
        };
        call(
            &ctx2,
            "POST",
            "/provider",
            json!({"set_keys": {"GOOGLE_OAUTH_ACCESS_TOKEN": "ya29.e2e"}}),
        );
        assert!(
            build_factory_for(&ctx2, None).is_ok(),
            "ключ Google: чат должен работать"
        );
        // Ни одного ключа → честный отказ, не silent-mock (keystore задан)
        let ws3 = tmp_ws();
        let ctx3 = ServeCtx {
            sessions: ws3.join(".sint").join("sessions"),
            workspace: Some(ws3.clone()),
            keystore: Some(ws3.join(".sint").join("keys.env")),
            ..Default::default()
        };
        let e = build_factory_for(&ctx3, None)
            .err()
            .expect("пустой keystore — отказ");
        assert!(e.contains("нет провайдера"), "{e}");
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&ws2);
        let _ = std::fs::remove_dir_all(&ws3);
    }

    #[test]
    fn usage_requires_opencode_key() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        // нет ключа — понятная 400 (не silent-mock)
        let (st, v) = call(&ctx, "GET", "/quota?service=opencode", json!({}));
        assert_eq!(st, 400);
        assert!(v["error"].as_str().unwrap().contains("OPENCODE_API_KEY"));
        // другой сервис пока не поддерживается
        let (st, _) = call(&ctx, "GET", "/quota?service=google", json!({}));
        assert_eq!(st, 400);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn bots_create_edit_delete_via_api() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        let (st, v) = call(
            &ctx,
            "POST",
            "/bots",
            json!({
                "name": "Писарь", "system": "Пиши кратко.", "max_turns": 8, "color": "#bc8cff",
            }),
        );
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["bot"]["name"], json!("Писарь"));
        // апсерт по имени обновляет
        let (st, v) = call(
            &ctx,
            "POST",
            "/bots",
            json!({"name": "Писарь", "max_turns": 16}),
        );
        assert_eq!(st, 200);
        assert_eq!(v["bot"]["max_turns"], json!(16));
        let bots = bots::load(&ws);
        assert_eq!(bots.iter().filter(|b| b.name == "Писарь").count(), 1);
        // пустое имя — 400
        let (st, _) = call(&ctx, "POST", "/bots", json!({"name": "  "}));
        assert_eq!(st, 400);
        // удалить через query
        let (st, _) = call(
            &ctx,
            "DELETE",
            "/bots?name=%D0%9F%D0%B8%D1%81%D0%B0%D1%80%D1%8C",
            json!({}),
        );
        assert_eq!(st, 200);
        let (st, _) = call(
            &ctx,
            "DELETE",
            "/bots?name=%D0%9F%D0%B8%D1%81%D0%B0%D1%80%D1%8C",
            json!({}),
        );
        assert_eq!(st, 404, "повторное удаление — не найден");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn status_features_and_workspace_gate() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        let (_, v) = call(&ctx, "GET", "/status", json!({}));
        assert_eq!(v["features"]["bots"], json!(true));
        assert_eq!(v["features"]["chat"], json!(true));
        let (_, v) = call(&ctx, "POST", "/bots", json!({"name": "x"}));
        assert_eq!(v["ok"], json!(true));
        // без workspace — гейт
        let bare = ServeCtx {
            sessions: ws.join("s"),
            ..Default::default()
        };
        let (_, v) = call(&bare, "GET", "/status", json!({}));
        assert_eq!(v["features"]["bots"], json!(false));
        let (st, v) = call(&bare, "POST", "/bots", json!({"name": "x"}));
        assert_eq!(st, 400);
        assert!(v["error"].as_str().unwrap().contains("--workspace"));
        let _ = std::fs::remove_dir_all(&ws);
    }
}
