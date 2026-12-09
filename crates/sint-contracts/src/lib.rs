//! sint-contracts — разбор контрактов UGS/ACP (уровень L4 по ТЗ).
//!
//! Контракт задаётся в BREV и описывает: цель, целевой артефакт, входы,
//! инварианты (границы контракта), оракулы (ступени проверки), бюджет и
//! план воркеров (каскад моделей для эскалации).
//!
//! ```text
//! (contract (id "demo-primes")
//!   (goal "Реализовать solve(n) — разложение на простые множители")
//!   (artifact (kind code) (language python) (path "out/solve.py"))
//!   (input (path "tests/test_solve.py") (content "…"))
//!   (invariant (must-contain "def solve"))
//!   (invariant (must-not-contain "eval("))
//!   (oracle (pytest "tests/test_solve.py"))
//!   (oracle (command "python3 -m py_compile out/solve.py" (stage fast)))
//!   (oracle (metric (max-lines 60)))
//!   (budget (max-steps 12) (max-seconds 120) (max-tokens 20000))
//!   (workers (mutator "scripted://demo")))
//! ```

use serde::Serialize;
use sint_brev::{self, Brev};
use std::fmt;

/// Тип целевого артефакта (Spec2Artifact: от кода до документов и расчётов).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ArtifactKind {
    Code,
    Lean,
    Config,
    Schema,
    Doc,
    Calc,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ArtifactKind::Code => "code",
            ArtifactKind::Lean => "lean",
            ArtifactKind::Config => "config",
            ArtifactKind::Schema => "schema",
            ArtifactKind::Doc => "doc",
            ArtifactKind::Calc => "calc",
        }
    }
    pub fn parse(s: &str) -> Option<ArtifactKind> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "code" => ArtifactKind::Code,
            "lean" => ArtifactKind::Lean,
            "config" => ArtifactKind::Config,
            "schema" => ArtifactKind::Schema,
            "doc" => ArtifactKind::Doc,
            "calc" => ArtifactKind::Calc,
            _ => return None,
        })
    }
}

/// Описание целевого артефакта.
#[derive(Clone, Debug, Serialize)]
pub struct ArtifactSpec {
    pub kind: ArtifactKind,
    pub language: String,
    pub path: String,
}

/// Вид инварианта (границы контракта, §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum InvKind {
    MustContain,
    MustNotContain,
    Note,
}

/// Инвариант — машинно-проверяемая граница или содержательная пометка.
#[derive(Clone, Debug, Serialize)]
pub struct Invariant {
    pub kind: InvKind,
    pub value: String,
}

/// Ступень Sieve, к которой относится командный оракул.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum StageTag {
    Fast,
    Tests,
    Lean,
}

/// Спецификация оракула (§4.4).
#[derive(Clone, Debug, Serialize)]
pub enum OracleSpec {
    /// pytest-проверка: `python3 -m pytest <path> -x -q` в песочнице.
    Pytest {
        path: String,
    },
    /// Произвольная команда без shell (argv после разбиения по пробелам).
    Command {
        argv: Vec<String>,
        expect_exit: i32,
        timeout_s: u64,
        stage: StageTag,
    },
    /// Формальная проверка Lean 4: `lean <path>`.
    Lean {
        path: String,
    },
    /// Метрики артефакта: ограничения на размер.
    Lines {
        max: usize,
    },
    Bytes {
        max: usize,
    },
}

impl OracleSpec {
    /// Человекочитаемый идентификатор оракула (в журнал/gui).
    pub fn describe(&self) -> String {
        match self {
            OracleSpec::Pytest { path } => format!("pytest {path}"),
            OracleSpec::Command { argv, .. } => argv.join(" "),
            OracleSpec::Lean { path } => format!("lean {path}"),
            OracleSpec::Lines { max } => format!("метрика: строк ≤ {max}"),
            OracleSpec::Bytes { max } => format!("метрика: байт ≤ {max}"),
        }
    }
}

/// Бюджет прогона (экономия токенов/времени/денег, §1.2).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Budget {
    pub max_steps: u32,
    pub max_seconds: u64,
    pub max_tokens: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_steps: 16,
            max_seconds: 600,
            max_tokens: 50_000,
        }
    }
}

/// Ссылка на воркера: `scripted://demo` или `api://model@base_url`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WorkerRef(pub String);

/// План воркеров по ролям; порядок = порядок эскалации.
#[derive(Clone, Debug, Default, Serialize)]
pub struct WorkerPlan {
    pub mutator: Vec<WorkerRef>,
    pub adversary: Vec<WorkerRef>,
    pub refiner: Vec<WorkerRef>,
}

/// Контракт ACP/UGS.
#[derive(Clone, Debug, Serialize)]
pub struct Contract {
    pub id: String,
    pub goal: String,
    pub artifact: ArtifactSpec,
    /// Входные материалы: (путь, содержимое) — попадают в песочницу и срез.
    pub inputs: Vec<(String, String)>,
    pub invariants: Vec<Invariant>,
    pub oracles: Vec<OracleSpec>,
    pub budget: Budget,
    pub workers: WorkerPlan,
    /// Исходный BREV-текст (сохраняется в SPEC-сообщение ваулта).
    pub raw_brev: String,
}

#[derive(Debug)]
pub enum ContractError {
    Parse(sint_brev::ParseError),
    Validation(String),
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractError::Parse(e) => write!(f, "контракт: {e}"),
            ContractError::Validation(m) => write!(f, "контракт: {m}"),
        }
    }
}
impl std::error::Error for ContractError {}

/// Разобрать контракт из BREV-исходника.
pub fn parse(src: &str) -> Result<Contract, ContractError> {
    let items = sint_brev::parse(src).map_err(ContractError::Parse)?;
    let root = items
        .iter()
        .find(|v| v.head() == Some("contract"))
        .ok_or_else(|| ContractError::Validation("не найден узел (contract …)".into()))?;
    let l = root.list().expect("contract — список");

    let id = sint_brev::section_str(l, "id")
        .ok_or_else(|| ContractError::Validation("нет (id \"…\")".into()))?;
    let goal = sint_brev::section_str(l, "goal")
        .ok_or_else(|| ContractError::Validation("нет (goal \"…\")".into()))?;

    let artifact = sint_brev::section(l, "artifact")
        .ok_or_else(|| ContractError::Validation("нет (artifact …)".into()))?;
    let kind = sint_brev::section_str(artifact, "kind")
        .and_then(|k| ArtifactKind::parse(&k))
        .ok_or_else(|| ContractError::Validation("artifact: неизвестный (kind …)".into()))?;
    let language = sint_brev::section_str(artifact, "language").unwrap_or_default();
    let path = sint_brev::section_str(artifact, "path")
        .ok_or_else(|| ContractError::Validation("artifact: нет (path \"…\")".into()))?;

    let mut inputs = Vec::new();
    for v in l {
        if let Some(il) = v.list() {
            if il.first().and_then(|b| b.atom()) == Some("input") {
                let p = sint_brev::section_str(il, "path")
                    .ok_or_else(|| ContractError::Validation("input: нет (path \"…\")".into()))?;
                let c = sint_brev::section_str(il, "content").unwrap_or_default();
                inputs.push((p, c));
            }
        }
    }

    let mut invariants = Vec::new();
    for v in l {
        if let Some(il) = v.list() {
            if il.first().and_then(|b| b.atom()) == Some("invariant") {
                if let Some(mc) = sint_brev::section_str(il, "must-contain") {
                    invariants.push(Invariant {
                        kind: InvKind::MustContain,
                        value: mc,
                    });
                }
                if let Some(mn) = sint_brev::section_str(il, "must-not-contain") {
                    invariants.push(Invariant {
                        kind: InvKind::MustNotContain,
                        value: mn,
                    });
                }
                if let Some(note) = sint_brev::section_str(il, "note") {
                    invariants.push(Invariant {
                        kind: InvKind::Note,
                        value: note,
                    });
                }
            }
        }
    }

    let mut oracles = Vec::new();
    for v in l {
        let Some(ol) = v.list() else { continue };
        match ol.first().and_then(|b| b.atom()) {
            Some("oracle") => {
                let inner = &ol[1..];
                if let Some(p) = sint_brev::section_str(inner, "pytest") {
                    oracles.push(OracleSpec::Pytest { path: p });
                    continue;
                }
                if let Some(p) = sint_brev::section_str(inner, "lean") {
                    oracles.push(OracleSpec::Lean { path: p });
                    continue;
                }
                if let Some(cmd_body) = sint_brev::section(inner, "command") {
                    let cmd = cmd_body
                        .get(1)
                        .and_then(|v| match v {
                            Brev::Str(s) | Brev::Atom(s) => Some(s.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let argv: Vec<String> = cmd.split_whitespace().map(|s| s.to_string()).collect();
                    if argv.is_empty() {
                        return Err(ContractError::Validation(
                            "oracle: пустая (command \"…\")".into(),
                        ));
                    }
                    // Параметры лежат внутри подсписка (command "…" (expect-exit 0) …).
                    let expect_exit =
                        sint_brev::section_num(cmd_body, "expect-exit").unwrap_or(0.0) as i32;
                    let timeout_s =
                        sint_brev::section_num(cmd_body, "timeout").unwrap_or(60.0) as u64;
                    let stage = sint_brev::section_str(cmd_body, "stage")
                        .map(|s| match s.as_str() {
                            "fast" => StageTag::Fast,
                            "lean" => StageTag::Lean,
                            _ => StageTag::Tests,
                        })
                        .unwrap_or(StageTag::Tests);
                    oracles.push(OracleSpec::Command {
                        argv,
                        expect_exit,
                        timeout_s,
                        stage,
                    });
                    continue;
                }
                if let Some(ml) = sint_brev::section(inner, "metric") {
                    if let Some(max) = sint_brev::section_num(ml, "max-lines") {
                        oracles.push(OracleSpec::Lines { max: max as usize });
                    }
                    if let Some(max) = sint_brev::section_num(ml, "max-bytes") {
                        oracles.push(OracleSpec::Bytes { max: max as usize });
                    }
                    continue;
                }
                return Err(ContractError::Validation(
                    "oracle: неизвестная форма — ждали pytest/lean/command/metric".into(),
                ));
            }
            _ => {}
        }
    }
    if oracles.is_empty() {
        return Err(ContractError::Validation("нет ни одного оракула".into()));
    }

    let budget = sint_brev::section(l, "budget")
        .map(|bl| Budget {
            max_steps: sint_brev::section_num(bl, "max-steps")
                .map(|v| v as u32)
                .unwrap_or(16),
            max_seconds: sint_brev::section_num(bl, "max-seconds")
                .map(|v| v as u64)
                .unwrap_or(600),
            max_tokens: sint_brev::section_num(bl, "max-tokens")
                .map(|v| v as u64)
                .unwrap_or(50_000),
        })
        .unwrap_or_default();

    let mut workers = WorkerPlan::default();
    if let Some(wl) = sint_brev::section(l, "workers") {
        for v in wl {
            if let Some(role) = v.list() {
                match role.first().and_then(|b| b.atom()) {
                    Some("mutator") => {
                        workers.mutator = refs_of(role);
                    }
                    Some("adversary") => workers.adversary = refs_of(role),
                    Some("refiner") => workers.refiner = refs_of(role),
                    _ => {}
                }
            }
        }
    }
    if workers.mutator.is_empty() {
        workers.mutator = vec![WorkerRef("scripted://demo".into())];
    }

    Ok(Contract {
        id,
        goal,
        artifact: ArtifactSpec {
            kind,
            language,
            path,
        },
        inputs,
        invariants,
        oracles,
        budget,
        workers,
        raw_brev: src.to_string(),
    })
}

fn refs_of(role: &[Brev]) -> Vec<WorkerRef> {
    role.iter()
        .skip(1)
        .filter_map(|v| match v {
            Brev::Str(s) | Brev::Atom(s) => Some(WorkerRef(s.clone())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = r#"(contract (id "demo-primes")
  (goal "Разложение на простые множители; solve(1) == []")
  (artifact (kind code) (language python) (path "out/solve.py"))
  (input (path "tests/test_solve.py") (content "def test_x(): pass"))
  (invariant (must-contain "def solve"))
  (invariant (must-not-contain "eval("))
  (oracle (pytest "tests/test_solve.py"))
  (oracle (metric (max-lines 60)))
  (budget (max-steps 12) (max-seconds 120) (max-tokens 20000))
  (workers (mutator "scripted://demo")))"#;

    #[test]
    fn parse_demo_contract() {
        let c = parse(DEMO).expect("контракт");
        assert_eq!(c.id, "demo-primes");
        assert_eq!(c.artifact.kind, ArtifactKind::Code);
        assert_eq!(c.artifact.path, "out/solve.py");
        assert_eq!(c.inputs.len(), 1);
        assert_eq!(c.invariants.len(), 2);
        assert_eq!(c.oracles.len(), 2);
        assert_eq!(c.budget.max_steps, 12);
        assert_eq!(c.workers.mutator.len(), 1);
        assert_eq!(c.workers.mutator[0].0, "scripted://demo");
    }

    #[test]
    fn command_oracle_defaults_and_stage() {
        let src = r#"(contract (id "t")
  (goal "g")
  (artifact (kind config) (language toml) (path "conf.toml"))
  (oracle (command "cargo check" (expect-exit 0) (timeout 30) (stage fast))))"#;
        let c = parse(src).unwrap();
        match &c.oracles[0] {
            OracleSpec::Command {
                argv,
                expect_exit,
                timeout_s,
                stage,
            } => {
                assert_eq!(
                    argv.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                    vec!["cargo", "check"]
                );
                assert_eq!(*expect_exit, 0);
                assert_eq!(*timeout_s, 30);
                assert_eq!(*stage, StageTag::Fast);
            }
            _ => panic!("не Command"),
        }
    }

    #[test]
    fn missing_goal_is_validation_error() {
        let src =
            r#"(contract (id "t") (artifact (kind code) (path "a.py")) (oracle (pytest "t.py")))"#;
        let err = parse(src).unwrap_err();
        assert!(matches!(err, ContractError::Validation(_)));
    }

    #[test]
    fn defaults_applied() {
        let src = r#"(contract (id "t")
  (goal "g")
  (artifact (kind doc) (language md) (path "doc.md"))
  (oracle (metric (max-bytes 100))))"#;
        let c = parse(src).unwrap();
        assert_eq!(c.budget.max_steps, 16, "дефолтный бюджет");
        assert_eq!(
            c.workers.mutator[0].0, "scripted://demo",
            "дефолтный воркер"
        );
    }
}
