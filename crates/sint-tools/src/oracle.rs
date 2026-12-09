//! `oracle` — мост от цикла агента к детерминированному ядру Spec2Artifact:
//! агент в любой момент может прогнать Oracle Sieve по контракту на текущем
//! состоянии файлов workspace и получить вердикты ступеней.

use crate::{arg_str, obj_schema, Tool, ToolCtx, ToolResult};
use serde_json::{json, Value};
use sint_homeo::Tabu;
use sint_oracles::{ArtifactFile, Candidate, OracleEnv, Sieve};

/// Прогнать Sieve по контракту на файлах workspace (общая функция —
/// используется и инструментом, и финальной проверкой агента).
pub fn run_contract_oracle(
    root: &std::path::Path,
    contract: &sint_contracts::Contract,
) -> (bool, Vec<String>) {
    let mut lines = Vec::new();
    // Целевой артефакт: если есть на диске — берём; иначе фиксируем отсутствие.
    let art_path = root.join(&contract.artifact.path);
    let files: Vec<ArtifactFile> = if art_path.exists() {
        match std::fs::read_to_string(&art_path) {
            Ok(content) => vec![ArtifactFile {
                path: contract.artifact.path.clone(),
                content,
            }],
            Err(e) => {
                lines.push(format!(
                    "FAIL: артефакт {} не читается: {e}",
                    contract.artifact.path
                ));
                return (false, lines);
            }
        }
    } else {
        lines.push(format!(
            "FAIL: артефакт {} ещё не создан",
            contract.artifact.path
        ));
        return (false, lines);
    };

    let workdir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            lines.push(format!("FAIL: не удалось создать песочницу: {e}"));
            return (false, lines);
        }
    };
    // Входы контракта кладём рядом — pytest-оракулам нужны тесты.
    for (p, c) in &contract.inputs {
        let dst = workdir.path().join(p);
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(dst, c);
    }
    for f in &files {
        let dst = workdir.path().join(&f.path);
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(dst, &f.content);
    }
    let tabu = Tabu::new();
    let env = OracleEnv {
        invariants: &contract.invariants,
        specs: &contract.oracles,
        tabu: &tabu,
        workdir: workdir.path(),
    };
    let cand = Candidate {
        brev_raw: None,
        patch_bytes: b"agent-oracle",
        nodes: &[],
        files: &files,
    };
    let result = Sieve::run(&cand, &env);
    for v in &result.verdicts {
        lines.push(format!(
            "{} [{}] {} — {}",
            v.stage.as_str(),
            v.oracle_id,
            if v.pass { "PASS" } else { "FAIL" },
            v.summary
        ));
    }
    lines.push(format!(
        "ORACLE: {}",
        if result.failed { "FAIL" } else { "PASS" }
    ));
    (!result.failed, lines)
}

pub struct OracleTool;

impl Tool for OracleTool {
    fn name(&self) -> &str {
        "oracle"
    }
    fn description(&self) -> &str {
        "Прогнать детерминированные оракулы SINT (Oracle Sieve) по BREV-контракту на текущих файлах workspace. Вернёт ступени PASS/FAIL и итог."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({"contract": {"type": "string", "description": "Путь к BREV-контракту относительно workspace"}}),
            &["contract"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(p) = arg_str(args, "contract") else {
            return ToolResult::err("oracle: нужен contract (путь к .brev)");
        };
        let path = match ctx.resolve(&p) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(e),
        };
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => return ToolResult::err(format!("oracle: контракт не читается: {p}: {e}")),
        };
        let contract = match sint_contracts::parse(&src) {
            Ok(c) => c,
            Err(e) => return ToolResult::err(format!("oracle: контракт некорректен: {e}")),
        };
        let (pass, lines) = run_contract_oracle(&ctx.root, &contract);
        ToolResult::ok(lines.join("\n")).with_pass_hint(pass)
    }
}

impl ToolResult {
    /// Помечаем вердикт оракула в выводе — ok остаётся true (инструмент
    /// исполнился; модель сама читает ORACLE: PASS/FAIL).
    fn with_pass_hint(self, _pass: bool) -> Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCtx;
    use std::path::PathBuf;

    fn ws_with(contract: &str, artifact: Option<&str>) -> (tempfile::TempDir, ToolCtx) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("task.brev"), contract).unwrap();
        if let Some(a) = artifact {
            std::fs::write(d.path().join("solve.py"), a).unwrap();
        }
        let ctx = ToolCtx::new(d.path(), 30, 4000);
        (d, ctx)
    }

    const CONTRACT: &str = r#"(contract (id "t")
  (goal "решить")
  (artifact (kind code) (language python) (path "solve.py"))
  (invariant (must-contain "def solve"))
  (invariant (must-not-contain "eval("))
  (oracle (metric (max-lines 40))))"#;

    #[test]
    fn oracle_pass_and_fail() {
        let (_d, ctx) = ws_with(CONTRACT, Some("def solve(n):\n    return []\n"));
        let t = OracleTool;
        let r = t.run(&json!({"contract": "task.brev"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("ORACLE: PASS"), "{}", r.output);
        assert!(r.output.contains("BOUNDARY"));

        let (_d2, ctx2) = ws_with(CONTRACT, Some("return eval('[]')\n"));
        let r = t.run(&json!({"contract": "task.brev"}), &ctx2);
        assert!(r.ok);
        assert!(r.output.contains("ORACLE: FAIL"), "{}", r.output);
        assert!(
            r.output.contains("BOUNDARY") && r.output.contains("FAIL"),
            "стоп на первом нарушенном инварианте (здесь must-contain): {}",
            r.output
        );
    }

    #[test]
    fn oracle_missing_artifact_and_bad_contract() {
        let (_d, ctx) = ws_with(CONTRACT, None);
        let t = OracleTool;
        let r = t.run(&json!({"contract": "task.brev"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("ещё не создан"));

        let (d2, ctx2) = {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join("bad.brev"), "(не контракт)").unwrap();
            let ctx = ToolCtx::new(d.path(), 5, 1000);
            (d, ctx)
        };
        let _ = d2;
        let r = t.run(&json!({"contract": "bad.brev"}), &ctx2);
        assert!(!r.ok);
    }

    #[test]
    fn pytest_oracle_runs_for_real() {
        // Проверяем настоящий pytest-оракул, если python3/pytest доступны.
        // Тесты идут как inputs контракта — оракул материализует их в песочнице.
        let probe = std::process::Command::new("python3")
            .args(["-m", "pytest", "--version"])
            .output();
        let Ok(p) = probe else { return };
        if !p.status.success() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("solve.py"), "def solve(n):\n    return []\n").unwrap();
        let test_py = "import sys, os\nsys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))\nfrom solve import solve\n\ndef test_one():\n    assert solve(1) == []\n";
        std::fs::write(
            d.path().join("task.brev"),
            format!(
                r#"(contract (id "t")
  (goal "g")
  (artifact (kind code) (language python) (path "solve.py"))
  (input (path "tests/test_solve.py") (content "{escaped}"))
  (oracle (pytest "tests/test_solve.py")))"#,
                escaped = test_py
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n")
            ),
        )
        .unwrap();
        let ctx = ToolCtx::new(d.path(), 60, 4000);
        let t = OracleTool;
        let r = t.run(&json!({"contract": "task.brev"}), &ctx);
        assert!(r.output.contains("ORACLE: PASS"), "{}", r.output);
        let _ = PathBuf::new();
    }
}
