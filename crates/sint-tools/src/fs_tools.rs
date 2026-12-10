//! bash / read_file / write_file / edit_file / ls — исполнение и файловые
//! операции строго внутри корня workspace.

use crate::{arg_bool, arg_str, arg_usize, obj_schema, skip_dir, Tool, ToolCtx, ToolResult};
use serde_json::{json, Value};
use std::io::Read as _;

/// Программа и аргументы запуска shell для данной ОС. На Windows bash обычно
/// отсутствует — инструмент исполняет PowerShell; на unix — bash.
pub fn shell_program(os: &str) -> (&'static str, Vec<&'static str>) {
    if os == "windows" {
        (
            "powershell.exe",
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
            ],
        )
    } else {
        ("bash", vec!["-c"])
    }
}

fn shell_program_current() -> (&'static str, Vec<&'static str>) {
    shell_program(std::env::consts::OS)
}

fn shell_param_desc() -> &'static str {
    if cfg!(windows) {
        "Команда для PowerShell (powershell.exe -NoProfile -Command)"
    } else {
        "Команда для bash -c"
    }
}

/// `bash` — исполнение команды в корне workspace: bash на unix, PowerShell на
/// Windows; очищенная среда, тайм-аут, лимит вывода, чтение stdout/stderr в
/// потоках (нет дедлоков на больших выводах).
pub struct BashTool;

impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }
    fn description(&self) -> &str {
        if cfg!(windows) {
            "Исполнить PowerShell-команду в корне workspace (powershell.exe -NoProfile -Command). Синтаксис PowerShell: Get-ChildItem вместо ls, Test-Path вместо test -f, Select-String вместо grep; цепочки — через ;."
        } else {
            "Исполнить shell-команду в корне workspace. Возвращает exit-код и объединённый stdout/stderr."
        }
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({
                "command": {"type": "string", "description": shell_param_desc()},
                "timeout_s": {"type": "integer", "description": "Тайм-аут, сек (по умолчанию из контекста)"}
            }),
            &["command"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(cmd) = arg_str(args, "command") else {
            return ToolResult::err("bash: нужен параметр command");
        };
        let timeout = arg_usize(args, "timeout_s")
            .map(|v| v as u64)
            .unwrap_or(ctx.timeout_s);
        run_bash(&cmd, &ctx.root, timeout, ctx.max_output)
    }
}

pub fn run_bash(
    cmd: &str,
    root: &std::path::Path,
    timeout_s: u64,
    max_output: usize,
) -> ToolResult {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let (program, mut sargs) = shell_program_current();
    sargs.push(cmd);
    let mut builder = Command::new(program);
    for a in &sargs {
        builder.arg(a);
    }
    builder.current_dir(root).env_clear();
    builder.env("PATH", std::env::var("PATH").unwrap_or_default());
    builder.env("PYTHONHASHSEED", "0");
    if program != "bash" {
        // Windows: PowerShell нужны SystemRoot/TEMP; USERPROFILE = workspace.
        builder.env("USERPROFILE", root.display().to_string());
        for k in ["SystemRoot", "TEMP", "TMP", "PATHEXT", "COMSPEC"] {
            if let Ok(v) = std::env::var(k) {
                builder.env(k, v);
            }
        }
    } else {
        builder
            .env("HOME", root.display().to_string())
            .env("LANG", "C.UTF-8");
    }
    let mut child = match builder
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return ToolResult::err(format!("{program}: не удалось запустить: {e}")),
    };

    let _out = String::new();
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    // Читаем трубы в отдельных потоках — ребёнок не блокируется на полном буфере.
    let t_out = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = so.as_mut() {
            let _ = p.read_to_string(&mut s);
        }
        s
    });
    let t_err = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = se.as_mut() {
            let _ = p.read_to_string(&mut s);
        }
        s
    });

    let started = Instant::now();
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() >= Duration::from_secs(timeout_s) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return ToolResult::err(format!("{program}: ожидание: {e}")),
        }
    }
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    if timed_out {
        return ToolResult::err(format!(
            "{program}: тайм-аут {timeout_s}s; частичный вывод:\n{}",
            crate::cap(&format!("{stdout}{stderr}"), max_output)
        ));
    }
    let code = child
        .try_wait()
        .ok()
        .flatten()
        .and_then(|st| st.code())
        .unwrap_or(-1);
    ToolResult::ok(format!(
        "exit={code}\n{}",
        crate::cap(&format!("{stdout}{stderr}"), max_output)
    ))
}

/// `read_file` — чтение текстового файла с нумерацией строк, offset/limit.
pub struct ReadFileTool;

impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "Прочитать текстовый файл: строки с номерами; offset (с 1) и limit строк. Не читает бинарные файлы."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({
                "path": {"type": "string", "description": "Путь относительно workspace"},
                "offset": {"type": "integer", "description": "Номер первой строки (с 1)"},
                "limit": {"type": "integer", "description": "Сколько строк (по умолчанию 200, максимум 2000)"}
            }),
            &["path"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(p) = arg_str(args, "path") else {
            return ToolResult::err("read_file: нужен path");
        };
        let path = match ctx.resolve(&p) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(e),
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return ToolResult::err(format!("read_file: файл не читается: {p}"));
        };
        if bytes.contains(&0) {
            return ToolResult::err(
                "read_file: файл бинарный — читайте через bash (например, head -c)",
            );
        }
        let text = String::from_utf8_lossy(&bytes);
        let offset = arg_usize(args, "offset").unwrap_or(1).max(1);
        let limit = arg_usize(args, "limit").unwrap_or(200).min(2000);
        let mut out = String::new();
        for (i, line) in text.lines().skip(offset - 1).take(limit).enumerate() {
            out.push_str(&format!("{:>6}\t{}\n", offset + i, line));
        }
        if out.is_empty() {
            out = "(файл пуст или offset за концом)".into();
        }
        ToolResult::ok(out)
    }
}

/// `write_file` — запись файла (создаёт каталоги; перезаписывает).
pub struct WriteFileTool;

impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "Создать/перезаписать файл заданным содержимым; каталоги создаются автоматически."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({
                "path": {"type": "string"},
                "content": {"type": "string"}
            }),
            &["path", "content"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(p) = arg_str(args, "path") else {
            return ToolResult::err("write_file: нужен path");
        };
        let content = arg_str(args, "content").unwrap_or_default();
        let path = match ctx.resolve(&p) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(e),
        };
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return ToolResult::err(format!("write_file: mkdir: {e}"));
            }
        }
        match std::fs::write(&path, &content) {
            Ok(()) => ToolResult::ok(format!("записано {} байт в {}", content.len(), p)),
            Err(e) => ToolResult::err(format!("write_file: {e}")),
        }
    }
}

/// `edit_file` — точная замена строки-фрагмента (семантика «ровно одно
/// вхождение», либо replace_all) — как edit в Pi/Клод-агентах.
pub struct EditFileTool;

impl Tool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }
    fn description(&self) -> &str {
        "Заменить old_string на new_string в файле. Требуется РОВНО одно вхождение (или replace_all=true)."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({
                "path": {"type": "string"},
                "old_string": {"type": "string"},
                "new_string": {"type": "string"},
                "replace_all": {"type": "boolean"}
            }),
            &["path", "old_string", "new_string"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(p) = arg_str(args, "path") else {
            return ToolResult::err("edit_file: нужен path");
        };
        let Some(old) = arg_str(args, "old_string") else {
            return ToolResult::err("edit_file: нужен old_string");
        };
        let new = arg_str(args, "new_string").unwrap_or_default();
        let replace_all = arg_bool(args, "replace_all");
        if old.is_empty() {
            return ToolResult::err("edit_file: пустой old_string");
        }
        let path = match ctx.resolve(&p) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(e),
        };
        let Ok(content) = std::fs::read_to_string(&path) else {
            return ToolResult::err(format!("edit_file: файл не читается: {p}"));
        };
        let n = content.matches(&old).count();
        match (n, replace_all) {
            (0, _) => ToolResult::err("edit_file: old_string не найден"),
            (k, false) if k > 1 => ToolResult::err(format!(
                "edit_file: {k} вхождений old_string; уточните фрагмент или используйте replace_all=true"
            )),
            (1, false) => {
                let updated = content.replacen(&old, &new, 1);
                match std::fs::write(&path, updated) {
                    Ok(()) => ToolResult::ok(format!("заменено 1 вхождение в {p}")),
                    Err(e) => ToolResult::err(format!("edit_file: запись: {e}")),
                }
            }
            (k, true) => {
                let updated = content.replace(&old, &new);
                match std::fs::write(&path, updated) {
                    Ok(()) => ToolResult::ok(format!("заменено {k} вхождений в {p}")),
                    Err(e) => ToolResult::err(format!("edit_file: запись: {e}")),
                }
            }
            _ => unreachable!("покрыто ветками выше"),
        }
    }
}

/// `ls` — список каталога.
pub struct ListDirTool;

impl Tool for ListDirTool {
    fn name(&self) -> &str {
        "ls"
    }
    fn description(&self) -> &str {
        "Список файлов каталога (каталоги со слэшем; тяжёлые каталоги .git/target/node_modules пропускаются только glob/grep)."
    }
    fn parameters(&self) -> Value {
        obj_schema(json!({"path": {"type": "string"}}), &[])
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let p = arg_str(args, "path").unwrap_or_else(|| ".".into());
        let path = match ctx.resolve(&p) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(e),
        };
        let Ok(entries) = std::fs::read_dir(&path) else {
            return ToolResult::err(format!("ls: каталог не читается: {p}"));
        };
        let mut lines: Vec<String> = entries
            .filter_map(|e| e.ok())
            .map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() {
                    format!("{name}/")
                } else {
                    name
                }
            })
            .collect();
        lines.sort();
        if lines.is_empty() {
            return ToolResult::ok("(каталог пуст)");
        }
        ToolResult::ok(crate::cap(&lines.join("\n"), 200))
    }
}

// для тестов: пропускаемый каталог доступен снаружи крейта
#[allow(dead_code)]
pub(crate) fn is_skip_dir(name: &str) -> bool {
    skip_dir(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCtx;

    fn tmpws() -> (tempfile::TempDir, ToolCtx) {
        let d = tempfile::tempdir().unwrap();
        let ctx = ToolCtx::new(d.path(), 10, 4000);
        (d, ctx)
    }

    #[test]
    fn bash_echo_and_exit_code() {
        let (_d, ctx) = tmpws();
        let t = BashTool;
        let r = t.run(&json!({"command": "echo hello; echo err >&2"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("exit=0"));
        assert!(r.output.contains("hello"));
        assert!(r.output.contains("err"));

        let r = t.run(&json!({"command": "exit 3"}), &ctx);
        assert!(r.ok, "исполнение штатное, но код ошибки виден");
        assert!(r.output.contains("exit=3"));
    }

    #[test]
    fn bash_timeout_kills() {
        let (_d, ctx) = tmpws();
        let t = BashTool;
        let r = t.run(&json!({"command": "sleep 5", "timeout_s": 1}), &ctx);
        assert!(!r.ok);
        assert!(r.output.contains("тайм-аут"));
    }

    #[test]
    fn bash_respects_workspace_and_clean_env() {
        let (d, ctx) = tmpws();
        std::fs::write(d.path().join("f.txt"), "ok").unwrap();
        let t = BashTool;
        let r = t.run(
            &json!({"command": "pwd && ls && [ -z \"$SOME_SECRET\" ] && echo clean"}),
            &ctx,
        );
        assert!(r.ok);
        assert!(r
            .output
            .contains(d.path().file_name().unwrap().to_str().unwrap()));
        assert!(r.output.contains("f.txt"));
        assert!(r.output.contains("clean"));
    }

    #[test]
    fn write_read_edit_roundtrip() {
        let (d, ctx) = tmpws();
        let w = WriteFileTool;
        let r = w.run(
            &json!({"path": "src/lib.py", "content": "def f():\n    return 1\n"}),
            &ctx,
        );
        assert!(r.ok, "{}", r.output);
        assert!(d.path().join("src/lib.py").exists());

        let rd = ReadFileTool;
        let r = rd.run(&json!({"path": "src/lib.py"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("     1\tdef f():"));

        let e = EditFileTool;
        let r = e.run(
            &json!({"path": "src/lib.py", "old_string": "return 1", "new_string": "return 42"}),
            &ctx,
        );
        assert!(r.ok);
        assert!(std::fs::read_to_string(d.path().join("src/lib.py"))
            .unwrap()
            .contains("42"));

        let r = e.run(
            &json!({"path": "src/lib.py", "old_string": "42", "new_string": "x"}),
            &ctx,
        );
        assert!(r.ok, "ровно одно вхождение — замена проходит: {}", r.output);
        let r = e.run(
            &json!({"path": "src/lib.py", "old_string": "нет такого", "new_string": "x"}),
            &ctx,
        );
        assert!(!r.ok);
        assert!(r.output.contains("не найден"));
    }

    #[test]
    fn read_file_offset_and_binary() {
        let (d, ctx) = tmpws();
        std::fs::write(
            d.path().join("many.txt"),
            (1..=50)
                .map(|i| format!("l{i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let rd = ReadFileTool;
        let r = rd.run(&json!({"path": "many.txt", "offset": 48, "limit": 5}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("l48"));
        assert!(r.output.contains("l50"));
        assert!(!r.output.contains("l1\n"));

        std::fs::write(d.path().join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
        let r = rd.run(&json!({"path": "bin.dat"}), &ctx);
        assert!(!r.ok);
        assert!(r.output.contains("бинарный"));
    }

    #[test]
    fn edit_ambiguous_requires_replace_all() {
        let (d, ctx) = tmpws();
        std::fs::write(d.path().join("a.txt"), "x\nx\n").unwrap();
        let e = EditFileTool;
        let r = e.run(
            &json!({"path": "a.txt", "old_string": "x", "new_string": "y"}),
            &ctx,
        );
        assert!(!r.ok);
        assert!(r.output.contains("2 вхождений"));
        let r = e.run(
            &json!({"path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true}),
            &ctx,
        );
        assert!(r.ok);
        assert_eq!(
            std::fs::read_to_string(d.path().join("a.txt")).unwrap(),
            "y\ny\n"
        );
    }

    #[test]
    fn ls_lists_and_sandbox_blocks_escape() {
        let (_d, ctx) = tmpws();
        let t = ListDirTool;
        let r = t.run(&json!({}), &ctx);
        assert!(r.ok);
        let w = WriteFileTool;
        assert!(
            !w.run(&json!({"path": "../out.txt", "content": "x"}), &ctx)
                .ok
        );
    }
}

#[cfg(test)]
mod shell_program_tests {
    use super::shell_program;

    #[test]
    fn per_os() {
        let (p, a) = shell_program("windows");
        assert_eq!(p, "powershell.exe");
        assert!(a.contains(&"-Command"));
        assert!(a.contains(&"-NoProfile"));
        assert!(a.contains(&"-NonInteractive"));
        let (p, a) = shell_program("linux");
        assert_eq!(p, "bash");
        assert_eq!(a, vec!["-c"]);
        assert_eq!(shell_program("macos").0, "bash");
    }
}
