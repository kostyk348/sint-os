//! sint-actors — рой акторов SINT-OS (ТЗ §4.2).
//!
//! Роли: `Mutator` (генерирует кандидат-изменение), `Adversary` (ищет
//! контрпримеры), `Refiner` (улучшает метрики), `Architect` (формализует
//! задачу в контракт), `Historian` (индексирует .eml-цепочки и
//! кристаллизует повторяющиеся шаги).
//!
//! Воркер — реализация `Worker`: скриптовый (детерминированный демо-воркер
//! без LLM) или LLM (OpenAI-совместимый API; HTTP через curl, см. llm.rs).
//! Выход любого воркера — BREV-узлы: `(patch …)` / `(new-file …)` — либо
//! заметки `(note …)`.

pub mod historian;
pub mod llm;
pub mod scripted;

pub use historian::Historian;
pub use llm::{LlmConfig, LlmWorker};
pub use scripted::ScriptedMutator;

use sint_brev::Node;
use sint_contracts::Contract;

/// Роль актора.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Architect,
    Mutator,
    Adversary,
    Refiner,
    Historian,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Architect => "ARCHITECT",
            Role::Mutator => "MUTATOR",
            Role::Adversary => "ADVERSARY",
            Role::Refiner => "REFINER",
            Role::Historian => "HISTORIAN",
        }
    }
}

/// Запись истории попыток (входит в срез контекста).
#[derive(Clone, Debug)]
pub struct HistoryItem {
    pub attempt: u32,
    pub stage: String,
    pub summary: String,
}

/// Запрос на генерацию кандидата.
pub struct GenRequest<'a> {
    pub role: Role,
    pub contract: &'a Contract,
    /// Отрисованный DSO-срез (цель, границы, артефакт, ошибка, Tabu).
    pub context: &'a str,
    /// Номер попытки (с 1).
    pub attempt: u32,
    pub history: &'a [HistoryItem],
    /// Ширина луча, если регулятор потребовал ветвление.
    pub beam: u32,
}

/// Выход актора.
#[derive(Clone, Debug, PartialEq)]
pub enum ActorOutput {
    /// BREV-узлы патч-уровня: `(patch …)` и/или `(new-file …)`.
    Nodes(Vec<Node>),
    /// Заметки (отчёт Adversary, знания Historian и т.п.).
    Notes(String),
}

/// Ошибка актора.
#[derive(Clone, Debug)]
pub enum ActorError {
    /// Не удалось достучаться до модели/API.
    Transport(String),
    /// Ответ не разбирается как BREV (после одной ретрансляции с диагностикой).
    Syntax(String),
    /// Модель отказалась работать / пустой ответ.
    Refused(String),
}

impl std::fmt::Display for ActorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActorError::Transport(m) => write!(f, "транспорт: {m}"),
            ActorError::Syntax(m) => write!(f, "синтаксис ответа: {m}"),
            ActorError::Refused(m) => write!(f, "отказ: {m}"),
        }
    }
}

/// Воркер — любой источник кандидатов.
pub trait Worker: Send {
    fn name(&self) -> &str;
    /// Уровень каскада (0 — дешёвые/локальные, выше — сильные модели).
    fn tier(&self) -> u32;
    fn act(&mut self, req: &GenRequest) -> Result<ActorOutput, ActorError>;
    /// Накопленный расход токенов (оценка).
    fn tokens(&self) -> u64;
}

/// Собрать скриптовый воркер по ссылке `scripted://demo`.
pub fn build_worker_by_ref(
    r: &sint_contracts::WorkerRef,
    llm: Option<&LlmConfig>,
    default_role: Role,
) -> Option<Box<dyn Worker>> {
    let s = &r.0;
    if let Some(model) = s.strip_prefix("scripted://") {
        match model {
            "demo" => return Some(Box::new(ScriptedMutator::new())),
            _ => return None,
        }
    }
    if let Some(rest) = s.strip_prefix("api://") {
        let cfg = llm.cloned().unwrap_or_else(|| LlmConfig::from_env());
        let (model, base) = match rest.split_once('@') {
            Some((m, b)) => (m.to_string(), b.to_string()),
            None => (cfg.model.clone(), cfg.base_url.clone()),
        };
        let cfg = LlmConfig {
            model,
            base_url: base,
            ..cfg
        };
        match LlmWorker::new(default_role, cfg) {
            Ok(w) => return Some(Box::new(w)),
            Err(e) => {
                eprintln!("[sint] LLM-воркер недоступен: {e}");
                return None;
            }
        }
    }
    None
}

/// Скелет контракта от Архитектора: детерминированная заготовка под цель.
pub fn architect_template(goal: &str) -> String {
    let goal = goal.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"(contract (id "draft")
  (goal "{goal}")
  (artifact (kind code) (language python) (path "out/main.py"))
  (invariant (must-contain "def main"))
  (oracle (pytest "tests/test_main.py"))
  (budget (max-steps 16) (max-seconds 600) (max-tokens 50000))
  (workers (mutator "scripted://demo")))
; Скелет от Архитектора: заполните оракулы/инварианты под задачу."#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn architect_template_contains_goal() {
        let c = architect_template("Сумма чётных чисел");
        let parsed = sint_contracts::parse(&c).expect("скелет должен быть валидным контрактом");
        assert!(parsed.goal.contains("Сумма чётных чисел"));
    }

    #[test]
    fn refs_dispatch() {
        let w = build_worker_by_ref(
            &sint_contracts::WorkerRef("scripted://demo".into()),
            None,
            Role::Mutator,
        );
        assert!(w.is_some());
        let w = build_worker_by_ref(
            &sint_contracts::WorkerRef("unknown://x".into()),
            None,
            Role::Mutator,
        );
        assert!(w.is_none());
    }
}
