//! sint-skills — система навыков SINT-OS (v0.3, уникальный слой харнесса).
//!
//! Отличие от MCP-подхода: навык **спит** до тех пор, пока детерминированный
//! роутер не увидит совпадение с задачей. В idle расход токенов — **ноль**;
//! при активации в контекст попадает один компактный блок рецепта (а не
//! десятки JSON-схем всех серверов, как это делает MCP в каждом запросе).
//!
//! Самоулучшение: каждое применение обновляет статистику (uses/ok/fail);
//! успех поднимает вес навыка в роутере и версию; серия провалов помечает
//! навык к пересмотру; `prune` удаляет бесполезные. `Factory` автоматически
//! создаёт новый навык из успешной сессии (рецепт = фактическая
//! последовательность инструментов), поэтому библиотека растёт сама.
//!
//! Манифест — BREV (`skill.brev`), как и всё в SINT-OS: данные читаются
//! тем же парсером, что и контракты, без второй системы форматов.

use std::fs;
use std::path::{Path, PathBuf};

use sint_brev::{parse, section, section_num, section_str, Brev};

// ━━━━━━━━━━━━━━━━ модель навыка ━━━━━━━━━━━━━━━━

/// Статистика применения (Лапласова оценка успеха).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkillStats {
    pub uses: u32,
    pub ok: u32,
    pub fail: u32,
    /// Суммарно инъецировано токенов рецепта (экономика).
    pub tokens: u64,
}

impl SkillStats {
    /// Сглаженная доля успехов: (ok+1)/(uses+2).
    pub fn success_rate(&self) -> f64 {
        (self.ok as f64 + 1.0) / (self.uses as f64 + 2.0)
    }
    pub fn fail_rate(&self) -> f64 {
        if self.uses == 0 {
            0.0
        } else {
            self.fail as f64 / self.uses as f64
        }
    }
}

/// Навык: декларативный рецепт + условия активации.
#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// Триггеры: подстроки (в нижнем регистре), по которым роутер активирует навык.
    pub triggers: Vec<String>,
    pub tags: Vec<String>,
    /// Компактный рецепт — единственное, что инъецируется в контекст.
    pub instructions: String,
    /// Whitelist инструментов (пусто — доступны все базовые).
    pub tools: Vec<String>,
    /// Откуда навык: «штатный», «агент» (skill_create), «авто» (фабрика/дистиллят).
    pub source: String,
    pub version: u32,
    pub enabled: bool,
    pub stats: SkillStats,
}

impl Skill {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            triggers: vec![],
            tags: vec![],
            instructions: String::new(),
            tools: vec![],
            source: "авто".into(),
            version: 1,
            enabled: true,
            stats: SkillStats::default(),
        }
    }

    /// Сериализация в BREV (канонический вид `skill.brev`).
    pub fn to_brev(&self) -> String {
        let trig = self
            .triggers
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(" ");
        let tags = self
            .tags
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(" ");
        let tools = self
            .tools
            .iter()
            .map(|t| format!("\"{}\"", t))
            .collect::<Vec<_>>()
            .join(" ");
        let esc = |s: &str| {
            s.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
        };
        format!(
            "(skill (name \"{}\")\n  (desc \"{}\")\n  (trigger {})\n  (tag {})\n  (tools {})\n  (instructions \"{}\")\n  (source \"{}\") (version {}) (enabled {})\n  (stats (uses {}) (ok {}) (fail {}) (tokens {})))\n",
            self.name,
            esc(&self.description),
            trig,
            tags,
            if tools.is_empty() { String::new() } else { tools },
            esc(&self.instructions),
            esc(&self.source),
            self.version,
            self.enabled,
            self.stats.uses,
            self.stats.ok,
            self.stats.fail,
            self.stats.tokens,
        )
    }

    /// Разбор `skill.brev`.
    pub fn from_brev(src: &str) -> Result<Skill, String> {
        let items = parse(src).map_err(|e| e.to_string())?;
        let node = items
            .iter()
            .find(|v| v.head() == Some("skill"))
            .ok_or("нет узла (skill …)")?;
        let l = node.list().ok_or("(skill) не список")?;
        let mut s = Skill::new(section_str(l, "name").ok_or("нет (name …)")?);
        s.description = section_str(l, "desc").unwrap_or_default();
        if let Some(trig) = section(l, "trigger") {
            s.triggers = trig
                .iter()
                .filter_map(|v| v.text())
                .map(str::to_string)
                .collect();
        }
        if let Some(tags) = section(l, "tag") {
            s.tags = tags
                .iter()
                .filter_map(|v| v.text())
                .map(str::to_string)
                .collect();
        }
        if let Some(tools) = section(l, "tools") {
            s.tools = tools
                .iter()
                .filter_map(|v| v.text())
                .map(str::to_string)
                .collect();
        }
        s.instructions = section_str(l, "instructions").unwrap_or_default();
        s.version = section_num(l, "version").unwrap_or(1.0) as u32;
        // enabled: атом true/false или число 1/0 (значение — второй элемент узла)
        if let Some(v) = section(l, "enabled").and_then(|v| v.get(1)) {
            s.enabled = match v {
                Brev::Atom(a) => a == "true" || a == "1",
                Brev::Num(n) => *n != 0.0,
                _ => true,
            };
        }
        if let Some(st) = section(l, "stats") {
            // st = ["stats", (uses n), (ok n), …] — вложенные пары читаются section_num
            s.stats = SkillStats {
                uses: section_num(st, "uses").unwrap_or(0.0) as u32,
                ok: section_num(st, "ok").unwrap_or(0.0) as u32,
                fail: section_num(st, "fail").unwrap_or(0.0) as u32,
                tokens: section_num(st, "tokens").unwrap_or(0.0) as u64,
            };
        }
        if let Some(src) = section_str(l, "source") {
            s.source = src;
        }
        if s.name.is_empty() {
            return Err("пустое имя навыка".into());
        }
        Ok(s)
    }
}

// ━━━━━━━━━━━━━━━━ хранилище ━━━━━━━━━━━━━━━━

/// Каталог навыка: `<dir>/<name>/skill.brev`.
pub fn skill_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(sanitize_name(name)).join("skill.brev")
}

/// Имя → безопасный слаг (буквы/цифры/_; прочие символы — разделители).
pub fn sanitize_name(name: &str) -> String {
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

/// Загрузить все навыки из каталога (битые файлы пропускаются с диагностикой).
pub fn load_dir(dir: &Path) -> (Vec<Skill>, Vec<String>) {
    let mut skills = Vec::new();
    let mut issues = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return (skills, issues);
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        let mf = d.join("skill.brev");
        match fs::read_to_string(&mf) {
            Ok(src) => match Skill::from_brev(&src) {
                Ok(s) => skills.push(s),
                Err(e) => issues.push(format!("{}: {e}", mf.display())),
            },
            Err(_) => issues.push(format!("{}: не читается", mf.display())),
        }
    }
    (skills, issues)
}

/// Сохранить навык (создаёт каталоги).
pub fn save(dir: &Path, skill: &Skill) -> Result<PathBuf, String> {
    let p = skill_path(dir, &skill.name);
    fs::create_dir_all(p.parent().expect("путь навыка")).map_err(|e| format!("mkdir: {e}"))?;
    fs::write(&p, skill.to_brev()).map_err(|e| format!("запись: {e}"))?;
    Ok(p)
}

/// Переключить enabled (правит манифест на диске).
pub fn set_enabled(dir: &Path, name: &str, enabled: bool) -> Result<(), String> {
    let p = skill_path(dir, name);
    let src = fs::read_to_string(&p).map_err(|e| format!("чтение: {e}"))?;
    let mut s = Skill::from_brev(&src)?;
    s.enabled = enabled;
    fs::write(&p, s.to_brev()).map_err(|e| format!("запись: {e}"))?;
    Ok(())
}

/// Удалить навык (prune). Возвращает true, если удалили.
pub fn remove(dir: &Path, name: &str) -> bool {
    fs::remove_dir_all(dir.join(sanitize_name(name))).is_ok()
}

/// Стартовые навыки-рецепты: краткие, платформонейтральные, с проверкой
/// результата и словесным итогом.
pub fn default_skills() -> Vec<Skill> {
    let mut py = Skill::new("python-скрипт");
    py.source = "штатный".into();
    py.description = "Написать и запустить Python-скрипт с проверкой вывода".into();
    py.triggers = vec!["python".into(), "скрипт".into(), "pandas".into()];
    py.tags = vec!["python".into()];
    py.instructions = "1) Скажи словами, что будет делать скрипт. 2) Пиши код в файл (workspace или scripts/), а не однострочником в bash. 3) Запусти: python3 файл.py (Windows: py -3 файл.py). 4) При ошибке — прочитай трейс, исправь, перезапусти. 5) Итог словами: что делает, что вывел, где лежит.".into();

    let mut pytest = Skill::new("pytest-fix");
    pytest.source = "штатный".into();
    pytest.description = "Разобраться в падающих тестах и починить минимально".into();
    pytest.triggers = vec!["pytest".into(), "тесты".into(), "тест".into()];
    pytest.tags = vec!["тесты".into()];
    pytest.instructions = "1) Прогони: pytest -x -q (или cargo test). 2) Прочитай трейс полностью, найди первую реальную причину. 3) Чини минимально правкой кода, а не теста — если тест верный; ослаблять проверки запрещено. 4) Прогони снова до зелёного. 5) Итог словами: причина, что изменил, статус прогона.".into();

    let mut git = Skill::new("git-коммит");
    git.source = "штатный".into();
    git.description = "Оформить чистый коммит с осмысленным сообщением".into();
    git.triggers = vec!["коммит".into(), "commit".into(), "закоммить".into()];
    git.tags = vec!["git".into()];
    git.instructions = "1) Посмотри: git status и git diff --stat — только реальные изменения. 2) Коммить только относящиеся к задаче файлы; без --force и --no-verify. 3) Сообщение по конвенции репо (git log), первая строка — суть. 4) Итог словами: что вошло и хеш коммита.".into();

    vec![py, pytest, git]
}

/// Засеять стартовые навыки (один раз; существующие и пользовательские не
/// перезаписываются). Возвращает имена фактически записанных.
pub fn ensure_defaults(dir: &Path) -> Vec<String> {
    let mut added = Vec::new();
    for sk in default_skills() {
        if skill_path(dir, &sk.name).exists() {
            continue;
        }
        if save(dir, &sk).is_ok() {
            added.push(sk.name.clone());
        }
    }
    added
}

// ━━━━━━━━━━━━━━━━ роутер (детерминированный) ━━━━━━━━━━━━━━━━

/// Совпадение роутера.
#[derive(Clone, Debug)]
pub struct Match {
    pub skill: Skill,
    pub score: f64,
    /// Сколько триггеров сработало.
    pub hits: usize,
}

impl Match {
    /// Оценка инъекции: рецепт + заголовок, «байты/4».
    pub fn injected_tokens(&self) -> u64 {
        let block = system_block(&self.skill);
        ((block.len() as f64 / 4.0).ceil() as u64).max(1)
    }
}

/// Детерминированный роутер навыков: ноль LLM-вызовов, ноль токенов в idle.
pub struct Router {
    skills: Vec<Skill>,
}

impl Router {
    pub fn load(dir: &Path) -> Router {
        let (mut skills, _) = load_dir(dir);
        skills.sort_by(|a, b| b.stats.uses.cmp(&a.stats.uses));
        Router { skills }
    }

    pub fn empty() -> Router {
        Router { skills: vec![] }
    }

    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    pub fn len(&self) -> usize {
        self.skills.len()
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// Совпадение по подстрокам-триггерам; вес = хиты × сглаженный успех.
    /// Триггеры ищутся в промпте в нижнем регистре.
    pub fn match_prompt(&self, prompt: &str) -> Option<Match> {
        let p = prompt.to_lowercase();
        let mut best: Option<Match> = None;
        for sk in self.skills.iter().filter(|s| s.enabled) {
            let hits = sk
                .triggers
                .iter()
                .filter(|t| !t.is_empty() && p.contains(t.to_lowercase().as_str()))
                .count();
            if hits == 0 {
                continue;
            }
            let score = hits as f64 * sk.stats.success_rate();
            let better = match &best {
                None => true,
                Some(b) => {
                    score > b.score || (score == b.score && sk.stats.uses > b.skill.stats.uses)
                }
            };
            if better {
                best = Some(Match {
                    skill: sk.clone(),
                    score,
                    hits,
                });
            }
        }
        best
    }

    /// Записать результат применения (обновляет файл манифеста).
    pub fn record(
        &self,
        dir: &Path,
        name: &str,
        success: bool,
        tokens_injected: u64,
    ) -> Result<Skill, String> {
        let p = skill_path(dir, name);
        let src = fs::read_to_string(&p).map_err(|e| format!("чтение: {e}"))?;
        let mut s = Skill::from_brev(&src)?;
        s.stats.uses += 1;
        if success {
            s.stats.ok += 1;
            s.version += 1; // успешное применение — микро-версия навыка
        } else {
            s.stats.fail += 1;
        }
        s.stats.tokens += tokens_injected;
        fs::write(&p, s.to_brev()).map_err(|e| format!("запись: {e}"))?;
        Ok(s)
    }
}

/// Компактный блок для инъекции в system (единственный расход токенов).
pub fn system_block(skill: &Skill) -> String {
    let rate = (skill.stats.success_rate() * 100.0).round() as u32;
    format!(
        "[НАВЫК {} v{} · успех {}%]\n{}\n",
        skill.name, skill.version, rate, skill.instructions
    )
}

/// Whitelist инструментов: None — без ограничений. `done` всегда разрешён —
/// иначе навык с узким whitelist'ом не позволил бы модели завершить задачу.
pub fn allowed_tools(skill: &Skill, core: &[String]) -> Option<Vec<String>> {
    if skill.tools.is_empty() {
        return None;
    }
    Some(
        core.iter()
            .filter(|c| skill.tools.contains(c) || c.starts_with("sxp_") || c.as_str() == "done")
            .cloned()
            .collect(),
    )
}

// ━━━━━━━━━━━━━━━━ авто-создание (Factory) ━━━━━━━━━━━━━━━━

const STOP_WORDS: &[&str] = &[
    "создай",
    "сделай",
    "напиши",
    "нужно",
    "надо",
    "пожалуйста",
    "задача",
    "файл",
    "файла",
    "файле",
    "для",
    "это",
    "чтобы",
    "который",
    "мне",
    "нам",
    "тебе",
    "please",
    "make",
    "write",
    "need",
    "want",
    "task",
    "file",
    "that",
    "this",
    "with",
    "from",
    "have",
    "и",
    "в",
    "на",
    "с",
    "по",
    "за",
    "из",
    "the",
    "a",
    "an",
];

/// Ключевые слова промпта (для триггеров и слага).
pub fn keywords(prompt: &str, limit: usize) -> Vec<String> {
    let mut seen = Vec::new();
    for w in prompt.split(|c: char| !c.is_alphanumeric()) {
        let w = w.to_lowercase();
        if w.chars().count() < 4 || STOP_WORDS.contains(&w.as_str()) {
            continue;
        }
        if !seen.contains(&w) {
            seen.push(w);
        }
        if seen.len() >= limit {
            break;
        }
    }
    seen
}

/// Слаг из ключевых слов.
pub fn slugify(prompt: &str) -> String {
    let k = keywords(prompt, 3);
    if k.is_empty() {
        return "skill".into();
    }
    sanitize_name(&k.join("-"))
}

/// Линтер навыка (в духе гермеса: советующий, не блокирующий).
/// Первые элементы с «reject:» — причины отказать в сохранении.
pub fn lint_skill(s: &Skill) -> Vec<String> {
    let mut v = Vec::new();
    let body = s.instructions.chars().count();
    if body < 80 {
        v.push("reject: тело короче 80 символов — в нём нет урока".into());
    }
    if body > 16000 {
        v.push("reject: тело >16k символов — навык инъецируется целиком, ужмите".into());
    }
    if s.triggers.is_empty() {
        v.push("reject: нет триггеров — навык никогда не активируется".into());
    }
    if s.description.trim().is_empty() {
        v.push("warn: пустое описание — добавьте одну строку «что делает»".into());
    } else if s.description.chars().count() > 200 {
        v.push("warn: описание >200 символов — уменьшите".into());
    }
    if s.instructions.matches('\n').count() < 2 {
        v.push(
            "warn: тело без структуры — разбейте на секции «Когда применять /              Процедура / Подводные камни / Проверка»"
                .into(),
        );
    }
    if s.name.chars().count() > 48 {
        v.push("warn: имя длиннее 48 символов".into());
    }
    v
}

/// Фабрика навыков: детерминированный рецепт из фактического транскрипта.
pub struct Factory;

impl Factory {
    /// Создать навык из успешной задачи — уроки, не лог (путь гермеса).
    /// `tool_seq` — фактическая последовательность (инструмент, аргументы, ok),
    /// `sxp_deps` — используемые SXP-серверы (имя, команда запуска).
    pub fn from_transcript(
        prompt: &str,
        tool_seq: &[(String, String, bool)],
        summary: &str,
        sxp_deps: &[(String, String)],
    ) -> Skill {
        let kw = keywords(prompt, 4);
        let mut s = Skill::new(slugify(prompt));
        if s.name.chars().count() > 48 {
            s.name = s.name.chars().take(48).collect();
        }
        s.source = "авто".into();
        s.description = format!(
            "авто-навык: {} — проверенный путь из {} шагов",
            summary.chars().take(60).collect::<String>(),
            tool_seq.len()
        );
        s.triggers = kw.iter().take(3).cloned().collect();
        if s.triggers.is_empty() {
            s.triggers.push(prompt.chars().take(12).collect());
        }
        s.tags = kw.iter().take(2).cloned().collect();
        let mut ins = format!(
            "Когда применять: для задач вида «{}».\n\nПроцедура (проверено на живой задаче):\n",
            prompt.chars().take(80).collect::<String>()
        );
        let mut last_ok_bash = String::new();
        let mut failed: Vec<String> = Vec::new();
        let mut prev: Option<(String, String)> = None;
        let mut shown = 0;
        // done — механика завершения, не шаг приёма: из рецепта исключаем
        for (tool, args, ok) in tool_seq.iter().filter(|(t, _, _)| t != "done") {
            let short: String = args.chars().take(100).collect();
            if Some((tool.clone(), short.clone())) == prev {
                continue; // подряд-дубликаты шагов не дублируем
            }
            prev = Some((tool.clone(), short.clone()));
            if *ok {
                if shown < 12 {
                    ins.push_str(&format!("{}. {} {}\n", shown + 1, tool, short));
                    shown += 1;
                }
                if tool == "bash" {
                    last_ok_bash = short.clone();
                }
            } else if failed.len() < 4 {
                failed.push(format!("- {} «{}» упал", tool, short));
            }
        }
        if shown == 0 {
            ins.push_str("1. воспроизвести шаги исходной задачи\n");
        }
        if !failed.is_empty() {
            ins.push_str("\nПодводные камни (реальные отказы из сессии):\n");
            for f in &failed {
                ins.push_str(f);
                ins.push('\n');
            }
        }
        if !sxp_deps.is_empty() {
            ins.push_str("\nSXP-зависимости (перед повторением подключите серверы):\n");
            for (name, cmd) in sxp_deps {
                ins.push_str(&format!(
                    "- сервер «{name}»: sxp connect {name} \"{cmd}\"\n"
                ));
            }
        }
        let check = if last_ok_bash.is_empty() {
            summary.chars().take(120).collect::<String>()
        } else {
            format!(
                "финальная проверка: bash {} → затем {}",
                last_ok_bash,
                summary.chars().take(80).collect::<String>()
            )
        };
        ins.push_str(&format!("\nПроверка: {}.\n", check));
        s.instructions = ins;
        s.tools = tool_seq
            .iter()
            .map(|(t, _, _)| t.clone())
            .filter(|t| t != "done")
            .collect::<Vec<_>>();
        s.tools.sort();
        s.tools.dedup();
        s.stats.uses = 0; // родилась — ещё не применялась
        s
    }
}

// ━━━━━━━━━━━━━━━━ doctor и prune ━━━━━━━━━━━━━━━━

/// Проверка библиотеки: битые манифесты, пустые триггеры, коллизии триггеров,
/// «спящие чемпионы» (выключенные навыки с высоким успехом).
pub fn doctor(dir: &Path) -> Vec<String> {
    let mut issues = Vec::new();
    let (skills, parse_issues) = load_dir(dir);
    issues.extend(parse_issues);
    for s in &skills {
        if s.triggers.is_empty() {
            issues.push(format!(
                "{}: нет триггеров — навык никогда не активируется",
                s.name
            ));
        }
        if s.instructions.is_empty() {
            issues.push(format!("{}: пустой рецепт", s.name));
        }
        if !s.enabled && s.stats.uses >= 5 && s.stats.success_rate() > 0.8 {
            issues.push(format!(
                "{}: выключен, но успех {}% — рассмотрите включение",
                s.name,
                (s.stats.success_rate() * 100.0) as u32
            ));
        }
        if s.stats.uses >= 3 && s.stats.fail_rate() > 0.7 {
            issues.push(format!(
                "{}: провалы в {}% случаев — навык требует пересмотра",
                s.name,
                (s.stats.fail_rate() * 100.0) as u32
            ));
        }
    }
    // коллизии: один триггер в нескольких навыках → недетерминизм выбора
    let mut seen: Vec<(String, String)> = Vec::new();
    for s in &skills {
        for t in &s.triggers {
            if let Some((owner, _)) = seen.iter().find(|(tr, _)| tr == t) {
                issues.push(format!(
                    "триггер «{t}» объявлен и в «{owner}», и в «{}» — уточните триггеры",
                    s.name
                ));
            } else {
                seen.push((t.clone(), s.name.clone()));
            }
        }
    }
    issues.sort();
    issues.dedup();
    issues
}

/// Prune: удалить навыки, которые стабильно бесполезны. Возвращает имена.
pub fn prune(dir: &Path, min_uses: u32, max_fail_rate: f64) -> Vec<String> {
    let (skills, _) = load_dir(dir);
    let mut removed = Vec::new();
    for s in skills {
        if s.stats.uses >= min_uses && s.stats.fail_rate() >= max_fail_rate {
            if remove(dir, &s.name) {
                removed.push(s.name);
            }
        }
    }
    removed
}

/// Оценка экономики: сколько токенов инъецирует навык vs «MCP-стиль»
/// (все схемы всех серверов в каждом запросе).
pub fn economy_report(matched: Option<&Match>, mcp_schemas_chars: usize) -> (u64, u64) {
    let ours = matched.map(|m| m.injected_tokens()).unwrap_or(0);
    let mcp = (mcp_schemas_chars as f64 / 4.0).ceil() as u64;
    (ours, mcp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const FIX: &str = r#"(skill (name "pytest-fix")
  (desc "чинит падающие pytest-тесты")
  (trigger "pytest" "тесты падают")
  (tag "python" "testing")
  (tools "bash" "read_file" "edit_file")
  (instructions "1) pytest -x -q; 2) read_file по упавшему; 3) edit_file; 4) повторный pytest.")
  (version 3) (enabled true)
  (stats (uses 12) (ok 9) (fail 3) (tokens 180)))"#;

    #[test]
    fn brev_roundtrip() {
        let s = Skill::from_brev(FIX).unwrap();
        assert_eq!(s.name, "pytest-fix");
        assert_eq!(s.triggers, vec!["pytest", "тесты падают"]);
        assert_eq!(
            s.stats,
            SkillStats {
                uses: 12,
                ok: 9,
                fail: 3,
                tokens: 180
            }
        );
        assert_eq!(s.version, 3);
        assert!(s.enabled);
        let s2 = Skill::from_brev(&s.to_brev()).unwrap();
        assert_eq!(s, s2);
    }

    #[test]
    fn router_matches_and_weights() {
        let dir = tempdir().unwrap();
        save(dir.path(), &Skill::from_brev(FIX).unwrap()).unwrap();
        let r = Router::load(dir.path());
        let m = r
            .match_prompt("у меня pytest тесты падают, почини")
            .unwrap();
        assert_eq!(m.skill.name, "pytest-fix");
        assert_eq!(m.hits, 2);
        assert!(m.score > 0.0);
        assert!(r.match_prompt("нарисуй котика").is_none());
        // инъекция измерима и мала
        let tok = m.injected_tokens();
        assert!(tok > 0 && tok < 150, "рецепт должен быть компактным: {tok}");
    }

    #[test]
    fn disabled_skill_never_matches() {
        let dir = tempdir().unwrap();
        let mut s = Skill::from_brev(FIX).unwrap();
        s.enabled = false;
        save(dir.path(), &s).unwrap();
        let r = Router::load(dir.path());
        assert!(r.match_prompt("pytest тесты падают").is_none());
    }

    #[test]
    fn record_updates_stats_and_version() {
        let dir = tempdir().unwrap();
        save(dir.path(), &Skill::from_brev(FIX).unwrap()).unwrap();
        let r = Router::load(dir.path());
        let m = r.match_prompt("pytest падает").unwrap();
        let tok = m.injected_tokens();
        let s = r.record(dir.path(), "pytest-fix", true, tok).unwrap();
        assert_eq!(s.stats.uses, 13);
        assert_eq!(s.stats.ok, 10);
        assert_eq!(s.version, 4);
        let s2 = r.record(dir.path(), "pytest-fix", false, tok).unwrap();
        assert_eq!(s2.stats.fail, 4);
        set_enabled(dir.path(), "pytest-fix", false).unwrap();
        assert!(Router::load(dir.path()).match_prompt("pytest").is_none());
        set_enabled(dir.path(), "pytest-fix", true).unwrap();
        assert!(Router::load(dir.path()).match_prompt("pytest").is_some());
    }

    #[test]
    fn allowed_tools_respects_whitelist_and_sxp() {
        let s = Skill::from_brev(FIX).unwrap();
        let core: Vec<String> = ["bash", "read_file", "write_file", "edit_file", "done"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let allowed = allowed_tools(&s, &core).unwrap();
        assert!(allowed.contains(&"bash".to_string()));
        assert!(!allowed.contains(&"write_file".to_string()));
        assert!(
            allowed.contains(&"done".to_string()),
            "done всегда разрешён"
        );
        // sxp-инструменты не отрезаются whitelist'ом
        let mut core2 = core.clone();
        core2.push("sxp_demo_calc".into());
        let a2 = allowed_tools(&s, &core2).unwrap();
        assert!(a2.contains(&"sxp_demo_calc".to_string()));
        // пустой whitelist = без ограничений
        let mut s2 = s.clone();
        s2.tools.clear();
        assert!(allowed_tools(&s2, &core).is_none());
    }

    #[test]
    fn factory_creates_router_matchable_skill() {
        let seq = vec![
            ("bash".to_string(), "pytest -x -q".to_string(), true),
            ("read_file".to_string(), "test_calc.py".to_string(), true),
            (
                "edit_file".to_string(),
                "test_calc.py: исправлен импорт".to_string(),
                true,
            ),
            (
                "sxp_ci_runner_run".to_string(),
                "{\"cmd\": \"pytest\"}".to_string(),
                false,
            ),
            (
                "bash".to_string(),
                "pytest -x -q (зелёный)".to_string(),
                true,
            ),
        ];
        let sxp = vec![("ci_runner".to_string(), "python3 sxp-ci-runner".to_string())];
        let s = Factory::from_transcript(
            "почини падающие pytest тесты в проекте",
            &seq,
            "тесты зелёные",
            &sxp,
        );
        assert_eq!(s.name, "почини-падающие-pytest");
        assert!(!s.triggers.is_empty());
        assert!(s.instructions.contains("pytest -x -q"));
        assert!(
            s.instructions.contains("Подводные камни"),
            "секция отказов: {}",
            s.instructions
        );
        assert!(s.instructions.contains("SXP-зависимости"), "секция SXP");
        assert!(
            s.instructions.contains("sxp connect ci_runner"),
            "команда подключения сервера"
        );
        assert_eq!(s.source, "авто");
        assert!(s.tools.contains(&"edit_file".to_string()));
        // сохраняем — и похожий промпт сразу матчится
        let dir = tempdir().unwrap();
        save(dir.path(), &s).unwrap();
        let r = Router::load(dir.path());
        let m = r.match_prompt("снова pytest тесты упали").unwrap();
        assert_eq!(m.skill.name, s.name);
    }

    #[test]
    fn lint_rejects_junk_and_passes_structured() {
        let mut junk = Skill::new("junk");
        junk.triggers = vec!["джанк".into()];
        junk.instructions = "мало".into();
        assert!(
            lint_skill(&junk).iter().any(|i| i.starts_with("reject")),
            "пустышка отклоняется"
        );
        let mut good = Skill::new("good");
        good.description = "делает дело".into();
        good.triggers = vec!["тест".into()];
        good.instructions = "Когда применять: тесты.\nПроцедура:\n1. Прогони pytest -x -q и прочитай трейс полностью.\n2. Исправь минимально правкой кода.\n3. Прогони снова до зелёного.\nПроверка: pytest -x -q зелёный.".into();
        assert!(
            lint_skill(&good).is_empty(),
            "лишних замечаний нет: {:?}",
            lint_skill(&good)
        );
        let mut big = good.clone();
        big.instructions = "x".repeat(17000);
        assert!(
            lint_skill(&big).iter().any(|i| i.starts_with("reject")),
            "перекачанное тело отклоняется"
        );
    }

    #[test]
    fn brev_roundtrip_keeps_source() {
        let mut s = Skill::new("src-test");
        s.source = "агент".into();
        s.description = "тест источника".into();
        s.triggers = vec!["источник".into()];
        s.instructions = "Когда применять: источник.\nПроцедура:\n1. шаг\nПроверка: ок".into();
        let dir = tempdir().unwrap();
        save(dir.path(), &s).unwrap();
        let (loaded, _) = load_dir(dir.path());
        assert_eq!(loaded[0].source, "агент");
    }

    #[test]
    fn doctor_detects_collisions_and_gaps() {
        let dir = tempdir().unwrap();
        let mut a = Skill::new("a");
        a.triggers = vec!["pytest".into()];
        a.instructions = "рецепт а".into();
        let mut b = Skill::new("b");
        b.triggers = vec!["pytest".into()];
        b.instructions = "рецепт б".into();
        let mut c = Skill::new("c");
        c.triggers = vec![];
        save(dir.path(), &a).unwrap();
        save(dir.path(), &b).unwrap();
        save(dir.path(), &c).unwrap();
        // битый файл
        fs::create_dir_all(dir.path().join("broken")).unwrap();
        fs::write(dir.path().join("broken/skill.brev"), "(skill (name)").unwrap();
        let issues = doctor(dir.path());
        assert!(issues
            .iter()
            .any(|i| i.contains("триггер «pytest» объявлен")));
        assert!(issues.iter().any(|i| i.contains("нет триггеров")));
        assert!(issues.iter().any(|i| i.contains("broken")));
    }

    #[test]
    fn prune_removes_stable_failures() {
        let dir = tempdir().unwrap();
        let mut bad = Skill::new("bad");
        bad.triggers = vec!["x".into()];
        bad.instructions = "плохой".into();
        bad.stats = SkillStats {
            uses: 10,
            ok: 1,
            fail: 9,
            tokens: 0,
        };
        let mut good = Skill::new("good");
        good.triggers = vec!["y".into()];
        good.instructions = "хороший".into();
        good.stats = SkillStats {
            uses: 10,
            ok: 9,
            fail: 1,
            tokens: 0,
        };
        save(dir.path(), &bad).unwrap();
        save(dir.path(), &good).unwrap();
        let removed = prune(dir.path(), 5, 0.8);
        assert_eq!(removed, vec!["bad"]);
        let (skills, _) = load_dir(dir.path());
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "good");
    }

    #[test]
    fn economy_report_shows_advantage() {
        let s = Skill::from_brev(FIX).unwrap();
        let m = Match {
            skill: s,
            score: 1.0,
            hits: 1,
        };
        // MCP-стиль: 10 серверов × 10 схем × ~2000 байт
        let (ours, mcp) = economy_report(Some(&m), 10 * 10 * 2000);
        assert_eq!(ours, m.injected_tokens());
        assert_eq!(mcp, 50000);
        assert!(ours < mcp / 10, "навык должен быть на порядок дешевле");
        let (ours0, _) = economy_report(None, 1000);
        assert_eq!(ours0, 0, "без совпадения — ноль инъекций");
    }

    #[test]
    fn slugify_and_keywords_filter_noise() {
        let kw = keywords("создай файл отчёта для проекта отчет", 5);
        assert!(kw.contains(&"отчёта".to_string()) || kw.contains(&"отчет".to_string()));
        assert!(!kw.contains(&"создай".to_string()));
        assert!(!kw.contains(&"файл".to_string()));
        assert_eq!(slugify("привет петя покороче"), "привет-петя-покороче");
        assert_eq!(sanitize_name("a b/c!"), "a-b-c");
    }
}

#[cfg(test)]
mod defaults_tests {
    use super::{ensure_defaults, load_dir, skill_path};
    use std::fs;

    #[test]
    fn seeds_once_and_respects_custom() {
        let t = tempfile::TempDir::new().unwrap();
        let added = ensure_defaults(t.path());
        assert_eq!(added.len(), 3, "засеяно 3 навыка");
        let (skills, issues) = load_dir(t.path());
        assert!(issues.is_empty(), "issues: {issues:?}");
        assert_eq!(skills.len(), 3);
        // повторный вызов — ничего не пишет
        assert!(ensure_defaults(t.path()).is_empty());
        // пользовательский навык с тем же именем не затирается
        fs::write(
            skill_path(t.path(), "pytest-fix"),
            "(skill (name \"pytest-fix\") (desc \"custom\") (trigger \"тест\") (tag \"t\") (tools) (instructions \"моё\") (version 9) (enabled true) (stats (uses 0) (ok 0) (fail 0) (tokens 0)))\n",
        )
        .unwrap();
        assert!(ensure_defaults(t.path()).is_empty());
        let (skills, _) = load_dir(t.path());
        let custom = skills.iter().find(|s| s.name == "pytest-fix").unwrap();
        assert_eq!(custom.version, 9);
        assert_eq!(custom.description, "custom");
    }
}
