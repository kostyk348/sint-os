#!/usr/bin/env python3
"""v1.6.0: скиллы как у гермеса (Hermes Agent, Nous Research).

- skill_create — агент сам фиксирует навык (lessons, not logs: секции
  «Когда применять / Процедура / Подводные камни / Проверка»).
- Дистилляция после успеха одним LLM-вызовом (mock не тратится), фолбэк —
  детерминированная фабрика v2 с секциями, ok/✗ трассой и SXP-зависимостями
  (sxp connect <имя> "<cmd>" из реестра).
- Линтер навыка (reject/warn) на обоих путях.
- Поле source («штатный/агент/авто») в BREV, API и GUI.
"""
import sys
FAILED = []

def patch(path, old, new, label=None, count=1):
    if label is None:
        label = old.strip().splitlines()[0][:44]
    s = open(path, encoding='utf-8').read()
    n = s.count(old)
    if n != count:
        FAILED.append(f"{label}: count={n}")
        return
    open(path, 'w', encoding='utf-8').write(s.replace(old, new, count))
    print(f"  ok: {label}")

SK = 'crates/sint-skills/src/lib.rs'
AG = 'crates/sint-agent/src/lib.rs'
API = 'crates/sint-webui/src/api.rs'
H = 'crates/sint-webui/src/index.html'

# ══ sint-skills: поле source ════════════════════════════════════════════
patch(SK, '''    /// Whitelist инструментов (пусто — доступны все базовые).
    pub tools: Vec<String>,
    pub version: u32,''',
'''    /// Whitelist инструментов (пусто — доступны все базовые).
    pub tools: Vec<String>,
    /// Откуда навык: «штатный», «агент» (skill_create), «авто» (фабрика/дистиллят).
    pub source: String,
    pub version: u32,''', 'sk: поле source')

patch(SK, '''            instructions: String::new(),
            tools: vec![],
            version: 1,''',
'''            instructions: String::new(),
            tools: vec![],
            source: "авто".into(),
            version: 1,''')

patch(SK, '''            if tools.is_empty() { String::new() } else { tools },
            esc(&self.instructions),
            self.version,''',
'''            if tools.is_empty() { String::new() } else { tools },
            esc(&self.instructions),
            esc(&self.source),
            self.version,''')

patch(SK, '''  (instructions \"{}\")\\n  (version {}) (enabled {})''',
'''  (instructions \"{}\")\\n  (source \"{}\") (version {}) (enabled {})''')

patch(SK, '''        if s.name.is_empty() {
            return Err("пустое имя навыка".into());
        }
        Ok(s)
    }
}''',
'''        if let Some(src) = section_str(l, "source") {
            s.source = src;
        }
        if s.name.is_empty() {
            return Err("пустое имя навыка".into());
        }
        Ok(s)
    }
}''')

# штатные навыки помечаем
for var, nm in (('py', 'python-скрипт'), ('pytest', 'pytest-fix'), ('git', 'git-коммит')):
    patch(SK, f'''    let mut {var} = Skill::new("{nm}");''',
f'''    let mut {var} = Skill::new("{nm}");
    {var}.source = "штатный".into();''')

# ══ lint_skill ══════════════════════════════════════════════════════════
patch(SK, '''/// Фабрика навыков: детерминированный рецепт из фактического транскрипта.
pub struct Factory;''',
'''/// Линтер навыка (в духе гермеса: советующий, не блокирующий).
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
    if s.instructions.matches('\\n').count() < 2 {
        v.push(
            "warn: тело без структуры — разбейте на секции «Когда применять / \
             Процедура / Подводные камни / Проверка»"
                .into(),
        );
    }
    if s.name.chars().count() > 48 {
        v.push("warn: имя длиннее 48 символов".into());
    }
    v
}

/// Фабрика навыков: детерминированный рецепт из фактического транскрипта.
pub struct Factory;''')

# ══ Factory v2 ══════════════════════════════════════════════════════════
patch(SK, '''    /// Создать навык из успешной задачи.
    /// `tool_seq` — фактическая последовательность (инструмент, краткие аргументы).
    pub fn from_transcript(prompt: &str, tool_seq: &[(String, String)], summary: &str) -> Skill {
        let kw = keywords(prompt, 5);
        let mut s = Skill::new(slugify(prompt));
        s.description = format!(
            "авто-навык из сессии: {}",
            summary.chars().take(80).collect::<String>()
        );
        s.triggers = kw.iter().take(3).cloned().collect();
        if s.triggers.is_empty() {
            s.triggers.push(prompt.chars().take(12).collect());
        }
        s.tags = kw.iter().take(2).cloned().collect();
        let mut steps = String::new();
        for (i, (tool, args)) in tool_seq.iter().enumerate() {
            let short: String = args.chars().take(60).collect();
            steps.push_str(&format!("{}. {} {}\\n", i + 1, tool, short));
        }
        s.instructions = format!(
            "Проверенный рецепт ({} шагов):\\n{}Итог: {}",
            tool_seq.len(),
            steps,
            summary.chars().take(120).collect::<String>()
        );
        s.tools = tool_seq.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
        s.tools.sort();
        s.tools.dedup();
        s.stats.uses = 0; // родилась — ещё не применялась
        s
    }
}''',
'''    /// Создать навык из успешной задачи — уроки, не лог (путь гермеса).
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
            "Когда применять: для задач вида «{}».\\n\\nПроцедура (проверено на живой задаче):\\n",
            prompt.chars().take(80).collect::<String>()
        );
        let mut last_ok_bash = String::new();
        let mut failed: Vec<String> = Vec::new();
        let mut prev: Option<(String, String)> = None;
        let mut shown = 0;
        for (tool, args, ok) in tool_seq {
            let short: String = args.chars().take(100).collect();
            if Some((tool.clone(), short.clone())) == prev {
                continue; // подряд-дубликаты шагов не дублируем
            }
            prev = Some((tool.clone(), short.clone()));
            if *ok {
                if shown < 12 {
                    ins.push_str(&format!("{}. {} {}\\n", shown + 1, tool, short));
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
            ins.push_str("1. воспроизвести шаги исходной задачи\\n");
        }
        if !failed.is_empty() {
            ins.push_str("\\nПодводные камни (реальные отказы из сессии):\\n");
            for f in &failed {
                ins.push_str(f);
                ins.push('\\n');
            }
        }
        if !sxp_deps.is_empty() {
            ins.push_str("\\nSXP-зависимости (перед повторением подключите серверы):\\n");
            for (name, cmd) in sxp_deps {
                ins.push_str(&format!("- сервер «{name}»: sxp connect {name} \\"{cmd}\\"\\n"));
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
        ins.push_str(&format!("\\nПроверка: {}.\\n", check));
        s.instructions = ins;
        s.tools = tool_seq.iter().map(|(t, _, _)| t.clone()).collect::<Vec<_>>();
        s.tools.sort();
        s.tools.dedup();
        s.stats.uses = 0; // родилась — ещё не применялась
        s
    }
}''')

print('sint-skills done, FAILED so far:', FAILED)
