//! sint-memory — долговременная память проекта SINT-OS (v0.1, ТЗ-2.0 §P1).
//!
//! Память ≠ навык: навык — «как делать» (рецепт-процедура), память —
//! «что мы знаем и решили» (факты, решения, предпочтения). Записи живут в
//! `.sint/memory/<id>.brev`, читаются тем же парсером BREV, что и контракты.
//!
//! Экономика как у навыков: в idle расход нулевой; при релевантности промпта
//! в контекст уходит один компактный блок «Память проекта» (top-K записей,
//! жёсткий бюджет символов), а агент может дополнять память тула́ми
//! `memory_save` / `memory_search` / `memory_forget`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sint_brev::{parse, section, section_num, section_str};
use sint_tools::{Tool, ToolCtx, ToolResult};

/// Допустимые виды записей.
pub const KINDS: [&str; 3] = ["fact", "decision", "preference"];

/// Лимиты инъекции: не больше записей и символов за раз.
pub const MAX_INJECT: usize = 5;
pub const INJECT_BUDGET: usize = 1600;

// ━━━━━━━━━━━━━━━━ модель записи ━━━━━━━━━━━━━━━━

#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub body: String,
    pub created: u64,
    pub updated: u64,
    pub hits: u32,
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

fn unesc(s: &str) -> String {
    s.replace("\\n", "\n")
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

/// Текущее unix-время (для API и тестов).
pub fn now_ts() -> u64 {
    now()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Memory {
    pub fn new(title: &str, kind: &str, tags: Vec<String>, body: &str) -> Self {
        let t = now();
        Self {
            id: slug_id(title, t),
            title: title.trim().to_string(),
            kind: kind.to_string(),
            tags,
            body: body.trim().to_string(),
            created: t,
            updated: t,
            hits: 0,
        }
    }

    pub fn to_brev(&self) -> String {
        let tags = self
            .tags
            .iter()
            .map(|t| format!("\"{}\"", esc(t)))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "(memory (id \"{}\") (title \"{}\") (kind \"{}\") (tags {}) (body \"{}\") (created {}) (updated {}) (hits {}))\n",
            esc(&self.id),
            esc(&self.title),
            esc(&self.kind),
            tags,
            esc(&self.body),
            self.created,
            self.updated,
            self.hits
        )
    }

    pub fn from_brev(l: &str) -> Result<Self, String> {
        let items = parse(l).map_err(|e| e.to_string())?;
        let node = items
            .iter()
            .find(|v| v.head() == Some("memory"))
            .ok_or("нет узла (memory …)")?;
        let l = node.list().ok_or("(memory) не список")?;
        Ok(Self {
            id: section_str(l, "id").unwrap_or_default(),
            title: unesc(&section_str(l, "title").unwrap_or_default()),
            kind: section_str(l, "kind").unwrap_or_else(|| "fact".into()),
            tags: section(l, "tags")
                .map(|n| n.iter().filter_map(|v| v.text()).map(unesc).collect())
                .unwrap_or_default(),
            body: unesc(&section_str(l, "body").unwrap_or_default()),
            created: section_num(l, "created").unwrap_or(0.0) as u64,
            updated: section_num(l, "updated").unwrap_or(0.0) as u64,
            hits: section_num(l, "hits").unwrap_or(0.0) as u32,
        })
    }

    /// Линт записи: reject-строки блокируют сохранение, warn — информируют.
    pub fn lint(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.title.trim().is_empty() {
            out.push("reject: пустой title".into());
        }
        if self.title.chars().count() > 100 {
            out.push("reject: title длиннее 100 символов".into());
        }
        if !KINDS.contains(&self.kind.as_str()) {
            out.push(format!(
                "reject: kind «{}» — ожидается {}",
                self.kind,
                KINDS.map(|k| k).join(" / ")
            ));
        }
        let b = self.body.trim().chars().count();
        if b < 20 {
            out.push(format!("reject: тело {b} симв. — минимум 20"));
        }
        if b > 2000 {
            out.push(format!("reject: тело {b} симв. — максимум 2000"));
        }
        if self.tags.len() > 8 {
            out.push("reject: больше 8 тегов".into());
        }
        for t in &self.tags {
            if t.trim().is_empty() {
                out.push("reject: пустой тег".into());
            }
        }
        out
    }
}

// ━━━━━━━━━━━━━━━━ хранилище ━━━━━━━━━━━━━━━━

pub fn ensure_dir(dir: &Path) {
    let _ = fs::create_dir_all(dir);
}

fn memory_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.brev"))
}

/// id записи: слаг из title + суффикс времени (устойчив к дублям названий).
pub fn slug_id(title: &str, t: u64) -> String {
    let mut s = sanitize_id(title);
    if s.chars().count() > 40 {
        s = s.chars().take(40).collect();
    }
    if s.is_empty() {
        s = "запись".into();
    }
    format!("{s}-{t}")
}

/// Как sanitize_name у навыков: буквы/цифры/«_», остальное — в «-».
pub fn sanitize_id(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() || c == '_' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_lowercase()
}

/// Сохранить запись. Ошибка линта — Err со списком reject-строк.
pub fn save(dir: &Path, m: &Memory) -> Result<PathBuf, String> {
    let rejects: Vec<_> = m
        .lint()
        .into_iter()
        .filter(|i| i.starts_with("reject"))
        .collect();
    if !rejects.is_empty() {
        return Err(rejects.join("; "));
    }
    ensure_dir(dir);
    let p = memory_path(dir, &m.id);
    fs::write(&p, m.to_brev()).map_err(|e| format!("запись {p:?}: {e}"))?;
    Ok(p)
}

/// Загрузить все записи (свежие сверху) + диагностика битых файлов.
pub fn load_dir(dir: &Path) -> (Vec<Memory>, Vec<String>) {
    let mut out = Vec::new();
    let mut issues = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return (out, issues);
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("brev") {
            continue;
        }
        match fs::read_to_string(&p) {
            Ok(src) => match Memory::from_brev(&src) {
                Ok(m) => out.push(m),
                Err(e) => issues.push(format!("{}: {e}", p.display())),
            },
            Err(e) => issues.push(format!("{}: чтение: {e}", p.display())),
        }
    }
    out.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| b.created.cmp(&a.created))
    });
    (out, issues)
}

/// Удалить запись по id. true — если удалили.
pub fn remove(dir: &Path, id: &str) -> bool {
    if id.contains('/') || id.contains("..") {
        return false;
    }
    fs::remove_file(memory_path(dir, id)).is_ok()
}

/// Отметить использование (инъекция): hits += 1 у перечисленных id.
pub fn bump_hits(dir: &Path, ids: &[String]) {
    for id in ids {
        let p = memory_path(dir, id);
        if let Ok(src) = fs::read_to_string(&p) {
            if let Ok(mut m) = Memory::from_brev(&src) {
                m.hits += 1;
                let _ = fs::write(&p, m.to_brev());
            }
        }
    }
}

// ━━━━━━━━━━━━━━━━ релевантность и инъекция ━━━━━━━━━━━━━━━━

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(|w| w.to_lowercase())
        .collect()
}

/// Скоринг записи против промпта: теги и слова названия дороже тела,
/// свежесть и частота использования дают небольшой бонус.
pub fn score(m: &Memory, prompt_lower: &str) -> f64 {
    let mut s = 0.0;
    for t in &m.tags {
        let t = t.trim().to_lowercase();
        if t.chars().count() >= 3 && prompt_lower.contains(&t) {
            s += 3.0;
        }
    }
    let title_l = m.title.to_lowercase();
    if prompt_lower.contains(&title_l) && title_l.chars().count() >= 4 {
        s += 2.5;
    }
    for w in words(&m.title) {
        if prompt_lower.contains(&w) {
            s += 1.5;
        }
    }
    for w in words(&m.body).into_iter().take(12) {
        if prompt_lower.contains(&w) {
            s += 0.4;
        }
    }
    let days = now().saturating_sub(m.updated) / 86400;
    s += 0.5 / (1.0 + days as f64 / 30.0);
    s += (m.hits as f64).min(5.0) * 0.1;
    s
}

/// Поиск top-K релевантных записей (score > порога), свежие выше при равенстве.
pub fn search(dir: &Path, prompt: &str, k: usize) -> Vec<(Memory, f64)> {
    let pl = prompt.to_lowercase();
    let (mems, _) = load_dir(dir);
    let mut scored: Vec<(Memory, f64)> = mems
        .into_iter()
        .map(|m| {
            let s = score(&m, &pl);
            (m, s)
        })
        .filter(|(_, s)| *s > 0.5)
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(k);
    scored
}

/// Блок «Память проекта» для системного контекста: top-K записей в рамках
/// бюджета символов. Возвращает (блок, токены≈chars/4, id записей).
pub fn inject_block(
    dir: &Path,
    prompt: &str,
    k: usize,
    budget: usize,
) -> Option<(String, u64, Vec<String>)> {
    let hits = search(dir, prompt, k);
    if hits.is_empty() {
        return None;
    }
    let kind_ru = |kk: &str| match kk {
        "decision" => "решение",
        "preference" => "предпочтение",
        _ => "факт",
    };
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    let mut used = "## Память проекта\n".len();
    for (m, _) in &hits {
        let body: String = m.body.chars().take(220).collect();
        let line = format!("- [{}] {} — {}\n", kind_ru(&m.kind), m.title, body);
        if used + line.len() > budget {
            break;
        }
        used += line.len();
        ids.push(m.id.clone());
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let mut block = format!("## Память проекта\n{}", lines.join(""));
    block.push_str("(пополняй память тула́ми memory_save; устаревшее удаляй memory_forget)\n");
    let tokens = ((block.len() as f64 / 4.0).ceil() as u64).max(1);
    Some((block, tokens, ids))
}

// ━━━━━━━━━━━━━━━━ тула агента ━━━━━━━━━━━━━━━━

/// memory_save: сохранить факт/решение/предпочтение.
pub struct MemorySaveTool {
    pub dir: PathBuf,
}

impl Tool for MemorySaveTool {
    fn name(&self) -> &str {
        "memory_save"
    }
    fn description(&self) -> &str {
        "Сохранить факт, решение или предпочтение в долговременную память проекта (выживет между сессиями)."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "title": {"type": "string", "description": "Короткое название (до 100 символов)"},
                "body": {"type": "string", "description": "Суть: 20–2000 символов"},
                "kind": {"type": "string", "enum": KINDS.to_vec(), "description": "fact | decision | preference"},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Ключевые слова для припоминания"}
            },
            "required": ["title", "body"]
        })
    }
    fn run(&self, args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        let title = args["title"].as_str().unwrap_or_default();
        let body = args["body"].as_str().unwrap_or_default();
        if title.trim().is_empty() || body.trim().is_empty() {
            return ToolResult::err("нужны title и body");
        }
        let kind = args["kind"].as_str().unwrap_or("fact").to_string();
        let tags: Vec<String> = args["tags"]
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
        // Дубль названия → обновить существующую запись, а не плодить копии.
        let (mut mems, _) = load_dir(&self.dir);
        if let Some(old) = mems
            .iter_mut()
            .find(|m| m.title.eq_ignore_ascii_case(title.trim()))
        {
            old.body = body.trim().to_string();
            old.kind = kind;
            old.tags = tags;
            old.updated = now();
            return match save(&self.dir, old) {
                Ok(_) => ToolResult::ok(format!("обновлено: {} ({})", old.id, old.title)),
                Err(e) => ToolResult::err(e),
            };
        }
        let m = Memory::new(title, &kind, tags, body);
        match save(&self.dir, &m) {
            Ok(_) => ToolResult::ok(format!("сохранено: {} ({})", m.id, m.title)),
            Err(e) => ToolResult::err(e),
        }
    }
}

/// memory_search: что память знает по запросу.
pub struct MemorySearchTool {
    pub dir: PathBuf,
}

impl Tool for MemorySearchTool {
    fn name(&self) -> &str {
        "memory_search"
    }
    fn description(&self) -> &str {
        "Найти записи долговременной памяти проекта по запросу (факты, решения, предпочтения)."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {"query": {"type": "string", "description": "Поисковая фраза"}},
            "required": ["query"]
        })
    }
    fn run(&self, args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        let q = args["query"].as_str().unwrap_or_default();
        if q.trim().is_empty() {
            return ToolResult::err("нужен query");
        }
        let hits = search(&self.dir, q, 5);
        if hits.is_empty() {
            return ToolResult::ok("память по этому запросу пуста");
        }
        let body: String = hits
            .iter()
            .map(|(m, s)| {
                format!(
                    "[{}] {} ({:.1}) — {}",
                    m.id,
                    m.title,
                    s,
                    m.body.chars().take(160).collect::<String>()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        ToolResult::ok(body)
    }
}

/// memory_forget: удалить устаревшую запись.
pub struct MemoryForgetTool {
    pub dir: PathBuf,
}

impl Tool for MemoryForgetTool {
    fn name(&self) -> &str {
        "memory_forget"
    }
    fn description(&self) -> &str {
        "Удалить запись из долговременной памяти проекта по id (когда стало известно, что она устарела)."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {"id": {"type": "string", "description": "id записи (из memory_search или инъекции)"}},
            "required": ["id"]
        })
    }
    fn run(&self, args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        let id = args["id"].as_str().unwrap_or_default();
        if id.trim().is_empty() {
            return ToolResult::err("нужен id");
        }
        if remove(&self.dir, id) {
            ToolResult::ok(format!("забыто: {id}"))
        } else {
            ToolResult::err(format!("запись {id} не найдена"))
        }
    }
}

// ━━━━━━━━━━━━━━━━ тесты ━━━━━━━━━━━━━━━━

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sint-mem-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        ensure_dir(&d);
        d
    }

    fn sample(title: &str, kind: &str, tags: &[&str], body: &str) -> Memory {
        Memory::new(
            title,
            kind,
            tags.iter().map(|s| s.to_string()).collect(),
            body,
        )
    }

    #[test]
    fn roundtrip_brev() {
        let m = sample(
            "БД проекта — PostgreSQL 16",
            "decision",
            &["бд", "postgres"],
            "Решили: основная БД — PostgreSQL 16, миграции — через sqlx.\nАльтернативы отклонены.",
        );
        let p = save(&tmp("roundtrip"), &m).expect("save");
        let src = fs::read_to_string(p).unwrap();
        let back = Memory::from_brev(&src).expect("parse");
        assert_eq!(back.title, m.title);
        assert_eq!(back.kind, "decision");
        assert_eq!(back.tags, vec!["бд", "postgres"]);
        assert!(back.body.contains("sqlx"));
        assert_eq!(back.created, m.created);
    }

    #[test]
    fn lint_gates() {
        let mut m = sample("x", "fact", &[], "короткое");
        assert!(m.lint().iter().any(|i| i.contains("тело 8")));
        m.body = "Достаточно длинное тело записи памяти для теста линта.".into();
        m.kind = "неведомое".into();
        assert!(m.lint().iter().any(|i| i.contains("kind")));
        assert!(
            save(&tmp("lint"), &m).is_err(),
            "reject должен блокировать save"
        );
    }

    #[test]
    fn scoring_and_injection() {
        let dir = tmp("scoring");
        save(
            &dir,
            &sample(
                "Выбор БД",
                "decision",
                &["бд", "postgres", "миграции"],
                "Основная БД — PostgreSQL 16, миграции sqlx.",
            ),
        )
        .unwrap();
        save(
            &dir,
            &sample(
                "Порт прод-сервера",
                "fact",
                &["порт"],
                "Прод слушает 8443, TLS терминируется на nginx.",
            ),
        )
        .unwrap();
        let hits = search(&dir, "postgres и миграции: что выбрали?", 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0.title, "Выбор БД");
        let (block, tokens, ids) =
            inject_block(&dir, "какой порт у прода", 5, INJECT_BUDGET).expect("инъекция");
        assert!(block.contains("Порт прод-сервера"));
        assert_eq!(ids.len(), 1);
        assert!(tokens > 0 && tokens < 800);
        assert!(inject_block(
            &dir,
            "совершенно посторонняя тема про кулинарию гамбас",
            5,
            INJECT_BUDGET
        )
        .is_none());
    }

    #[test]
    fn inject_budget_cap() {
        let dir = tmp("budget");
        for i in 0..8 {
            save(
                &dir,
                &sample(
                    &format!("Факт №{i} о развертывании"),
                    "fact",
                    &["деплой"],
                    "Очень подробное тело факта о развертывании, много слов про кластеры и ноды и балансировщики нагрузки.",
                ),
            )
            .unwrap();
        }
        let (_, _, ids) = inject_block(&dir, "деплой развертывание", 5, 500).expect("инъекция");
        assert!(ids.len() < 8, "бюджет должен резать: {}", ids.len());
    }

    #[test]
    fn dedupe_and_hits() {
        let dir = tmp("dedupe");
        let t = MemorySaveTool { dir: dir.clone() };
        let ctx = ToolCtx::new(dir.clone(), 5, 4096);
        t.run(&serde_json::json!({"title": "Стек тестов", "body": "Тесты: cargo test, e2e на живом сервере, браузер-чеки agent-browser.", "kind": "decision", "tags": ["тесты"]}), &ctx);
        let before = load_dir(&dir).0.len();
        t.run(&serde_json::json!({"title": "стек тестов", "body": "Обновили: тесты + e2e + браузер-чеки, всё зелёное перед релизом каждого витка.", "kind": "decision", "tags": ["тесты"]}), &ctx);
        assert_eq!(
            load_dir(&dir).0.len(),
            before,
            "дубль названия обновляет запись"
        );
        let f = MemoryForgetTool { dir: dir.clone() };
        let id = load_dir(&dir).0[0].id.clone();
        let r = f.run(&serde_json::json!({"id": id}), &ctx);
        assert!(r.output.contains("забыто"));
        assert_eq!(load_dir(&dir).0.len(), before - 1);
        let s = MemorySearchTool { dir };
        let r = s.run(&serde_json::json!({"query": "непопадание"}), &ctx);
        assert!(r.output.contains("пуста"));
    }

    #[test]
    fn slug_and_traversal() {
        let id = slug_id("БД/проекта: выбор (v2)", 1700000000);
        assert!(!id.contains('/') && !id.contains(':'));
        let dir = tmp("slug");
        assert!(!remove(&dir, "../../etc/passwd"), "traversal запрещён");
    }
}
