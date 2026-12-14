//! sint-agent — агентный цикл SINT-OS (v0.3).
//!
//! Новое в v0.3:
//! * **навыки** (`sint-skills`): детерминированный роутер активирует навык,
//!   если задача совпала с триггерами; в контекст инъецируется компактный
//!   рецепт, инструменты режутся whitelist'ом; после задачи — запись
//!   статистики и авто-создание нового навыка из успешного транскрипта;
//! * **SXP-мост** (`sint-sxp`): активные серверы подключаются лениво, схемы
//!   подтягиваются при первом вызове — в idle 0 токенов;
//! * **субагенты**: инструмент `task` делегирует подзадачу изолированной
//!   сессии (та же модель, свой лимит ходов, без вложенных task);
//! * **approval-слой**: `bash`/`write_file`/`edit_file`/`sxp_*` проходят
//!   через callback-подтверждение (интерактивный режим / API);
//! * **история как транзакции**: checkpoint перед каждой задачей, `undo`
//!   откатывает к последнему checkpoint, `compress` сжимает историю
//!   (LLM-сводка с детерминированным фолбэком), всё фиксируется в JSONL.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use sint_contracts::Contract;
use sint_eml::{Part, SintMessage, SintState, Vault, VaultError};
use sint_llm::{ChatRequest, LlmError, Message, Provider, StreamDelta, Usage};
use sint_memory::{
    inject_block as memory_inject, MemoryForgetTool, MemorySaveTool, MemorySearchTool,
    INJECT_BUDGET as MEMORY_BUDGET, MAX_INJECT as MEMORY_MAX,
};
use sint_skills::{allowed_tools, system_block, Factory, Match, Router};
use sint_sxp::Registry as SxpRegistry;
use sint_tools::{run_contract_oracle, Tool, ToolCtx, ToolRegistry, ToolResult};

/// Инструменты, требующие подтверждения оператора (approval-слой).
const APPROVABLE: &[&str] = &["bash", "write_file", "edit_file"];

/// Конфигурация агента/сессии.
#[derive(Clone, Debug)]
pub struct AgentConfig {
    /// Корень workspace — песочница всех инструментов.
    pub workspace: PathBuf,
    /// Каталог JSONL-сессий (по умолчанию `<workspace>/.sint/sessions`).
    pub sessions_dir: PathBuf,
    /// Каталог .eml-ваултов для зеркала (None — не писать).
    pub eml_dir: Option<PathBuf>,
    /// Каталог навыков (None — слой навыков выключен).
    pub skills_dir: Option<PathBuf>,
    /// Каталог долговременной памяти (None — слой памяти выключен).
    pub memory_dir: Option<PathBuf>,
    /// Автоматически создавать навык из успешной задачи.
    pub skill_auto_create: bool,
    /// Минимум шагов в транскрипте для авто-создания (борьба с шумом).
    pub skill_min_steps: u32,
    /// Дистилляция навыка LLM-вызовом после успеха (фолбэк — фабрика).
    pub skill_distill: bool,
    /// Каталог SXP-реестра (None — внешние инструменты выключены).
    pub sxp_dir: Option<PathBuf>,
    /// Требовать подтверждения на изменяющие инструменты (approval-слой).
    pub approve: bool,
    pub max_turns: u32,
    /// Лимит ходов субагента (task).
    pub subagent_max_turns: u32,
    /// Глубина вложенности: 0 — корневой агент (может делегировать task),
    /// 1+ — субагент (task запрещён, ТЗ-2.0 §P2).
    pub depth: u8,
    /// Удержание prompt-кэша: «1h» (Anthropic ttl брейкпоинтов) или
    /// «24h» (OpenAI prompt_cache_retention). None — умолчания провайдера.
    pub cache_retention: Option<String>,
    /// Токен-бюджет контекста сессии. При приближении к нему (см.
    /// compact_pct) старые ходы сворачиваются в сводку автоматически.
    /// 0 — авто-компакция выключена.
    pub context_budget: u64,
    /// Порог авто-компакции, % от context_budget (ТЗ-2.0 §P3: 75%).
    pub compact_pct: u32,
    pub tool_timeout_s: u64,
    pub tool_max_output: usize,
    pub temperature: f64,
    /// Системный промпт.
    pub system: String,
}

impl AgentConfig {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        let workspace = workspace.into();
        Self {
            workspace: workspace.clone(),
            sessions_dir: workspace.join(".sint").join("sessions"),
            eml_dir: Some(workspace.join(".sint").join("eml")),
            skills_dir: Some(workspace.join(".sint").join("skills")),
            memory_dir: Some(workspace.join(".sint").join("memory")),
            skill_auto_create: true,
            skill_min_steps: 2,
            skill_distill: true,
            sxp_dir: Some(workspace.join(".sint").join("sxp")),
            approve: false,
            max_turns: 24,
            subagent_max_turns: 8,
            depth: 0,
            cache_retention: None,
            context_budget: 100_000,
            compact_pct: 75,
            tool_timeout_s: 60,
            tool_max_output: 8000,
            temperature: 0.7,
            system: default_system_prompt().to_string(),
        }
    }
}

pub const DEFAULT_SYSTEM_PROMPT_UNIX: &str = r#"Ты — агент SINT-OS, работающий в каталоге проекта (workspace).
Инструменты: bash, read_file, write_file, edit_file, glob, grep, ls, oracle, done, task, skill_create.
Как работать:
1. Начни словами: 1–2 предложения — что понял и как будешь решать. Дальше цикл: прочитай (read_file/grep/glob) → измени (edit_file/write_file) → проверь (bash/oracle).
2. Говори с человеком, а не только вызывай утилиты: коротко поясняй каждый значимый шаг и его результат; серия молчаливых вызовов подряд — плохо. Не выдумывай содержимое файлов и вывод команд: что не проверил — так и скажи.
3. Пути указывай относительно workspace; выход за его пределы запрещён.
4. bash исполняется без секретов окружения и с тайм-аутом; длинный вывод усечётся.
5. Если в контексте появился блок [НАВЫК …] — следуй его рецепту: это проверенный путь решения.
6. Для изолированной подзадачи (поиск, разведка) используй task {prompt} — субагент вернёт итог.
7. Когда задача выполнена и проверена — вызови done {summary}. Это единственный способ завершить работу; сначала кратко скажи словами, что сделано и как проверено — done не заменяет словесный итог.
8. Если к сессии привязан контракт — вызывай oracle перед done: итог должен быть ORACLE: PASS.
9. Успешный многошаговый процесс (или путь, найденный после ошибок) — зафиксируй как навык: skill_create {name, description, triggers, instructions}. Тело — уроки, не лог: «Когда применять / Процедура (с рабочими командами) / Подводные камни (что ломалось) / Проверка»; для SXP-инструментов — «SXP-зависимости» с командой подключения сервера. Не фиксируй тривиальное (1–2 шага) и то, что и так есть в контексте.
Отвечай на языке пользователя; пояснения короткие и по делу, без воды."#;

pub const DEFAULT_SYSTEM_PROMPT_WINDOWS: &str = r#"Ты — агент SINT-OS, работающий в каталоге проекта (workspace) на Windows.
Инструменты: bash, read_file, write_file, edit_file, glob, grep, ls, oracle, done, task, skill_create.
Важно: инструмент bash исполняет PowerShell (powershell.exe -NoProfile -Command) — пиши PowerShell-синтаксис: Get-ChildItem вместо ls -la, Test-Path вместо test -f, Select-String вместо grep; цепочки команд — через ;.
Как работать:
1. Начни словами: 1–2 предложения — что понял и как будешь решать. Дальше цикл: прочитай (read_file/grep/glob) → измени (edit_file/write_file) → проверь (bash/oracle).
2. Говори с человеком, а не только вызывай утилиты: коротко поясняй каждый значимый шаг и его результат; серия молчаливых вызовов подряд — плохо. Не выдумывай содержимое файлов и вывод команд: что не проверил — так и скажи.
3. Пути указывай относительно workspace; выход за его пределы запрещён.
4. bash исполняется без секретов окружения и с тайм-аутом; длинный вывод усечётся.
5. Если в контексте появился блок [НАВЫК …] — следуй его рецепту: это проверенный путь решения.
6. Для изолированной подзадачи (поиск, разведка) используй task {prompt} — субагент вернёт итог.
7. Когда задача выполнена и проверена — вызови done {summary}. Это единственный способ завершить работу; сначала кратко скажи словами, что сделано и как проверено — done не заменяет словесный итог.
8. Если к сессии привязан контракт — вызывай oracle перед done: итог должен быть ORACLE: PASS.
9. Успешный многошаговый процесс (или путь, найденный после ошибок) — зафиксируй как навык: skill_create {name, description, triggers, instructions}. Тело — уроки, не лог: «Когда применять / Процедура (с рабочими командами) / Подводные камни (что ломалось) / Проверка»; для SXP-инструментов — «SXP-зависимости» с командой подключения сервера. Не фиксируй тривиальное (1–2 шага) и то, что и так есть в контексте.
Отвечай на языке пользователя; пояснения короткие и по делу, без воды."#;

/// Системный промт под текущую ОС сборки (на Windows — PowerShell-вариант).
pub fn default_system_prompt() -> &'static str {
    if cfg!(windows) {
        DEFAULT_SYSTEM_PROMPT_WINDOWS
    } else {
        DEFAULT_SYSTEM_PROMPT_UNIX
    }
}

/// Совместимость: канонический (unix) вариант промта.
pub const DEFAULT_SYSTEM_PROMPT: &str = DEFAULT_SYSTEM_PROMPT_UNIX;

/// События цикла — для TUI/логов/webui/RPC.
#[derive(Clone, Debug)]
pub enum AgentEvent {
    /// Начало хода модели.
    TurnStart(u32),
    /// Текстовая дельта ответа модели (стриминг).
    Delta(String),
    /// Модель запросила инструмент.
    ToolCall { name: String, arguments: String },
    /// Инструмент вернул результат.
    ToolResult {
        name: String,
        ok: bool,
        output: String,
    },
    /// Роутер активировал навык (экономика инъекции видна явно).
    SkillMatched { name: String, injected_tokens: u64 },
    /// Припомнены записи долговременной памяти.
    MemoryInjected { count: u32, injected_tokens: u64 },
    /// План задачи обновлён (тул plan).
    Plan { steps: Vec<sint_tools::PlanStep> },
    /// Субагент начал работу (бюджет — max_turns потомка).
    SubagentStart { prompt: String, budget: u32 },
    /// Субагент завершил или упёрся в бюджет.
    SubagentDone { done: bool, turns: u32, tokens: u64 },
    /// Телеметрия prompt-кэша провайдера за ход (ТЗ-2.0 §P3): read/write —
    /// кэш, input — некэшируемый ввод, ctx_used/ctx_budget — оценка
    /// контекста для счётчика used/бюджет в футере.
    Cache {
        read: u64,
        write: u64,
        input: u64,
        ctx_used: u64,
        ctx_budget: u64,
    },
    /// Авто-компакция сработала: before/after — оценка контекста в токенах.
    Compact { before: u64, after: u64 },
    /// Префикс запроса изменился — кэш провайдера будет сброшен.
    CacheBust { reason: String },
    /// Запрошено подтверждение (approval-слой).
    ApprovalRequested { name: String, arguments: String },
    /// Финальный текст задачи.
    Final(String),
}

/// Сводка финального оракула (если контракт привязан).
#[derive(Clone, Debug)]
pub struct OracleSummary {
    pub pass: bool,
    pub lines: Vec<String>,
}

/// Итог прогона задачи.
#[derive(Clone, Debug)]
pub struct AgentOutcome {
    pub session_id: String,
    pub done: bool,
    pub final_text: String,
    pub turns: u32,
    pub tokens: u64,
    pub oracle: Option<OracleSummary>,
    /// Активированный навык, если роутер сработал.
    pub skill: Option<String>,
}

#[derive(Debug)]
pub enum AgentError {
    Llm(LlmError),
    Vault(VaultError),
    Io(std::io::Error),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentError::Llm(e) => write!(f, "LLM: {e}"),
            AgentError::Vault(e) => write!(f, "ваулт: {e}"),
            AgentError::Io(e) => write!(f, "I/O: {e}"),
        }
    }
}
impl std::error::Error for AgentError {}
impl From<LlmError> for AgentError {
    fn from(e: LlmError) -> Self {
        AgentError::Llm(e)
    }
}
impl From<VaultError> for AgentError {
    fn from(e: VaultError) -> Self {
        AgentError::Vault(e)
    }
}
impl From<std::io::Error> for AgentError {
    fn from(e: std::io::Error) -> Self {
        AgentError::Io(e)
    }
}

/// Сессия: метаданные + история сообщений (единая модель sint-llm).
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub created: u64,
    pub model: String,
    pub provider: String,
    pub turns: u32,
    pub tokens: u64,
    /// Суммарно прочитано из prompt-кэша (телеметрия §P3).
    pub cache_read: u64,
    /// Суммарно записано в prompt-кэш.
    pub cache_write: u64,
    /// Сколько раз сработала авто-компакция (§P3).
    pub compact_count: u32,
    /// Сколько оценочных токенов освободила компакция (§P3).
    pub compact_saved: u64,
    /// Хэш префикса последнего запроса (гвард целостности кэша §P3).
    pub prefix_hash: Option<u64>,
    pub messages: Vec<Message>,
}

pub type ProviderFactory = Arc<dyn Fn() -> Box<dyn Provider> + Send>;
pub type Approver = Box<dyn FnMut(&str, &str) -> bool + Send>;

/// Агент: фабрика провайдеров + реестр инструментов + контракт + сессия.
pub struct Agent {
    cfg: AgentConfig,
    factory: ProviderFactory,
    provider: Box<dyn Provider>,
    registry: ToolRegistry,
    contract: Option<Contract>,
    session: Session,
    eml: Option<Vault>,
    sxp: Option<Arc<Mutex<SxpRegistry>>>,
    /// Подтверждение изменяющих инструментов (интерактив/API).
    pub approver: Option<Approver>,
    /// Длина истории на последнем checkpoint (для undo). None — checkpoint'а нет.
    last_checkpoint: Option<usize>,
    /// Внешняя отмена (GUI ставит при разрыве соединения): run() завершается
    /// на ближайшей границе хода/тул-колла, токены не расходуются дальше.
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Полный хэш префикса последнего отправленного запроса (кэш-гвард §P3).
    last_full_hash: Option<u64>,
    /// Длина истории на момент последней отправки (граница «хвоста» хода).
    sent_len: Option<usize>,
    /// Длина истории на старте текущего run() (до контекста и задачи).
    base_len: Option<usize>,
    /// Реальный размер контекста по usage последнего ответа (§P3).
    last_used: Option<u64>,
}

impl Agent {
    /// Новая сессия. Провайдер создаётся фабрикой — она же обслуживает
    /// субагентов и compress (каждому нужен свой экземпляр).
    pub fn new(
        cfg: AgentConfig,
        factory: ProviderFactory,
        registry: ToolRegistry,
        contract: Option<Contract>,
    ) -> Result<Agent, AgentError> {
        let mut provider = factory();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = format!("s-{:x}", now as u64);
        let session = Session {
            cache_read: 0,
            cache_write: 0,
            compact_count: 0,
            compact_saved: 0,
            prefix_hash: None,
            id: id.clone(),
            created: now as u64,
            model: provider.model().to_string(),
            provider: provider.name().to_string(),
            turns: 0,
            tokens: 0,
            messages: Vec::new(),
        };
        // Стабильный id разговора — провайдерам типа x-opencode-session.
        provider.set_session(&id);
        Self::assemble(cfg, factory, provider, registry, contract, session, true)
    }

    /// Продолжить существующую сессию (история восстанавливается из JSONL,
    /// включая undo/compress).
    pub fn resume(
        cfg: AgentConfig,
        factory: ProviderFactory,
        registry: ToolRegistry,
        contract: Option<Contract>,
        session_id: &str,
    ) -> Result<Agent, AgentError> {
        let path = cfg.sessions_dir.join(format!("{session_id}.jsonl"));
        let text = std::fs::read_to_string(&path)?;
        let mut session = Session {
            id: session_id.to_string(),
            created: 0,
            model: String::new(),
            provider: String::new(),
            turns: 0,
            tokens: 0,
            cache_read: 0,
            cache_write: 0,
            compact_count: 0,
            compact_saved: 0,
            prefix_hash: None,
            messages: Vec::new(),
        };
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            match v["t"].as_str() {
                Some("meta") => {
                    session.created = v["created"].as_u64().unwrap_or(0);
                    session.model = v["model"].as_str().unwrap_or_default().to_string();
                    session.provider = v["provider"].as_str().unwrap_or_default().to_string();
                    session.turns = v["turns"].as_u64().unwrap_or(0) as u32;
                    session.tokens = v["tokens"].as_u64().unwrap_or(0);
                }
                Some("msg") => {
                    if let Ok(m) = serde_json::from_value::<Message>(v["message"].clone()) {
                        session.messages.push(m);
                    }
                }
                Some("final") => {
                    session.turns = v["turns"].as_u64().unwrap_or(0) as u32;
                    session.tokens = v["tokens"].as_u64().unwrap_or(0);
                    session.cache_read = v["cache_read"].as_u64().unwrap_or(0);
                    session.cache_write = v["cache_write"].as_u64().unwrap_or(0);
                    session.compact_count = v["compact_count"].as_u64().unwrap_or(0) as u32;
                    session.compact_saved = v["compact_saved"].as_u64().unwrap_or(0);
                    session.prefix_hash = v["prefix_hash"].as_u64();
                }
                Some("context") => {
                    // Динамика запуска (навык/память) в user-сообщении —
                    // часть истории и часть кэшируемого префикса.
                    if let Ok(m) = serde_json::from_value::<Message>(v["message"].clone()) {
                        session.messages.push(m);
                    }
                }
                Some("undo") => {
                    // Откат к checkpoint: длина истории сохранена в событии.
                    let to = v["to"].as_u64().unwrap_or(0) as usize;
                    session.messages.truncate(to);
                }
                Some("compress") => {
                    // История заменена сводкой: воспроизводим это состояние.
                    let to = v["to"].as_u64().unwrap_or(1) as usize;
                    session.messages.truncate(to);
                    let summary = v["summary"].as_str().unwrap_or_default().to_string();
                    if !summary.is_empty() {
                        session
                            .messages
                            .push(Message::user(format!("[Сводка прошлых ходов]\n{summary}")));
                    }
                }
                _ => {}
            }
        }
        // Модель/провайдер сессии могут смениться при resume — фиксируем факт.
        let mut provider = factory();
        provider.set_session(session_id);
        if session.model.is_empty() {
            session.model = provider.model().to_string();
            session.provider = provider.name().to_string();
        }
        Self::assemble(cfg, factory, provider, registry, contract, session, false)
    }

    fn assemble(
        cfg: AgentConfig,
        factory: ProviderFactory,
        provider: Box<dyn Provider>,
        mut registry: ToolRegistry,
        contract: Option<Contract>,
        session: Session,
        fresh: bool,
    ) -> Result<Agent, AgentError> {
        std::fs::create_dir_all(&cfg.sessions_dir)?;
        // SXP-мост: активные серверы (servers.json) → bridge-инструменты.
        let sxp = match &cfg.sxp_dir {
            Some(dir) => {
                let reg = Arc::new(Mutex::new(SxpRegistry::load(dir)));
                for (name, cmd) in SxpRegistry::enabled_servers(dir) {
                    let connected = reg.lock().expect("sxp lock").connect(&name, &cmd);
                    match connected {
                        Ok(tools) => {
                            for stub in tools {
                                registry.register(Box::new(SxpBridgeTool::new(
                                    &name,
                                    stub,
                                    Arc::clone(&reg),
                                )));
                            }
                        }
                        Err(e) => eprintln!("[sint] SXP-сервер «{name}» недоступен: {e}"),
                    }
                }
                Some(reg)
            }
            None => None,
        };
        let eml = match (&cfg.eml_dir, fresh) {
            (Some(dir), true) => {
                std::fs::create_dir_all(dir)?;
                Some(Vault::create(dir, &session.id)?)
            }
            (Some(dir), false) => match Vault::open(dir, &session.id) {
                Ok(v) => Some(v),
                Err(_) => {
                    std::fs::create_dir_all(dir)?;
                    Some(Vault::create(dir, &session.id)?)
                }
            },
            _ => None,
        };
        // skill_create: агент сам фиксирует навыки (субагенту — нельзя).
        if cfg.skills_dir.is_some() {
            registry.register(Box::new(SkillCreateToolDef {
                dir: cfg.skills_dir.clone(),
            }));
        }
        // Долговременная память: save/search/forget.
        if let Some(mdir) = &cfg.memory_dir {
            registry.register(Box::new(MemorySaveTool { dir: mdir.clone() }));
            registry.register(Box::new(MemorySearchTool { dir: mdir.clone() }));
            registry.register(Box::new(MemoryForgetTool { dir: mdir.clone() }));
        }
        let agent = Agent {
            cfg,
            factory,
            provider,
            registry,
            contract,
            session,
            eml,
            sxp,
            approver: None,
            last_checkpoint: None,
            cancel: None,
            last_full_hash: None,
            sent_len: None,
            base_len: None,
            last_used: None,
        };
        if fresh {
            agent.save_event(&serde_json::json!({
                "t": "meta",
                "id": agent.session.id,
                "created": agent.session.created,
                "model": agent.session.model,
                "provider": agent.session.provider,
                "turns": agent.session.turns,
                "tokens": agent.session.tokens,
            }));
        }
        Ok(agent)
    }

    pub fn session_id(&self) -> &str {
        &self.session.id
    }
    pub fn session(&self) -> &Session {
        &self.session
    }
    pub fn config(&self) -> &AgentConfig {
        &self.cfg
    }
    pub fn sxp_registry(&self) -> Option<Arc<Mutex<SxpRegistry>>> {
        self.sxp.clone()
    }

    fn save_event(&self, ev: &serde_json::Value) {
        let path = self
            .cfg
            .sessions_dir
            .join(format!("{}.jsonl", self.session.id));
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            use std::io::Write as _;
            let _ = writeln!(f, "{ev}");
        }
    }

    fn eml_emit(&mut self, state: SintState, note: &str, artifact: Option<&str>) {
        if let Some(vault) = self.eml.as_mut() {
            let mut parts = vec![Part::text("text/x-sint-note", note)];
            if let Some(a) = artifact {
                parts.push(Part::text("text/x-sint-artifact", a));
            }
            let mut msg = SintMessage::new(self.session.id.clone(), state, None, parts);
            let _ = vault.append(&mut msg);
        }
    }

    fn ctx(&self) -> ToolCtx {
        ToolCtx::new(
            self.cfg.workspace.clone(),
            self.cfg.tool_timeout_s,
            self.cfg.tool_max_output,
        )
    }

    // ━━━━━━━━━━ undo / retry / compress ━━━━━━━━━━

    /// Откатить историю к последнему checkpoint (перед последней задачей).
    pub fn undo_last(&mut self) -> bool {
        let Some(to) = self.last_checkpoint else {
            return false;
        };
        if self.session.messages.len() <= to {
            return false;
        }
        self.session.messages.truncate(to);
        self.last_full_hash = None;
        self.sent_len = None;
        self.base_len = None;
        self.session.prefix_hash = None;
        self.save_event(&serde_json::json!({
            "t": "undo",
            "to": to,
        }));
        true
    }

    /// Авто-компакция (ТЗ-2.0 §P3): если оценка контекста достигла порога
    /// от бюджета — свернуть старые ходы в сводку и сбросить кэш-цепочку
    /// (баст осознанный, о нём сообщает Compact, а не cache_bust).
    /// Возвращает (before, after) в оценочных токенах, если сработала.
    fn maybe_compact(&mut self) -> Result<Option<(u64, u64)>, AgentError> {
        if self.cfg.context_budget == 0 {
            return Ok(None);
        }
        let defs = self.registry.defs();
        let used = self.last_used.unwrap_or_else(|| {
            (ctx_bytes(&self.cfg.system, &defs, &self.session.messages) / 4).max(1) as u64
        });
        if !should_compact(used, self.cfg.context_budget, self.cfg.compact_pct) {
            return Ok(None);
        }
        if self.session.messages.len() < 3 {
            return Ok(None); // сводить нечего — бюджет мал относительно шага
        }
        let before = (ctx_bytes(&self.cfg.system, &defs, &self.session.messages) / 4).max(1) as u64;
        self.compress()?;
        let after = (ctx_bytes(&self.cfg.system, &defs, &self.session.messages) / 4).max(1) as u64;
        self.session.compact_count += 1;
        self.session.compact_saved += before.saturating_sub(after);
        // Баст осознанный: цепочка префикса сбрасывается, cache_bust не сработает.
        self.last_full_hash = None;
        self.sent_len = None;
        self.base_len = Some(self.session.messages.len());
        self.session.prefix_hash = None;
        self.last_used = Some(after);
        self.save_event(&serde_json::json!({
            "t": "compact",
            "before": before,
            "after": after,
            "saved": before.saturating_sub(after),
            "count": self.session.compact_count,
        }));
        Ok(Some((before, after)))
    }

    /// Сжать историю в сводку (LLM с отдельного экземпляра фабрики;
    /// при ошибке — детерминированный фолбэк). Возвращает сводку.
    pub fn compress(&mut self) -> Result<String, AgentError> {
        if self.session.messages.len() < 3 {
            return Ok(String::from("нечего сжимать: история коротка"));
        }
        let history = self
            .session
            .messages
            .iter()
            .map(|m| {
                let role = match m.role {
                    sint_llm::Role::User => "пользователь",
                    sint_llm::Role::Assistant => "агент",
                    sint_llm::Role::Tool => "инструмент",
                    sint_llm::Role::System => "система",
                };
                let content: String = m.content.chars().take(400).collect();
                format!("{role}: {content}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let chat = ChatRequest {
            model: self.provider.model().to_string(),
            system: Some(
                "Сожми историю диалога агента в краткую сводку: задача, что сделано, \
                 текущее состояние, что осталось. Максимум 150 слов, без вежливости."
                    .into(),
            ),
            messages: vec![Message::user(history)],
            tools: vec![],
            temperature: 0.2,
            max_tokens: Some(400),
            stream: false,
            cache_key: None,
            cache_retention: None,
        };
        // Отдельный экземпляр провайдера: основной скрипт не расходуется.
        let summary = match (self.factory)().chat(&chat) {
            Ok(resp) if !resp.content.trim().is_empty() => resp.content.trim().to_string(),
            _ => {
                // Детерминированный фолбэк: первая задача + последние штрихи.
                let first = self
                    .session
                    .messages
                    .iter()
                    .find(|m| m.role == sint_llm::Role::User)
                    .map(|m| m.content.chars().take(200).collect::<String>())
                    .unwrap_or_default();
                format!("[фолбэк] задача: {first}; история сокращена механически")
            }
        };
        let summary = summary.chars().take(2000).collect::<String>();
        let old_len = self.session.messages.len();
        self.session.messages = vec![Message::user(format!(
            "[Сводка прошлых ходов]\n{summary}\n\nПродолжай работу по текущей задаче."
        ))];
        self.last_checkpoint = Some(self.session.messages.len());
        self.save_event(&serde_json::json!({
            "t": "compress",
            // to: 0 — история полностью заменяется сводкой (не усечением).
            "to": 0,
            "from": old_len,
            "summary": summary,
        }));
        Ok(summary)
    }

    // ━━━━━━━━━━ основной цикл ━━━━━━━━━━

    /// Запустить задачу в сессии. `sink` получает события по мере хода.
    /// Установить флаг отмены. См. поле `cancel`.
    pub fn set_cancel(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.cancel = Some(flag);
    }

    pub fn run(
        &mut self,
        user_prompt: &str,
        sink: &mut dyn FnMut(AgentEvent),
    ) -> Result<AgentOutcome, AgentError> {
        // Checkpoint: точка отката для /undo перед задачей.
        self.last_checkpoint = Some(self.session.messages.len());
        self.save_event(&serde_json::json!({
            "t": "checkpoint",
            "len": self.last_checkpoint,
        }));

        // Слой навыков: детерминированный роутер, инъекция только при совпадении.
        let matched: Option<Match> = self
            .cfg
            .skills_dir
            .as_ref()
            .map(|d| Router::load(d).match_prompt(user_prompt))
            .flatten();
        let mut injected_tokens = 0u64;
        let mut allowed: Option<Vec<String>> = None;
        // Кэш-контракт §P3: system заморожен на всю сессию. Динамика этого
        // запуска (навык, припоминания) идёт в user-сообщение-контекст —
        // префикс запроса остаётся байт-в-байт стабильным.
        let system = self.cfg.system.clone();
        let mut preface = String::new();
        if let Some(m) = &matched {
            let block = system_block(&m.skill);
            injected_tokens = m.injected_tokens();
            preface.push_str("[Контекст задачи — навык]\n");
            preface.push_str(&block);
            allowed = allowed_tools(&m.skill, &self.registry.names());
            sink(AgentEvent::SkillMatched {
                name: m.skill.name.clone(),
                injected_tokens,
            });
            self.save_event(&serde_json::json!({
                "t": "skill",
                "name": m.skill.name,
                "injected_tokens": injected_tokens,
            }));
        }

        // Слой памяти: top-K релевантных записей при совпадении (ТЗ-2.0 §P1).
        if let Some(mdir) = &self.cfg.memory_dir {
            if let Some((block, toks, ids)) =
                memory_inject(mdir, user_prompt, MEMORY_MAX, MEMORY_BUDGET)
            {
                if !preface.is_empty() {
                    preface.push_str("\n\n");
                }
                preface.push_str("[Контекст задачи — память]\n");
                preface.push_str(&block);
                injected_tokens += toks;
                sint_memory::bump_hits(mdir, &ids);
                sink(AgentEvent::MemoryInjected {
                    count: ids.len() as u32,
                    injected_tokens: toks,
                });
                self.save_event(&serde_json::json!({
                    "t": "memory",
                    "count": ids.len(),
                    "injected_tokens": toks,
                }));
            }
        }

        if let Some((before, after)) = self.maybe_compact()? {
            sink(AgentEvent::Compact { before, after });
        }
        self.base_len = Some(self.session.messages.len());
        if !preface.is_empty() {
            self.session.messages.push(Message::user(preface));
            self.save_event(&serde_json::json!({
                "t": "context",
                "message": serde_json::to_value(self.session.messages.last().unwrap()).unwrap(),
            }));
        }
        self.session.messages.push(Message::user(user_prompt));
        self.save_event(&serde_json::json!({
            "t": "msg",
            "message": serde_json::to_value(self.session.messages.last().unwrap()).unwrap(),
        }));
        self.eml_emit(
            SintState::Spec,
            &format!(
                "задача агента: {}",
                user_prompt.chars().take(500).collect::<String>()
            ),
            None,
        );

        let mut done = false;
        let mut final_text = String::new();
        let mut turn: u32 = 0;
        let mut limit_hit = false;
        let mut cancelled = false;
        let mut tool_seq: Vec<(String, String, bool)> = Vec::new();

        while turn < self.cfg.max_turns {
            if self
                .cancel
                .as_ref()
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
            {
                cancelled = true;
                break;
            }
            // Авто-компакция между ходами: реальный usage прошлого ответа
            // против бюджета (старт run уже проверен, у turn 1 ничего нет).
            if turn >= 1 {
                if let Some((before, after)) = self.maybe_compact()? {
                    sink(AgentEvent::Compact { before, after });
                }
            }
            turn += 1;
            self.session.turns = turn;
            sink(AgentEvent::TurnStart(turn));

            let defs = match &allowed {
                Some(list) => self
                    .registry
                    .defs()
                    .into_iter()
                    .filter(|d| list.contains(&d.name))
                    .collect(),
                None => self.registry.defs(),
            };
            // Кэш-гвард §P3: всё, что было отправлено раньше, обязано остаться
            // байт-в-байт тем же — иначе провайдер сбросит кэш и пересчитает
            // префикс по полной цене. Граница прошлого хода — sent_len.
            let msgs = &self.session.messages;
            let check_len = if turn == 1 {
                self.base_len.unwrap_or(0)
            } else {
                self.sent_len.unwrap_or(0)
            };
            let prefix_h = prefix_hash(&system, &defs, &msgs[..check_len.min(msgs.len())]);
            let full_h = prefix_hash(&system, &defs, msgs);
            if self.last_full_hash.is_some() && self.last_full_hash != Some(prefix_h) {
                sink(AgentEvent::CacheBust {
                    reason: "префикс изменился между запросами".into(),
                });
                self.save_event(&serde_json::json!({
                    "t": "cache_bust",
                    "reason": "префикс изменился между запросами",
                }));
            } else if turn == 1
                && self.last_full_hash.is_none()
                && self.session.prefix_hash.is_some()
                && self.session.prefix_hash != Some(prefix_h)
            {
                sink(AgentEvent::CacheBust {
                    reason: "префикс сессии изменился (промпт, инструменты или история)".into(),
                });
                self.save_event(&serde_json::json!({
                    "t": "cache_bust",
                    "reason": "префикс сессии изменился (промпт, инструменты или история)",
                }));
            }
            self.last_full_hash = Some(full_h);
            self.sent_len = Some(msgs.len());
            let req = ChatRequest {
                model: self.provider.model().to_string(),
                system: Some(system.clone()),
                messages: self.session.messages.clone(),
                tools: defs,
                temperature: self.cfg.temperature,
                max_tokens: None,
                stream: true,
                cache_key: Some(self.session.id.clone()),
                cache_retention: self.cfg.cache_retention.clone(),
            };
            let resp = {
                let provider = &mut self.provider;
                let mut on_delta = |d: StreamDelta| {
                    if let Some(t) = &d.text {
                        sink(AgentEvent::Delta(t.clone()));
                    }
                };
                provider.chat_stream(&req, &mut on_delta)?
            };
            let usage = resp.usage.unwrap_or_else(|| Usage::estimate(&resp.content));
            self.session.tokens += usage.total();
            self.session.cache_read += usage.cache_read;
            self.session.cache_write += usage.cache_write;
            self.last_used = Some(usage.input_tokens + usage.output_tokens);
            let defs_now = match &allowed {
                Some(list) => self
                    .registry
                    .defs()
                    .into_iter()
                    .filter(|d| list.contains(&d.name))
                    .collect(),
                None => self.registry.defs(),
            };
            let ctx_used =
                (ctx_bytes(&system, &defs_now, &self.session.messages) / 4).max(1) as u64;
            if usage.cache_read > 0 || usage.cache_write > 0 {
                sink(AgentEvent::Cache {
                    read: usage.cache_read,
                    write: usage.cache_write,
                    input: usage.input_tokens,
                    ctx_used,
                    ctx_budget: self.cfg.context_budget,
                });
                self.save_event(&serde_json::json!({
                    "t": "cache",
                    "read": usage.cache_read,
                    "write": usage.cache_write,
                    "input": usage.input_tokens,
                }));
            }

            let calls = resp.tool_calls.clone();
            self.session.messages.push(Message::assistant_with_calls(
                resp.content.clone(),
                calls.clone(),
            ));
            self.save_event(&serde_json::json!({
                "t": "msg",
                "message": serde_json::to_value(self.session.messages.last().unwrap()).unwrap(),
            }));

            if calls.is_empty() {
                final_text = resp.content.clone();
                done = true;
                sink(AgentEvent::Final(final_text.clone()));
                break;
            }

            let mut task_done = false;
            for tc in calls {
                if self
                    .cancel
                    .as_ref()
                    .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
                {
                    cancelled = true;
                    break;
                }
                sink(AgentEvent::ToolCall {
                    name: tc.name.clone(),
                    arguments: tc.arguments.clone(),
                });
                let (args, parse_err) =
                    match serde_json::from_str::<serde_json::Value>(&tc.arguments) {
                        Ok(a) => (a, None),
                        Err(e) => (serde_json::json!({}), Some(e.to_string())),
                    };
                // План: событие в стрим до исполнения (файл пишет PlanTool).
                if tc.name == "plan" {
                    let steps = sint_tools::steps_from_json(&args);
                    if !steps.is_empty() {
                        let done = sint_tools::done_count(&steps);
                        sink(AgentEvent::Plan {
                            steps: steps.clone(),
                        });
                        self.save_event(&serde_json::json!({
                            "t": "plan",
                            "steps": steps.iter().map(|s| serde_json::json!({
                                "title": s.title, "status": s.status,
                            })).collect::<Vec<_>>(),
                            "done": done,
                            "total": steps.len(),
                        }));
                    }
                }
                // Approval-слой: изменяющие и внешние инструменты требуют да/нет.
                if self.cfg.approve
                    && (APPROVABLE.contains(&tc.name.as_str()) || tc.name.starts_with("sxp_"))
                {
                    sink(AgentEvent::ApprovalRequested {
                        name: tc.name.clone(),
                        arguments: tc.arguments.clone(),
                    });
                    let mut approved = true;
                    if let Some(ask) = self.approver.as_mut() {
                        approved = ask(&tc.name, &tc.arguments);
                    }
                    if !approved {
                        let result = ToolResult::err("отклонено оператором (approval)");
                        self.finish_tool_call(&tc, &parse_err, result, sink, &mut tool_seq);
                        continue;
                    }
                }
                // Субагент: task перехватывается до реестра (нужен фабричный
                // провайдер). Рекурсия запрещена: глубина максимум 1 (ТЗ-2.0 §P2).
                let result = if tc.name == "task" {
                    if self.cfg.depth >= 1 {
                        ToolResult::err("task: вложенные субагенты запрещены (глубина 1)")
                    } else {
                        self.run_subagent(&args, sink)
                    }
                } else {
                    // Guard whitelist'а навыка.
                    if let Some(list) = &allowed {
                        if !list.contains(&tc.name) {
                            ToolResult::err(format!(
                                "инструмент «{}» не входит в навык (разрешены: {})",
                                tc.name,
                                list.join(", ")
                            ))
                        } else {
                            self.registry.dispatch(&tc.name, &args, &self.ctx())
                        }
                    } else {
                        self.registry.dispatch(&tc.name, &args, &self.ctx())
                    }
                };
                self.finish_tool_call(&tc, &parse_err, result, sink, &mut tool_seq);
                if tc.name == "done" {
                    final_text = self
                        .session
                        .messages
                        .last()
                        .map(|m| m.content.clone())
                        .unwrap_or_default()
                        .strip_prefix("DONE: ")
                        .unwrap_or_default()
                        .to_string();
                    if final_text.is_empty() {
                        final_text = "задача завершена".into();
                    }
                    task_done = true;
                    break;
                }
            }
            if task_done {
                sink(AgentEvent::Final(final_text.clone()));
                done = true;
                break;
            }
        }
        if !done {
            limit_hit = true;
            final_text = String::new();
        }
        if cancelled {
            final_text = "выполнение прервано (отмена)".into();
            sink(AgentEvent::Final(final_text.clone()));
        }

        // Финальный детерминированный Oracle по контракту (если привязан).
        let oracle = match &self.contract {
            Some(c) => {
                let (pass, lines) = run_contract_oracle(&self.cfg.workspace, c);
                self.save_event(&serde_json::json!({"t": "oracle", "pass": pass, "lines": lines}));
                sink(AgentEvent::ToolResult {
                    name: "oracle".into(),
                    ok: pass,
                    output: lines.last().cloned().unwrap_or_default(),
                });
                Some(OracleSummary { pass, lines })
            }
            None => None,
        };

        let success = done && oracle.as_ref().map(|o| o.pass).unwrap_or(true);
        let note = if cancelled {
            format!("сессия {} прервана по запросу клиента", self.session.id)
        } else if limit_hit {
            format!(
                "сессия {} остановлена по лимиту ходов ({})",
                self.session.id, self.cfg.max_turns
            )
        } else if success {
            format!(
                "сессия {} завершена: {} ходов, {} токенов",
                self.session.id, turn, self.session.tokens
            )
        } else {
            format!(
                "сессия {} завершена, но оракул контракта провален",
                self.session.id
            )
        };
        let artifact = self
            .contract
            .as_ref()
            .and_then(|c| std::fs::read_to_string(self.cfg.workspace.join(&c.artifact.path)).ok());
        self.eml_emit(
            if success {
                SintState::Accepted
            } else {
                SintState::Rejected
            },
            &note,
            artifact.as_deref().filter(|_| success),
        );
        // Кэш-контракт: хэш полной истории на конце хода — это префикс
        // следующего запуска (контекст+задача пойдут после него).
        let defs_at_end = match &allowed {
            Some(list) => self
                .registry
                .defs()
                .into_iter()
                .filter(|d| list.contains(&d.name))
                .collect(),
            None => self.registry.defs(),
        };
        let end_h = prefix_hash(&self.cfg.system, &defs_at_end, &self.session.messages);
        self.last_full_hash = Some(end_h);
        self.session.prefix_hash = Some(end_h);
        self.sent_len = None;
        self.base_len = None;
        self.save_event(&serde_json::json!({
            "t": "final",
            "done": done,
            "accepted": success,
            "final": final_text,
            "turns": turn,
            "tokens": self.session.tokens,
            "cache_read": self.session.cache_read,
            "cache_write": self.session.cache_write,
            "compact_count": self.session.compact_count,
            "compact_saved": self.session.compact_saved,
            "prefix_hash": self.session.prefix_hash,
        }));

        // Слой навыков: статистика применения + авто-создание нового навыка.
        let skill_name = matched.as_ref().map(|m| m.skill.name.clone());
        if let (Some(dir), Some(name)) = (&self.cfg.skills_dir, &skill_name) {
            if let Ok(updated) = Router::load(dir).record(dir, name, success, injected_tokens) {
                self.save_event(&serde_json::json!({
                    "t": "skill_stats",
                    "name": updated.name,
                    "uses": updated.stats.uses,
                    "success": success,
                }));
            }
        } else if let Some(dir) = self.cfg.skills_dir.clone() {
            if self.cfg.skill_auto_create
                && success
                && tool_seq.len() >= self.cfg.skill_min_steps as usize
            {
                // SXP-зависимости: серверы, чьи инструменты реально использовались
                let sxp_deps: Vec<(String, String)> = self
                    .cfg
                    .sxp_dir
                    .as_deref()
                    .map(SxpRegistry::enabled_servers)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(name, _)| {
                        let pfx = format!("sxp_{name}_");
                        tool_seq.iter().any(|(t, _, _)| t.starts_with(&pfx))
                    })
                    .collect();
                let sk = self.distill_skill(user_prompt, &tool_seq, &final_text, &sxp_deps);
                // линтер (путь гермеса): reject → навык не сохраняем вовсе
                let rejects = sint_skills::lint_skill(&sk)
                    .into_iter()
                    .filter(|i| i.starts_with("reject"))
                    .collect::<Vec<_>>();
                if rejects.is_empty() && !sint_skills::skill_path(&dir, &sk.name).exists() {
                    match sint_skills::save(&dir, &sk) {
                        Ok(_) => {
                            self.save_event(&serde_json::json!({
                                "t": "skill_created",
                                "name": sk.name,
                                "steps": tool_seq.len(),
                                "source": sk.source,
                            }));
                        }
                        Err(e) => eprintln!("[sint] авто-создание навыка не удалось: {e}"),
                    }
                }
            }
        }

        Ok(AgentOutcome {
            session_id: self.session.id.clone(),
            done,
            final_text,
            turns: turn,
            tokens: self.session.tokens,
            oracle,
            skill: skill_name,
        })
    }

    /// Дистилляция навыка из успешного транскрипта (путь гермеса: уроки, не лог).
    /// Один LLM-вызов со структурным промптом; mock не тратится, любой сбой —
    /// фолбэк в детерминированную фабрику v2.
    fn distill_skill(
        &mut self,
        prompt: &str,
        tool_seq: &[(String, String, bool)],
        summary: &str,
        sxp_deps: &[(String, String)],
    ) -> sint_skills::Skill {
        let fallback = || Factory::from_transcript(prompt, tool_seq, summary, sxp_deps);
        if self.provider.name() == "mock" || !self.cfg.skill_distill {
            return fallback();
        }
        let trace = tool_seq
            .iter()
            .map(|(t, a, ok)| format!("- {}{}: {}", if *ok { "" } else { "✗ (упал) " }, t, a))
            .collect::<Vec<_>>()
            .join("\n");
        let sxp = if sxp_deps.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nSXP-серверы сессии (в навык — секция «SXP-зависимости» с командой подключения): {}",
                sxp_deps
                    .iter()
                    .map(|(n, c)| format!("{n} ({c})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let req = sint_llm::ChatRequest {
            model: self.provider.model().to_string(),
            system: Some(DISTILL_SYSTEM.into()),
            messages: vec![sint_llm::Message::user(format!(
                "Задача: {prompt}\n\nТрасса инструментов:\n{trace}\n\nИтог: {summary}{sxp}"
            ))],
            tools: vec![],
            temperature: 0.2,
            max_tokens: Some(1200),
            stream: false,
            cache_key: None,
            cache_retention: None,
        };
        match self.provider.chat(&req) {
            Ok(resp) => match parse_distill(&resp.content) {
                Some((name, desc, triggers, instructions, tools))
                    if instructions.chars().count() >= 80 =>
                {
                    let mut s = sint_skills::Skill::new(
                        sint_skills::sanitize_name(&name)
                            .chars()
                            .take(48)
                            .collect::<String>(),
                    );
                    s.description = desc.chars().take(200).collect();
                    s.triggers = triggers
                        .into_iter()
                        .map(|t| t.chars().take(40).collect::<String>())
                        .filter(|t| !t.trim().is_empty())
                        .take(5)
                        .collect();
                    s.instructions = instructions.chars().take(16000).collect();
                    s.tools = tools;
                    s.source = "авто".into();
                    s
                }
                _ => fallback(),
            },
            Err(_) => fallback(),
        }
    }

    /// Записать результат tool-вызова в историю/журнал (общая точка).
    fn finish_tool_call(
        &mut self,
        tc: &sint_llm::ToolCall,
        parse_err: &Option<String>,
        mut result: ToolResult,
        sink: &mut dyn FnMut(AgentEvent),
        tool_seq: &mut Vec<(String, String, bool)>,
    ) {
        if let Some(pe) = parse_err {
            let out = result.output.clone();
            result.output = format!("аргументы модели не JSON ({pe})\n{out}");
        }
        sink(AgentEvent::ToolResult {
            name: tc.name.clone(),
            ok: result.ok,
            output: result.output.chars().take(400).collect(),
        });
        tool_seq.push((
            tc.name.clone(),
            tc.arguments.chars().take(120).collect(),
            result.ok,
        ));
        self.session.messages.push(Message::tool(
            tc.id.clone(),
            tc.name.clone(),
            result.output.clone(),
        ));
        self.save_event(&serde_json::json!({
            "t": "tool",
            "call": {"id": tc.id, "name": tc.name, "arguments": tc.arguments},
            "result": {"ok": result.ok, "output": result.output},
        }));
        // Tool-сообщение обязано попасть и в общий поток msg — иначе resume
        // восстановит историю без результатов инструментов.
        self.save_event(&serde_json::json!({
            "t": "msg",
            "message": serde_json::to_value(self.session.messages.last().unwrap()).unwrap(),
        }));
    }

    /// Субагент: изолированная сессия, та же модель, без task/навыков/SXP/.eml.
    fn run_subagent(
        &mut self,
        args: &serde_json::Value,
        sink: &mut dyn FnMut(AgentEvent),
    ) -> ToolResult {
        let Some(prompt) = args.get("prompt").and_then(|v| v.as_str()) else {
            return ToolResult::err("task: нужен параметр prompt");
        };
        let mut cfg = AgentConfig::new(self.cfg.workspace.clone());
        cfg.max_turns = self.cfg.subagent_max_turns;
        cfg.skills_dir = None;
        cfg.sxp_dir = None;
        cfg.eml_dir = None;
        cfg.approve = false;
        cfg.skill_auto_create = false;
        cfg.depth = self.cfg.depth.saturating_add(1);
        let factory = Arc::clone(&self.factory);
        let mut sub = match Agent::new(cfg, factory, sub_registry(), None) {
            Ok(a) => a,
            Err(e) => return ToolResult::err(format!("task: субагент не создан: {e}")),
        };
        // Субагент молчит внутри, но родителю видны границы и итог.
        sink(AgentEvent::SubagentStart {
            prompt: prompt.to_string(),
            budget: self.cfg.subagent_max_turns,
        });
        match sub.run(prompt, &mut |_| {}) {
            Ok(outcome) => {
                self.session.tokens += outcome.tokens;
                sink(AgentEvent::SubagentDone {
                    done: outcome.done,
                    turns: outcome.turns,
                    tokens: outcome.tokens,
                });
                self.save_event(&serde_json::json!({
                    "t": "subagent",
                    "session": outcome.session_id,
                    "done": outcome.done,
                    "turns": outcome.turns,
                    "final": outcome.final_text,
                }));
                if outcome.done {
                    ToolResult::ok(format!("SUBAGENT: {}", outcome.final_text))
                } else {
                    ToolResult::err(format!(
                        "SUBAGENT не завершил за {} ходов; частичный итог: {}",
                        outcome.turns, outcome.final_text
                    ))
                }
            }
            Err(e) => ToolResult::err(format!("task: субагент упал: {e}")),
        }
    }
}

// ━━━━━━━━━━ SXP-мост ━━━━━━━━━━

/// Инструмент-мост: внешний SXP-сервер как обычный инструмент реестра.
/// Схема подтягивается лениво (первый вызов), invoke — через реестр.
struct SxpBridgeTool {
    server: String,
    /// Полное имя инструмента в реестре агента: sxp_<сервер>_<инструмент>.
    bridged: String,
    tool: String,
    summary: String,
    reg: Arc<Mutex<SxpRegistry>>,
}

impl SxpBridgeTool {
    fn new(server: &str, stub: sint_sxp::ToolStub, reg: Arc<Mutex<SxpRegistry>>) -> Self {
        Self {
            bridged: format!("sxp_{server}_{}", stub.name),
            tool: stub.name,
            summary: stub.summary,
            server: server.to_string(),
            reg,
        }
    }
}

impl Tool for SxpBridgeTool {
    fn name(&self) -> &str {
        &self.bridged
    }

    fn description(&self) -> &str {
        &self.summary
    }

    fn parameters(&self) -> serde_json::Value {
        // Ленивая схема: при первом её запросе тянем с сервера (только он
        // попадёт в контекст — активация по требованию).
        match self
            .reg
            .lock()
            .expect("sxp lock")
            .ensure_schema(&self.server, &self.tool)
        {
            Ok(schema) => schema,
            Err(_) => serde_json::json!({"type": "object"}),
        }
    }

    fn run(&self, args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        match self
            .reg
            .lock()
            .expect("sxp lock")
            .invoke(&self.server, &self.tool, args)
        {
            Ok(out) => ToolResult::ok(out),
            Err(e) => ToolResult::err(format!("SXP {}/{}: {e}", self.server, self.tool)),
        }
    }
}

/// Системный промпт дистилляции навыка: уроки, не лог (стандарт гермеса).
const DISTILL_SYSTEM: &str = r#"Ты дистиллируешь успешный опыт агента в переиспользуемый навык. Верни ТОЛЬКО JSON: {"name": "kebab-имя до 48 символов", "description": "одна строка — что делает", "triggers": ["1-5 подстрок, которые вероятно встретятся в похожем запросе"], "instructions": "тело навыка", "tools": ["использованные инструменты"]}.
Тело навыка — уроки, не лог: секции «Когда применять» (1 строка), «Процедура» (шаги по порядку с рабочими командами), «Подводные камни» (что реально ломалось и как обошли), «Проверка» (как убедиться в успехе). Обобщай повторяемое, не пересказывай транскрипт построчно; не вставляй одноразовые пути/имена, если они не суть приёма; для SXP-инструментов добавь секцию «SXP-зависимости» с командой подключения сервера."#;

/// Разбор ответа дистилляции: первый { … последний } → JSON навыка.
fn parse_distill(text: &str) -> Option<(String, String, Vec<String>, String, Vec<String>)> {
    let s = text.trim();
    let a = s.find('{')?;
    let b = s.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(&s[a..=b]).ok()?;
    let str_arr = |key: &str| -> Vec<String> {
        v.get(key)
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some((
        v.get("name")?.as_str()?.to_string(),
        v.get("description")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        str_arr("triggers"),
        v.get("instructions")?.as_str()?.to_string(),
        str_arr("tools"),
    ))
}

// ━━━━━━━━━━ skill_create: агент сам фиксирует навык (путь гермеса) ━━━━━━━━━━

/// Инструмент создания навыка самим агентом. Субагентам недоступен.
struct SkillCreateToolDef {
    /// Каталог библиотеки навыков.
    dir: Option<std::path::PathBuf>,
}

impl Tool for SkillCreateToolDef {
    fn name(&self) -> &str {
        "skill_create"
    }

    fn description(&self) -> &str {
        "Сохранить проверенный приём как переиспользуемый навык. Тело — уроки, не лог:          секции «Когда применять», «Процедура» (шаги с рабочими командами),          «Подводные камни» (что ломалось и как обошли), «Проверка»; для SXP —          «SXP-зависимости» с командами подключения серверов."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "короткое kebab-имя (до 48 символов)"},
                "description": {"type": "string", "description": "одна строка — что делает навык"},
                "triggers": {"type": "array", "items": {"type": "string"},
                    "description": "1–5 подстрок, вероятно встречающихся в похожем запросе"},
                "instructions": {"type": "string", "description": "тело навыка: уроки, не лог"},
                "tools": {"type": "array", "items": {"type": "string"},
                    "description": "опц.: whitelist инструментов, включая sxp_<сервер>_<тул>"}
            },
            "required": ["name", "description", "triggers", "instructions"]
        })
    }

    fn run(&self, args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        let Some(dir) = &self.dir else {
            return ToolResult::err("skill_create: библиотека навыков недоступна");
        };
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let desc = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let instructions = args
            .get("instructions")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let mut s = sint_skills::Skill::new(sint_skills::sanitize_name(name));
        s.name = s.name.chars().take(48).collect();
        s.description = desc.chars().take(200).collect();
        s.triggers = args
            .get("triggers")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|t| t.chars().take(40).collect::<String>())
                    .filter(|t| !t.trim().is_empty())
                    .take(5)
                    .collect()
            })
            .unwrap_or_default();
        s.instructions = instructions.chars().take(16000).collect();
        s.tools = args
            .get("tools")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        s.source = "агент".into();
        let issues = sint_skills::lint_skill(&s);
        let rejects: Vec<_> = issues
            .iter()
            .filter(|i| i.starts_with("reject"))
            .cloned()
            .collect();
        if !rejects.is_empty() {
            return ToolResult::err(format!("skill_create отклонён: {}", rejects.join("; ")));
        }
        if sint_skills::skill_path(dir, &s.name).exists() {
            return ToolResult::err(format!("навык «{}» уже есть — выберите другое имя", s.name));
        }
        match sint_skills::save(dir, &s) {
            Ok(_) => {
                let warns: Vec<_> = issues
                    .iter()
                    .filter(|i| !i.starts_with("reject"))
                    .cloned()
                    .collect();
                if warns.is_empty() {
                    ToolResult::ok(format!(
                        "навык «{}» сохранён — активируется при совпадении триггеров",
                        s.name
                    ))
                } else {
                    ToolResult::ok(format!(
                        "навык «{}» сохранён; замечания линтера: {}",
                        s.name,
                        warns.join("; ")
                    ))
                }
            }
            Err(e) => ToolResult::err(format!("skill_create: {e}")),
        }
    }
}

// ━━━━━━━━━━ реестры ━━━━━━━━━━

/// Полный набор: core + plan + task (субагенты).
pub fn standard_registry() -> ToolRegistry {
    let mut r = sint_tools::default_registry();
    r.register(Box::new(sint_tools::PlanTool));
    r.register(Box::new(TaskToolDef));
    r
}

/// Набор субагента: только чтение (ТЗ-2.0 §P2) — пишет родитель.
pub fn sub_registry() -> ToolRegistry {
    let mut r = ToolRegistry::new();
    r.register(Box::new(sint_tools::ReadFileTool));
    r.register(Box::new(sint_tools::GlobTool));
    r.register(Box::new(sint_tools::GrepTool));
    r.register(Box::new(sint_tools::ListDirTool));
    r.register(Box::new(sint_tools::OracleTool));
    r.register(Box::new(sint_tools::DoneTool));
    r
}

/// Декларация task для LLM; исполнение перехватывается в Agent::run.
struct TaskToolDef;

impl Tool for TaskToolDef {
    fn name(&self) -> &str {
        "task"
    }
    fn description(&self) -> &str {
        "Делегировать подзадачу субагенту (изолированная сессия, инструменты только для чтения). Вернёт итог."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {"prompt": {"type": "string", "description": "Полное описание подзадачи"}},
            "required": ["prompt"],
            "additionalProperties": false,
        })
    }
    fn run(&self, _args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        ToolResult::err("task исполняется агентом напрямую (это заглушка реестра)")
    }
}

// ━━━━━━━━━━ сессии: список/чтение ━━━━━━━━━━

/// Оценка контекста в токенах: system + определения тулов + история,
/// «байты/4» (та же эвристика, что Usage::estimate). Провайдерская оценка
/// точнее — real usage приходит с каждым ответом и перекрывает эту.
fn ctx_bytes(system: &str, defs: &[sint_llm::ToolDef], msgs: &[Message]) -> usize {
    let mut n = system.len();
    for d in defs {
        n += d.name.len() + d.description.len() + d.parameters.to_string().len();
    }
    for m in msgs {
        n += m.content.len();
        for tc in &m.tool_calls {
            n += tc.id.len() + tc.name.len() + tc.arguments.len();
        }
    }
    n
}

/// Порог авто-компакции: used достиг pct% от бюджета (§P3).
pub fn should_compact(used: u64, budget: u64, pct: u32) -> bool {
    budget > 0 && used.saturating_mul(100) >= budget.saturating_mul(u64::from(pct))
}

/// Хэш канонического префикса запроса: system + инструменты + сообщения.
/// Детерминирован (DefaultHasher): одно и то же содержимое — один хэш.
fn prefix_hash(system: &str, defs: &[sint_llm::ToolDef], msgs: &[Message]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    system.hash(&mut h);
    for d in defs {
        d.name.hash(&mut h);
        d.description.hash(&mut h);
        d.parameters.to_string().hash(&mut h);
    }
    for m in msgs {
        format!("{:?}", m.role).hash(&mut h);
        m.content.hash(&mut h);
        for tc in &m.tool_calls {
            tc.id.hash(&mut h);
            tc.name.hash(&mut h);
            tc.arguments.hash(&mut h);
        }
    }
    h.finish()
}

/// Список сессий в каталоге (для `sint sessions` и webui).
pub fn list_sessions(dir: &std::path::Path) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map_or(false, |x| x == "jsonl"))
        .collect();
    paths.sort();
    for p in paths {
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let id = p
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut created = serde_json::json!(0);
        let mut model = serde_json::json!(null);
        let mut provider = serde_json::json!(null);
        let mut turns = 0u64;
        let mut tokens = 0u64;
        let mut messages = 0usize;
        let mut done = false;
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            match v["t"].as_str() {
                Some("meta") => {
                    created = v["created"].clone();
                    model = v["model"].clone();
                    provider = v["provider"].clone();
                }
                Some("msg") => messages += 1,
                Some("final") => {
                    turns = v["turns"].as_u64().unwrap_or(turns);
                    tokens = v["tokens"].as_u64().unwrap_or(tokens);
                    done = v["done"].as_bool().unwrap_or(false);
                }
                _ => {}
            }
        }
        out.push(serde_json::json!({
            "id": id,
            "created": created,
            "model": model,
            "provider": provider,
            "turns": turns,
            "tokens": tokens,
            "messages": messages,
            "done": done,
        }));
    }
    out
}

/// Прочитать события сессии (для webui).
pub fn read_session(dir: &std::path::Path, id: &str) -> Option<Vec<serde_json::Value>> {
    let path = dir.join(format!("{id}.jsonl"));
    let text = std::fs::read_to_string(path).ok()?;
    let mut evs = Vec::new();
    for line in text.lines() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            evs.push(v);
        }
    }
    Some(evs)
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    #[test]
    fn skill_create_tool_saves_and_rejects() {
        let ws = std::env::temp_dir().join(format!("skill-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let t = SkillCreateToolDef {
            dir: Some(ws.join("skills")),
        };
        let ctx = ToolCtx::new(&ws, 30, 4000);
        let args = serde_json::json!({
            "name": "Deploy Staging!",
            "description": "деплой стейджинга",
            "triggers": ["деплой", "стейджинг"],
            "instructions": "Когда применять: деплой стейджинга.\nПроцедура:\n1. bash ./deploy.sh\nПроверка: curl /healthz → 200"
        });
        let r1 = t.run(&args, &ctx);
        assert!(r1.ok, "{}", r1.output);
        assert!(
            ws.join("skills")
                .join("deploy-staging")
                .join("skill.brev")
                .exists(),
            "имя санитизировано, файл навыка создан"
        );
        // дубль — отказ
        let r2 = t.run(&args, &ctx);
        assert!(!r2.ok, "дубликат должен отклоняться: {}", r2.output);
        // джанк-тело — reject линтера
        let junk = serde_json::json!({
            "name": "junk", "description": "пустышка",
            "triggers": ["джанк"], "instructions": "мало"
        });
        let r3 = t.run(&junk, &ctx);
        assert!(!r3.ok && r3.output.contains("отклонён"), "{}", r3.output);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn parse_distill_reads_json_from_noise() {
        let (name, _d, tr, ins, _t) = parse_distill(
            "Вот навык:\n```json\n{\"name\": \"deploy\", \"description\": \"д\",              \"triggers\": [\"деплой\"], \"instructions\":              \"Когда применять: деплой.\\nПроцедура: bash ./deploy.sh\", \"tools\": [\"bash\"]}\n```",
        )
        .unwrap();
        assert_eq!(name, "deploy");
        assert_eq!(tr, vec!["деплой".to_string()]);
        assert!(ins.contains("Процедура"));
    }

    #[test]
    fn prompt_teaches_skill_create() {
        let p = default_system_prompt();
        assert!(p.contains("skill_create"), "промпт учит создавать навыки");
        assert!(p.contains("уроки, не лог"), "стандарт гермеса в промпте");
    }

    #[test]
    fn platform_aware_and_speaks_words() {
        let p = default_system_prompt();
        if cfg!(windows) {
            assert!(
                p.contains("PowerShell"),
                "windows: нет PowerShell-подсказки"
            );
            assert!(p.contains("Get-ChildItem"));
        } else {
            assert!(p.contains("bash"), "unix: нет bash");
        }
        // правило «отвечать словами, не только утилитами»
        assert!(p.contains("Говори с человеком"));
        assert!(p.contains("молчаливых вызовов подряд — плохо"));
        assert!(p.contains("done {summary}"));
        assert!(p.contains("агент SINT-OS"));
        assert_eq!(DEFAULT_SYSTEM_PROMPT, super::DEFAULT_SYSTEM_PROMPT_UNIX);
    }
}
