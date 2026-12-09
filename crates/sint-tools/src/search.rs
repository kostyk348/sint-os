//! glob / grep — поиск по workspace: обход пропускает .git, target,
//! node_modules и т.п.; grep — на regex-крейте, с лимитом результатов.

use crate::{arg_str, arg_usize, obj_schema, walk_rel, Tool, ToolCtx, ToolResult};
use serde_json::{json, Value};
use std::path::Path;

/// `glob` — найти файлы по паттерну относительно корня (`**/*.py` и т.п.).
pub struct GlobTool;

impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }
    fn description(&self) -> &str {
        "Найти файлы по glob-паттерну (** — любые каталоги, * — внутри имени). Сортировка по пути."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({"pattern": {"type": "string", "description": "Например **/*.py или src/**/*.rs"}}),
            &["pattern"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(pattern) = arg_str(args, "pattern") else {
            return ToolResult::err("glob: нужен pattern");
        };
        let files = walk_rel(&ctx.root);
        let mut hits: Vec<String> = files
            .iter()
            .filter_map(|p| {
                let rel = p.to_string_lossy().replace('\\', "/");
                crate::glob_match(&pattern, &rel).then(|| rel)
            })
            .collect();
        if hits.is_empty() {
            return ToolResult::ok(format!("нет совпадений для {pattern}"));
        }
        let n = hits.len();
        hits.truncate(200);
        ToolResult::ok(format!(
            "{} ({} всего, показано ≤200):\n{}",
            hits.join("\n"),
            n,
            ""
        ))
    }
}

/// `grep` — поиск регулярным выражением по текстовым файлам.
pub struct GrepTool;

impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }
    fn description(&self) -> &str {
        "Поиск regex-паттерна по текстовым файлам workspace; вывод path:строка:текст, максимум результатов — 50 по умолчанию."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({
                "pattern": {"type": "string", "description": "Регулярное выражение"},
                "path": {"type": "string", "description": "Каталог или файл (по умолчанию корень)"},
                "max_results": {"type": "integer"}
            }),
            &["pattern"],
        )
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolResult {
        let Some(pattern) = arg_str(args, "pattern") else {
            return ToolResult::err("grep: нужен pattern");
        };
        let max = arg_usize(args, "max_results").unwrap_or(50).max(1);
        let re = match regex::Regex::new(&pattern) {
            Ok(r) => r,
            Err(e) => return ToolResult::err(format!("grep: некорректный regex: {e}")),
        };
        let scope = arg_str(args, "path").unwrap_or_else(|| ".".into());
        let base = match ctx.resolve(&scope) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(e),
        };
        let mut hits: Vec<String> = Vec::new();
        let files: Vec<std::path::PathBuf> = if base.is_file() {
            vec![base.clone()]
        } else {
            walk_rel(&base)
                .into_iter()
                .map(|rel| base.join(rel))
                .collect()
        };
        for f in files {
            if hits.len() >= max {
                break;
            }
            let Ok(bytes) = std::fs::read(&f) else {
                continue;
            };
            if bytes.contains(&0) || bytes.len() > 1_000_000 {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let rel = f
                .strip_prefix(&ctx.root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| f.display().to_string());
            for (i, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    let short: String = line.chars().take(200).collect();
                    hits.push(format!("{rel}:{}: {}", i + 1, short));
                    if hits.len() >= max {
                        break;
                    }
                }
            }
        }
        if hits.is_empty() {
            return ToolResult::ok(format!("совпадений нет: /{pattern}/"));
        }
        let total = hits.len();
        ToolResult::ok(format!(
            "{}{}\n(совпадений: {total})",
            hits.join("\n"),
            if total == max {
                " — лимит достигнут"
            } else {
                ""
            }
        ))
    }
}

// walk_rel принимает корень; grep по подкаталогу переиспользует его.
#[allow(dead_code)]
fn _unused(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCtx;

    fn ws() -> (tempfile::TempDir, ToolCtx) {
        let d = tempfile::tempdir().unwrap();
        let ctx = ToolCtx::new(d.path(), 10, 4000);
        std::fs::create_dir_all(d.path().join("src/deep")).unwrap();
        std::fs::write(d.path().join("src/a.py"), "def solve(n):\n    return n\n").unwrap();
        std::fs::write(d.path().join("src/deep/b.py"), "import os\n").unwrap();
        std::fs::write(d.path().join("README.md"), "# тест-проект\n").unwrap();
        (d, ctx)
    }

    #[test]
    fn glob_finds_nested() {
        let (_d, ctx) = ws();
        let t = GlobTool;
        let r = t.run(&json!({"pattern": "**/*.py"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("src/a.py"));
        assert!(r.output.contains("src/deep/b.py"));
        assert!(!r.output.contains("README.md"));

        let r = t.run(&json!({"pattern": "src/deep/*.py"}), &ctx);
        assert!(r.output.contains("b.py"));
        assert!(!r.output.contains("a.py"));
    }

    #[test]
    fn grep_regex_and_limit() {
        let (_d, ctx) = ws();
        let t = GrepTool;
        let r = t.run(&json!({"pattern": "def solve"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("src/a.py:1:"));

        let r = t.run(&json!({"pattern": "^import", "max_results": 1}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("лимит достигнут"));

        let r = t.run(&json!({"pattern": "нет-такого"}), &ctx);
        assert!(r.ok);
        assert!(r.output.contains("совпадений нет"));

        let r = t.run(&json!({"pattern": "([unclosed"}), &ctx);
        assert!(!r.ok);
        assert!(r.output.contains("regex"));
    }

    #[test]
    fn grep_skips_binary_and_big() {
        let (d, ctx) = ws();
        std::fs::write(d.path().join("src/bin.py"), [0u8, 1, 2, b'a']).unwrap();
        let t = GrepTool;
        let r = t.run(&json!({"pattern": "a"}), &ctx);
        assert!(r.ok);
        assert!(!r.output.contains("bin.py"));
    }
}
