//! E2E через собранный бинарник `sint`: полный агентный цикл на
//! mock-провайдере — без сети, без API-ключей, но с настоящим исполнением
//! инструментов (write_file → bash → done) и оракулом контракта.

use std::path::Path;

fn run_sint(ws: &Path, args: &[&str]) -> (i32, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_sint"))
        .args(args)
        .current_dir(ws)
        .output()
        .expect("бинарник sint собран");
    let code = out.status.code().unwrap_or(-1);
    (code, String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn exec_mock_full_cycle_via_binary() {
    let ws = tempfile::tempdir().unwrap();
    let (code, stdout) = run_sint(
        ws.path(),
        &[
            "exec",
            "--mock",
            "--workspace",
            ws.path().to_str().unwrap(),
            "--json",
            "создай и исполни hello.py",
        ],
    );
    assert_eq!(code, 0, "stdout={stdout}");
    assert!(stdout.contains("\"done\":true"), "{stdout}");
    assert!(stdout.contains("\"turns\":3"), "{stdout}");

    // Инструменты исполнялись по-настоящему.
    let artifact = std::fs::read_to_string(ws.path().join("hello.py")).unwrap();
    assert!(artifact.contains("hello from sint"), "{artifact}");

    // Сессия JSONL + зеркало .eml записаны.
    let sessions = ws.path().join(".sint/sessions");
    let n: usize = std::fs::read_dir(&sessions).unwrap().count();
    assert!(n >= 1, "JSONL-сессия должна существовать");
    let eml = ws.path().join(".sint/eml");
    let n: usize = std::fs::read_dir(&eml).unwrap().count();
    assert!(n >= 1, ".eml-зеркало сессии должно существовать");
}

#[test]
fn exec_mock_contract_oracle_gate_pass_and_fail() {
    let contract = |marker: &str| {
        format!(
            r#"(contract (id "e2e")
  (goal "создать hello.py с маркером {marker}")
  (artifact (kind code) (language python) (path "hello.py"))
  (invariant (must-contain "{marker}"))
  (oracle (metric (max-lines 10))))"#
        )
    };

    // Позитив: mock-сценарий пишет hello.py с 'hello from sint' → ORACLE PASS.
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("task.brev"), contract("hello from sint")).unwrap();
    let (code, stdout) = run_sint(
        ws.path(),
        &[
            "exec",
            "--mock",
            "--workspace",
            ws.path().to_str().unwrap(),
            "--contract",
            "task.brev",
            "--quiet",
            "создай hello.py",
        ],
    );
    assert_eq!(code, 0, "stdout={stdout}");
    assert!(stdout.contains("ORACLE PASS"), "{stdout}");

    // Негатив: маркер, которого нет в артефакте → ORACLE FAIL → exit 1.
    let ws2 = tempfile::tempdir().unwrap();
    std::fs::write(ws2.path().join("task.brev"), contract("квантовый-скаляр")).unwrap();
    let (code2, stdout2) = run_sint(
        ws2.path(),
        &[
            "exec",
            "--mock",
            "--workspace",
            ws2.path().to_str().unwrap(),
            "--contract",
            "task.brev",
            "--quiet",
            "создай hello.py",
        ],
    );
    assert_eq!(code2, 1, "оракул-гейт должен блокировать: {stdout2}");
    assert!(stdout2.contains("ORACLE FAIL"), "{stdout2}");
}

#[test]
fn sessions_listed_after_exec() {
    let ws = tempfile::tempdir().unwrap();
    run_sint(
        ws.path(),
        &[
            "exec",
            "--mock",
            "--workspace",
            ws.path().to_str().unwrap(),
            "--quiet",
            "задача",
        ],
    );
    let (code, stdout) = run_sint(
        ws.path(),
        &["sessions", "--dir", ".sint/sessions"],
    );
    assert_eq!(code, 0);
    assert!(stdout.contains("mock:scripted"), "{stdout}");
    assert!(stdout.contains("токенов"), "{stdout}");
}
