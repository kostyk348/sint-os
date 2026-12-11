//! sint-tools — инструменты агента SINT-OS (слой v0.2, ориентир: Pi tools).
//!
//! Каждый инструмент — реализация трейта `Tool` с JSON-Schema параметров,
//! поэтому реестр напрямую превращается в `tools` для LLM API. Гарантии
//! песочницы: любые пути разрешаются относительно корня workspace и не
//! выходят за него; bash исполняется без shell-подстановки переменных
//! среды (env очищается), с тайм-аутом и лимитом вывода; чтение/поиск
//! пропускают тяжёлые каталоги (.git, target, node_modules).
//!
//! Особняком — `oracle`: мост от свободного цикла агента обратно к
//! детерминированному ядру Spec2Artifact (Oracle Sieve по контракту).

pub mod done;
pub mod fs_tools;
pub mod oracle;
pub mod plan;
pub mod search;

pub use done::DoneTool;
pub use fs_tools::{BashTool, EditFileTool, ListDirTool, ReadFileTool, WriteFileTool};
pub use oracle::{run_contract_oracle, OracleTool};
pub use plan::{
    done_count, load_plan, plan_path, progress, save_plan, steps_from_json, PlanStep, PlanTool,
    PLAN_STATUSES,
};
pub use search::{GlobTool, GrepTool};

use std::path::{Component, Path, PathBuf};

use sint_llm::ToolDef;

/// Контекст исполнения инструментов: корень workspace и лимиты.
#[derive(Clone, Debug)]
pub struct ToolCtx {
    /// Корень workspace: все пути инструментов разрешаются от него.
    pub root: PathBuf,
    /// Тайм-аут по умолчанию для bash-команд.
    pub timeout_s: u64,
    /// Жёсткий лимит вывода инструмента (символов).
    pub max_output: usize,
}

impl ToolCtx {
    pub fn new(root: impl Into<PathBuf>, timeout_s: u64, max_output: usize) -> Self {
        Self {
            root: root.into(),
            timeout_s,
            max_output,
        }
    }

    /// Разрешить путь внутри песочницы: абсолютные пути допустимы, только
    /// если остаются внутри корня; `..` нормализуется лексически.
    pub fn resolve(&self, p: &str) -> Result<PathBuf, String> {
        let trimmed = p.trim();
        if trimmed.is_empty() || trimmed == "." {
            return Ok(self.root.clone());
        }
        let joined = if Path::new(trimmed).is_absolute() {
            PathBuf::from(trimmed)
        } else {
            self.root.join(trimmed)
        };
        let mut norm = PathBuf::from(&self.root);
        for comp in joined.components() {
            match comp {
                Component::ParentDir => {
                    if !norm.pop() {
                        return Err(format!("путь «{p}» выходит за пределы workspace"));
                    }
                    // pop выше корня отслеживается проверкой starts_with ниже
                    if !norm.starts_with(&self.root) {
                        return Err(format!("путь «{p}» выходит за пределы workspace"));
                    }
                }
                Component::CurDir => {}
                other => norm.push(other.as_os_str()),
            }
        }
        if !norm.starts_with(&self.root) {
            return Err(format!("путь «{p}» выходит за пределы workspace"));
        }
        Ok(norm)
    }
}

/// Результат инструмента: `ok` — инструмент выполнился штатно (модель
/// всё равно читает `output`, где ошибки видны текстом).
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub ok: bool,
    pub output: String,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            ok: true,
            output: output.into(),
        }
    }
    pub fn err(output: impl Into<String>) -> Self {
        Self {
            ok: false,
            output: output.into(),
        }
    }
    /// Усечь вывод до лимита контекста (по границе символа).
    pub fn capped(mut self, max: usize) -> Self {
        if self.output.chars().count() > max {
            let head: String = self.output.chars().take(max).collect();
            self.output = format!("{head}\n…[вывод усечён]");
        }
        self
    }
}

/// Инструмент агента.
pub trait Tool: Send {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON Schema параметров (для блока `tools` LLM API).
    fn parameters(&self) -> serde_json::Value;
    fn run(&self, args: &serde_json::Value, ctx: &ToolCtx) -> ToolResult;
}

/// Реестр инструментов: `defs()` идёт в ChatRequest.tools,
/// `dispatch()` исполняет вызов модели.
pub struct ToolRegistry {
    tools: Vec<Box<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self { tools: Vec::new() }
    }
    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }
    pub fn defs(&self) -> Vec<ToolDef> {
        self.tools
            .iter()
            .map(|t| ToolDef {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.parameters(),
            })
            .collect()
    }
    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|t| t.name().to_string()).collect()
    }
    pub fn dispatch(&self, name: &str, args: &serde_json::Value, ctx: &ToolCtx) -> ToolResult {
        match self.tools.iter().find(|t| t.name() == name) {
            Some(t) => t.run(args, ctx).capped(ctx.max_output),
            None => ToolResult::err(format!(
                "неизвестный инструмент «{name}»; доступны: {}",
                self.names().join(", ")
            )),
        }
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Стандартный набор инструментов агента.
pub fn default_registry() -> ToolRegistry {
    let mut r = ToolRegistry::new();
    r.register(Box::new(BashTool));
    r.register(Box::new(ReadFileTool));
    r.register(Box::new(WriteFileTool));
    r.register(Box::new(EditFileTool));
    r.register(Box::new(GlobTool));
    r.register(Box::new(GrepTool));
    r.register(Box::new(ListDirTool));
    r.register(Box::new(OracleTool));
    r.register(Box::new(DoneTool));
    r
}

// ---------- вспомогательные ----------

/// Обрезать текст до `max` символов по границе символа с пометкой.
pub(crate) fn cap(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}\n…[вывод усечён]")
    }
}

pub(crate) fn arg_str(args: &serde_json::Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

pub(crate) fn arg_usize(args: &serde_json::Value, key: &str) -> Option<usize> {
    args.get(key).and_then(|v| v.as_u64()).map(|v| v as usize)
}

pub(crate) fn arg_bool(args: &serde_json::Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

pub(crate) fn obj_schema(props: serde_json::Value, required: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

/// Каталоги, которые поиск/обход не читают.
pub(crate) fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".venv" | "venv" | "__pycache__" | ".sint" | ".cargo"
    )
}

/// Рекурсивный обход корня (пути относительно корня, лимит глубины).
pub(crate) fn walk_rel(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_inner(root, root, 0, &mut out);
    out.sort();
    out
}

fn walk_inner(base: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 16 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.filter_map(|e| e.ok()) {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            if !skip_dir(&name) {
                walk_inner(base, &p, depth + 1, out);
            }
        } else {
            if let Ok(rel) = p.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

/// Сопоставление glob-паттерна с относительным путём: `**` — любое число
/// сегментов, `*` — внутри сегмента, `?` — один символ.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let t: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match_from(&p, &t)
}

fn match_from(pat: &[&str], tgt: &[&str]) -> bool {
    match pat.first() {
        None => tgt.is_empty(),
        Some(&"**") => (0..=tgt.len()).any(|i| match_from(&pat[1..], &tgt[i..])),
        Some(seg) => !tgt.is_empty() && seg_match(seg, tgt[0]) && match_from(&pat[1..], &tgt[1..]),
    }
}

fn seg_match(seg: &str, s: &str) -> bool {
    if seg == "*" {
        return !s.is_empty();
    }
    let sc: Vec<char> = seg.chars().collect();
    let tc: Vec<char> = s.chars().collect();
    seg_match_chars(&sc, &tc)
}

fn seg_match_chars(seg: &[char], s: &[char]) -> bool {
    match (seg.first(), s.first()) {
        (None, None) => true,
        (Some('*'), _) => {
            seg_match_chars(&seg[1..], s) || (!s.is_empty() && seg_match_chars(seg, &s[1..]))
        }
        (Some('?'), Some(_)) => seg_match_chars(&seg[1..], &s[1..]),
        (Some(a), Some(b)) => a == b && seg_match_chars(&seg[1..], &s[1..]),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_keeps_paths_in_root() {
        let ctx = ToolCtx::new("/tmp/ws", 10, 100);
        assert_eq!(
            ctx.resolve("a/b.py").unwrap(),
            PathBuf::from("/tmp/ws/a/b.py")
        );
        assert_eq!(ctx.resolve("./x").unwrap(), PathBuf::from("/tmp/ws/x"));
        assert_eq!(ctx.resolve("").unwrap(), PathBuf::from("/tmp/ws"));
        assert_eq!(
            ctx.resolve("/tmp/ws/abs.py").unwrap(),
            PathBuf::from("/tmp/ws/abs.py")
        );
        assert!(ctx.resolve("../evil").is_err());
        assert!(ctx.resolve("/etc/passwd").is_err());
        assert!(ctx.resolve("a/../../out").is_err());
    }

    #[test]
    fn glob_patterns() {
        assert!(glob_match("*.py", "hello.py"));
        assert!(glob_match("**/*.py", "a/b/c.py"));
        assert!(glob_match("src/**/*.rs", "src/x/y.rs"));
        assert!(!glob_match("*.py", "a/b.py"));
        assert!(glob_match("t?st.py", "test.py"));
        assert!(!glob_match("*.py", "hello.rs"));
        assert!(glob_match("Cargo.toml", "Cargo.toml"));
        assert!(glob_match("**", "anything/else.txt"));
    }

    #[test]
    fn registry_dispatch_and_defs() {
        let reg = default_registry();
        let names = reg.names();
        for expected in [
            "bash",
            "read_file",
            "write_file",
            "edit_file",
            "glob",
            "grep",
            "ls",
            "oracle",
            "done",
        ] {
            assert!(names.contains(&expected.to_string()), "{expected}");
        }
        let defs = reg.defs();
        assert_eq!(defs.len(), names.len());
        let ctx = ToolCtx::new(std::env::temp_dir(), 5, 100);
        let r = reg.dispatch("nope", &serde_json::json!({}), &ctx);
        assert!(!r.ok);
        assert!(r.output.contains("неизвестный инструмент"));
    }

    #[test]
    fn result_cap_respects_char_boundary() {
        let r = ToolResult::ok("кириллица ".repeat(2000)).capped(50);
        assert!(r.output.chars().count() <= 70);
        assert!(r.output.contains("[вывод усечён]"));
    }
}
