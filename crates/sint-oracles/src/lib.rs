//! sint-oracles — конвейер оракулов (Oracle Sieve, ТЗ §4.4).
//!
//! Ступени от быстрых к тяжёлым, остановка на первом провале (экономия
//! дорогих шагов):
//! 1. `Syntax`    — повторный разбор BREV-ответа актора;
//! 2. `Tabu`      — BLAKE3-хэш патча в Tabu-списке (мгновенно);
//! 3. `Boundary`  — инварианты must-contain / must-not-contain;
//! 4. `Fast`      — быстрые команды (линт/компиляция/схема);
//! 5. `Tests`     — pytest и другие тестовые команды;
//! 6. `Lean`      — формальная проверка `lean <файл>`;
//! 7. `Metrics`   — метрики артефакта (строки/байты).
//!
//! Команды исполняются в сэндбоксе (временное рабочее дерево) без shell:
//! argv-список, тайм-аут, ограничение объёма вывода.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sint_brev::{Node, ParseError};
use sint_contracts::{InvKind, Invariant, OracleSpec, StageTag};
use sint_homeo::Tabu;

/// Ступень Sieve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Syntax,
    Tabu,
    Boundary,
    Fast,
    Tests,
    Lean,
    Metrics,
}

impl Stage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Stage::Syntax => "SYNTAX",
            Stage::Tabu => "TABU",
            Stage::Boundary => "BOUNDARY",
            Stage::Fast => "FAST",
            Stage::Tests => "TESTS",
            Stage::Lean => "LEAN",
            Stage::Metrics => "METRICS",
        }
    }
}

/// Вердикт одного оракула.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub stage: Stage,
    pub oracle_id: String,
    pub pass: bool,
    pub summary: String,
    pub detail: Option<String>,
    pub cost_ms: u64,
}

impl Verdict {
    fn ok(stage: Stage, oracle_id: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            stage,
            oracle_id: oracle_id.into(),
            pass: true,
            summary: summary.into(),
            detail: None,
            cost_ms: 0,
        }
    }
    fn fail(
        stage: Stage,
        oracle_id: impl Into<String>,
        summary: impl Into<String>,
        detail: Option<String>,
    ) -> Self {
        Self {
            stage,
            oracle_id: oracle_id.into(),
            pass: false,
            summary: summary.into(),
            detail,
            cost_ms: 0,
        }
    }
}

/// Файл артефакта-кандидата (после применения патча).
#[derive(Clone, Debug)]
pub struct ArtifactFile {
    pub path: String,
    pub content: String,
}

/// Среда исполнения оракулов.
pub struct OracleEnv<'a> {
    pub invariants: &'a [Invariant],
    pub specs: &'a [OracleSpec],
    pub tabu: &'a Tabu,
    /// Временное рабочее дерево с материализованными артефактом и входами.
    pub workdir: &'a Path,
}

/// Кандидат на проверку.
pub struct Candidate<'a> {
    /// Сырой BREV-ответ актора (если был) — для ступени Syntax.
    pub brev_raw: Option<&'a str>,
    /// Байты патча (для Tabu-хэша).
    pub patch_bytes: &'a [u8],
    /// Разобранные патч-узлы.
    pub nodes: &'a [Node],
    /// Материализованный артефакт-сет после применения патча.
    pub files: &'a [ArtifactFile],
}

/// Результат прогона Sieve: остановлен на первом провале.
pub struct SieveResult {
    pub verdicts: Vec<Verdict>,
    /// Есть ли проваленная ступень.
    pub failed: bool,
}

impl SieveResult {
    pub fn first_fail(&self) -> Option<&Verdict> {
        self.verdicts.iter().find(|v| !v.pass)
    }
    /// Потери шага: доля проваленных среди выполненных ступеней.
    pub fn loss(&self) -> f64 {
        if self.verdicts.is_empty() {
            return 1.0;
        }
        let fails = self.verdicts.iter().filter(|v| !v.pass).count();
        fails as f64 / self.verdicts.len() as f64
    }
    /// Краткое описание провала для журнала и среза контекста.
    pub fn fail_summary(&self) -> Option<String> {
        self.first_fail().map(|v| {
            let mut s = format!("{} [{}]: {}", v.stage.as_str(), v.oracle_id, v.summary);
            if let Some(d) = &v.detail {
                let tail: String = d
                    .chars()
                    .rev()
                    .take(600)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                s.push_str("\n");
                s.push_str(&tail);
            }
            s
        })
    }
}

/// Sieve — упорядоченный набор ступеней.
pub struct Sieve;

impl Sieve {
    /// Прогнать ступени в порядке `Stage`, остановиться на первом провале.
    pub fn run(cand: &Candidate, env: &OracleEnv) -> SieveResult {
        let mut verdicts = Vec::new();

        // 1. Синтаксис BREV.
        if let Some(raw) = cand.brev_raw {
            let v = syntax_check(raw);
            let failed = !v.pass;
            verdicts.push(v);
            if failed {
                return SieveResult {
                    verdicts,
                    failed: true,
                };
            }
        }

        // 2. Tabu-хэш.
        let v = tabu_check(cand.patch_bytes, env.tabu);
        let failed = !v.pass;
        verdicts.push(v);
        if failed {
            return SieveResult {
                verdicts,
                failed: true,
            };
        }

        // 3. Границы контракта.
        let v = boundary_check(env.invariants, cand.files);
        let failed = !v.pass;
        verdicts.push(v);
        if failed {
            return SieveResult {
                verdicts,
                failed: true,
            };
        }

        // 4-6. Командные ступени в порядке, заданном контрактом.
        for spec in env.specs {
            let v = match spec {
                OracleSpec::Command { .. }
                | OracleSpec::Pytest { .. }
                | OracleSpec::Lean { .. } => command_check(spec, env.workdir),
                OracleSpec::Lines { .. } | OracleSpec::Bytes { .. } => {
                    metrics_check(spec, cand.files)
                }
            };
            let failed = !v.pass;
            verdicts.push(v);
            if failed {
                return SieveResult {
                    verdicts,
                    failed: true,
                };
            }
        }

        SieveResult {
            verdicts,
            failed: false,
        }
    }
}

fn syntax_check(raw: &str) -> Verdict {
    match sint_brev::parse(raw) {
        Ok(items) if !items.is_empty() => Verdict::ok(
            Stage::Syntax,
            "brev-parse",
            format!("BREV ok: {} узлов", items.len()),
        ),
        Ok(_) => Verdict::fail(
            Stage::Syntax,
            "brev-parse",
            "BREV пуст",
            Some("актор вернул ноль узлов".into()),
        ),
        Err(e @ ParseError { .. }) => Verdict::fail(
            Stage::Syntax,
            "brev-parse",
            "синтаксическая ошибка BREV",
            Some(format!("{e}")),
        ),
    }
}

fn tabu_check(patch_bytes: &[u8], tabu: &Tabu) -> Verdict {
    if tabu.is_forbidden(patch_bytes) {
        Verdict::fail(
            Stage::Tabu,
            "tabu-hash",
            "повтор запрещённого патча (Tabu-список)",
            Some("идентичный кандидат уже отвергнут; предложить иной подход".into()),
        )
    } else {
        Verdict::ok(Stage::Tabu, "tabu-hash", "патч не в Tabu")
    }
}

fn boundary_check(invariants: &[Invariant], files: &[ArtifactFile]) -> Verdict {
    let all_text: String = files
        .iter()
        .map(|f| format!("--{}\n{}", f.path, f.content))
        .collect::<Vec<_>>()
        .join("\n");
    for inv in invariants {
        match inv.kind {
            InvKind::MustContain => {
                if !all_text.contains(&inv.value) {
                    return Verdict::fail(
                        Stage::Boundary,
                        "invariant-must-contain",
                        format!("артефакт не содержит {:?}", inv.value),
                        None,
                    );
                }
            }
            InvKind::MustNotContain => {
                if all_text.contains(&inv.value) {
                    return Verdict::fail(
                        Stage::Boundary,
                        "invariant-must-not-contain",
                        format!("артефакт содержит запрещённое {:?}", inv.value),
                        None,
                    );
                }
            }
            InvKind::Note => {}
        }
    }
    Verdict::ok(Stage::Boundary, "invariants", "границы контракта соблюдены")
}

fn command_check(spec: &OracleSpec, workdir: &Path) -> Verdict {
    let (argv, expect_exit, timeout_s, stage, oracle_id) = match spec {
        OracleSpec::Pytest { path } => (
            vec![
                "python3".to_string(),
                "-m".to_string(),
                "pytest".to_string(),
                "-x".to_string(),
                "-q".to_string(),
                path.clone(),
            ],
            0,
            120,
            Stage::Tests,
            "pytest",
        ),
        OracleSpec::Lean { path } => (
            vec!["lean".to_string(), path.clone()],
            0,
            300,
            Stage::Lean,
            "lean4",
        ),
        OracleSpec::Command {
            argv,
            expect_exit,
            timeout_s,
            stage,
        } => (
            argv.clone(),
            *expect_exit,
            *timeout_s,
            match stage {
                StageTag::Fast => Stage::Fast,
                StageTag::Tests => Stage::Tests,
                StageTag::Lean => Stage::Lean,
            },
            "command",
        ),
        _ => unreachable!(),
    };

    let started = Instant::now();
    let (code, output, timed_out) = run_argv(&argv, workdir, timeout_s);
    let cost_ms = started.elapsed().as_millis() as u64;
    let mut v = if timed_out {
        Verdict::fail(
            stage,
            oracle_id,
            format!("тайм-аут {timeout_s}s: {}", argv.join(" ")),
            Some(output),
        )
    } else if code == expect_exit {
        Verdict::ok(stage, oracle_id, format!("{} — код 0", argv.join(" ")))
    } else {
        Verdict::fail(
            stage,
            oracle_id,
            format!("{} — код {}", argv.join(" "), code),
            Some(output),
        )
    };
    v.cost_ms = cost_ms;
    v
}

fn metrics_check(spec: &OracleSpec, files: &[ArtifactFile]) -> Verdict {
    let target = target_file(files);
    match spec {
        OracleSpec::Lines { max } => {
            let lines = target.content.lines().count();
            if lines > *max {
                Verdict::fail(
                    Stage::Metrics,
                    "max-lines",
                    format!("строк {lines} > лимита {max}"),
                    None,
                )
            } else {
                Verdict::ok(
                    Stage::Metrics,
                    "max-lines",
                    format!("строк {lines} ≤ {max}"),
                )
            }
        }
        OracleSpec::Bytes { max } => {
            let bytes = target.content.len();
            if bytes > *max {
                Verdict::fail(
                    Stage::Metrics,
                    "max-bytes",
                    format!("байт {bytes} > лимита {max}"),
                    None,
                )
            } else {
                Verdict::ok(Stage::Metrics, "max-bytes", format!("байт {bytes} ≤ {max}"))
            }
        }
        _ => unreachable!(),
    }
}

fn target_file(files: &[ArtifactFile]) -> &ArtifactFile {
    // Целевой артефакт: последний добавленный файл (или первый, если один).
    files.last().unwrap_or_else(|| {
        static EMPTY: std::sync::OnceLock<ArtifactFile> = std::sync::OnceLock::new();
        EMPTY.get_or_init(|| ArtifactFile {
            path: String::new(),
            content: String::new(),
        })
    })
}

/// Запуск argv в рабочем каталоге без shell, с тайм-аутом и лимитом вывода.
pub fn run_argv(argv: &[String], cwd: &Path, timeout_s: u64) -> (i32, String, bool) {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Очищаем среду от секретов: оракулу нужны только пути и язык.
    cmd.env_clear();
    cmd.env("PATH", std::env::var("PATH").unwrap_or_default());
    cmd.env("HOME", cwd.display().to_string());
    cmd.env("LANG", "C.UTF-8");
    cmd.env("PYTHONHASHSEED", "0");

    let started = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return (
                -1,
                format!("не удалось запустить {:?}: {e}", argv[0]),
                false,
            )
        }
    };
    let deadline = Duration::from_secs(timeout_s);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (-1, "процесс убит по тайм-ауту".into(), true);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return (-1, format!("ошибка ожидания процесса: {e}"), false),
        }
    }
    let mut output = String::new();
    if let Some(mut so) = child.stdout.take() {
        use std::io::Read as _;
        let mut buf = String::new();
        let _ = so.read_to_string(&mut buf);
        output.push_str(&buf);
    }
    if let Some(mut se) = child.stderr.take() {
        use std::io::Read as _;
        let mut buf = String::new();
        let _ = se.read_to_string(&mut buf);
        output.push_str(&buf);
    }
    let code = child
        .try_wait()
        .ok()
        .flatten()
        .map(|st| st.code().unwrap_or(-1))
        .unwrap_or(-1);
    let code_final = if code == -1 { -1 } else { code };
    (code_final, truncate_utf8(&output, 4000), false)
}

fn truncate_utf8(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(s.chars().count() - max_chars).collect()
    }
}

/// JSON-выжимка вердиктов для части .eml-сообщения.
pub fn verdicts_json(verdicts: &[Verdict]) -> String {
    let items: Vec<serde_json::Value> = verdicts
        .iter()
        .map(|v| {
            serde_json::json!({
                "stage": v.stage.as_str(),
                "oracle": v.oracle_id,
                "pass": v.pass,
                "summary": v.summary,
                "cost_ms": v.cost_ms,
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(content: &str) -> Vec<ArtifactFile> {
        vec![ArtifactFile {
            path: "out/solve.py".into(),
            content: content.into(),
        }]
    }

    #[test]
    fn boundary_must_and_must_not() {
        let invs = vec![
            Invariant {
                kind: InvKind::MustContain,
                value: "def solve".into(),
            },
            Invariant {
                kind: InvKind::MustNotContain,
                value: "eval(".into(),
            },
        ];
        let f = files("def solve(n):\n    return []\n");
        let v = boundary_check(&invs, &f);
        assert!(v.pass);

        let bad = files("def solve(n):\n    return eval(\"[]\")\n");
        let v = boundary_check(&invs, &bad);
        assert!(!v.pass);
        assert!(v.summary.contains("запрещённое"));
    }

    #[test]
    fn tabu_stage_blocks_repeat() {
        let mut t = Tabu::new();
        t.forbid(b"same-patch");
        let v = tabu_check(b"same-patch", &t);
        assert!(!v.pass);
        let v = tabu_check(b"other-patch", &t);
        assert!(v.pass);
    }

    #[test]
    fn syntax_stage_reports_error_position() {
        let v = syntax_check("(patch (target \"a\") ");
        assert!(!v.pass);
        let detail = v.detail.unwrap();
        assert!(detail.contains("ошибка BREV"), "{detail}");
    }

    #[test]
    fn metrics_lines_and_bytes() {
        let f = files("a\nb\nc\n");
        let v = metrics_check(&OracleSpec::Lines { max: 2 }, &f);
        assert!(!v.pass);
        let v = metrics_check(&OracleSpec::Lines { max: 3 }, &f);
        assert!(v.pass);
        let v = metrics_check(&OracleSpec::Bytes { max: 3 }, &f);
        assert!(!v.pass);
    }

    #[test]
    fn command_runs_without_shell() {
        let dir = std::env::temp_dir();
        let (code, _, timed_out) = run_argv(
            &[
                "python3".to_string(),
                "-c".to_string(),
                "print('ok')".to_string(),
            ],
            &dir,
            10,
        );
        assert_eq!(code, 0, "python3 доступен в песочнице теста");
        assert!(!timed_out);
    }

    #[test]
    fn command_timeout_kills() {
        let dir = std::env::temp_dir();
        let (code, _, timed_out) = run_argv(
            &[
                "python3".to_string(),
                "-c".to_string(),
                "import time; time.sleep(5)".to_string(),
            ],
            &dir,
            1,
        );
        assert!(timed_out);
        assert_eq!(code, -1);
    }

    #[test]
    fn sieve_stops_at_first_fail() {
        let mut tabu = Tabu::new();
        tabu.forbid(b"x");
        let env = OracleEnv {
            invariants: &[],
            specs: &[],
            tabu: &tabu,
            workdir: &std::env::temp_dir(),
        };
        let cand = Candidate {
            brev_raw: Some("(patch (target \"a\"))"),
            patch_bytes: b"x",
            nodes: &[],
            files: &files(""),
        };
        let r = Sieve::run(&cand, &env);
        assert!(r.failed);
        assert_eq!(
            r.verdicts.len(),
            2,
            "Syntax PASS + Tabu FAIL, дальше не идём"
        );
        assert_eq!(r.verdicts[0].stage, Stage::Syntax);
        assert!(r.verdicts[0].pass);
        assert_eq!(r.verdicts[1].stage, Stage::Tabu);
        assert!(!r.verdicts[1].pass);
    }

    #[test]
    fn sieve_full_pass_and_loss() {
        let tabu = Tabu::new();
        let invs = vec![Invariant {
            kind: InvKind::MustContain,
            value: "def solve".into(),
        }];
        let env = OracleEnv {
            invariants: &invs,
            specs: &[OracleSpec::Lines { max: 10 }],
            tabu: &tabu,
            workdir: &std::env::temp_dir(),
        };
        let cand = Candidate {
            brev_raw: Some(
                "(new-file (path \"out/solve.py\") (content \"def solve(n):\\n    return []\"))",
            ),
            patch_bytes: b"v1",
            nodes: &[],
            files: &files("def solve(n):\n    return []"),
        };
        let r = Sieve::run(&cand, &env);
        assert!(!r.failed);
        assert_eq!(r.loss(), 0.0);
        assert!(r.verdicts.iter().any(|v| v.stage == Stage::Metrics));
    }

    #[test]
    fn loss_fraction() {
        let mut t = Tabu::new();
        t.forbid(b"q");
        let env = OracleEnv {
            invariants: &[],
            specs: &[],
            tabu: &t,
            workdir: &std::env::temp_dir(),
        };
        let cand = Candidate {
            brev_raw: None,
            patch_bytes: b"q",
            nodes: &[],
            files: &files(""),
        };
        let r = Sieve::run(&cand, &env);
        assert!((r.loss() - 1.0).abs() < 1e-9);
    }
}
