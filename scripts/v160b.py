#!/usr/bin/env python3
"""v1.6.0 часть 2: sint-agent (skill_create, дистилляция, промпт, ok/✗),
webui (source бейджи), версии, CHANGELOG."""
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

AG = 'crates/sint-agent/src/lib.rs'
API = 'crates/sint-webui/src/api.rs'
H = 'crates/sint-webui/src/index.html'

# ══ AgentConfig: skill_distill ══════════════════════════════════════════
patch(AG, '''    /// Минимум шагов в транскрипте для авто-создания (борьба с шумом).
    pub skill_min_steps: u32,''',
'''    /// Минимум шагов в транскрипте для авто-создания (борьба с шумом).
    pub skill_min_steps: u32,
    /// Дистилляция навыка LLM-вызовом после успеха (фолбэк — фабрика).
    pub skill_distill: bool,''', 'cfg: skill_distill')

patch(AG, '''            skill_auto_create: true,
            skill_min_steps: 2,''',
'''            skill_auto_create: true,
            skill_min_steps: 2,
            skill_distill: true,''')

# ══ трасса инструментов: ok/✗ ═══════════════════════════════════════════
patch(AG, '''        let mut tool_seq: Vec<(String, String)> = Vec::new();''',
'''        let mut tool_seq: Vec<(String, String, bool)> = Vec::new();''',
'cfg: tool_seq с ok')

patch(AG, '''        tool_seq.push((tc.name.clone(), tc.arguments.chars().take(120).collect()));''',
'''        tool_seq.push((tc.name.clone(), tc.arguments.chars().take(120).collect(), result.ok));''',
'cfg: push ok')

# ══ путь создания: дистилляция → фабрика v2, SXP-зависимости, линт ══════
patch(AG, '''            if self.cfg.skill_auto_create
                && success
                && tool_seq.len() >= self.cfg.skill_min_steps as usize
            {
                let sk = Factory::from_transcript(user_prompt, &tool_seq, &final_text);
                if !sint_skills::skill_path(dir, &sk.name).exists() {
                    match sint_skills::save(dir, &sk) {
                        Ok(_) => {
                            self.save_event(&serde_json::json!({
                                "t": "skill_created",
                                "name": sk.name,
                                "steps": tool_seq.len(),
                            }));
                        }
                        Err(e) => eprintln!("[sint] авто-создание навыка не удалось: {e}"),
                    }
                }
            }''',
'''            if self.cfg.skill_auto_create
                && success
                && tool_seq.len() >= self.cfg.skill_min_steps as usize
            {
                // SXP-зависимости: серверы, чьи инструменты реально использовались
                let sxp_deps: Vec<(String, String)> = self
                    .cfg
                    .sxp_dir
                    .as_deref()
                    .map(SxpRegistry::enabled_servers)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(name, _)| {
                        let pfx = format!("sxp_{name}_");
                        tool_seq.iter().any(|(t, _, _)| t.starts_with(&pfx))
                    })
                    .collect();
                let sk = self.distill_skill(user_prompt, &tool_seq, &final_text, &sxp_deps);
                // линтер (путь гермеса): reject → навык не сохраняем вовсе
                let rejects = sint_skills::lint_skill(&sk)
                    .into_iter()
                    .filter(|i| i.starts_with("reject"))
                    .collect::<Vec<_>>();
                if rejects.is_empty() && !sint_skills::skill_path(dir, &sk.name).exists() {
                    match sint_skills::save(dir, &sk) {
                        Ok(_) => {
                            self.save_event(&serde_json::json!({
                                "t": "skill_created",
                                "name": sk.name,
                                "steps": tool_seq.len(),
                                "source": sk.source,
                            }));
                        }
                        Err(e) => eprintln!("[sint] авто-создание навыка не удалось: {e}"),
                    }
                }
            }''', 'agent: ветка авто-создания v2')

# ══ дистилляция + parse_distill + skill_create tool ═════════════════════
patch(AG, '''    /// Записать результат tool-вызова в историю/журнал (общая точка).''',
'''    /// Дистилляция навыка из успешного транскрипта (путь гермеса: уроки, не лог).
    /// Один LLM-вызов со структурным промптом; mock не тратится, любой сбой —
    /// фолбэк в детерминированную фабрику v2.
    fn distill_skill(
        &mut self,
        prompt: &str,
        tool_seq: &[(String, String, bool)],
        summary: &str,
        sxp_deps: &[(String, String)],
    ) -> Skill {
        let fallback = || Factory::from_transcript(prompt, tool_seq, summary, sxp_deps);
        if self.provider.name() == "mock" || !self.cfg.skill_distill {
            return fallback();
        }
        let trace = tool_seq
            .iter()
            .map(|(t, a, ok)| format!("- {}{}: {}", if *ok { "" } else { "✗ (упал) " }, t, a))
            .collect::<Vec<_>>()
            .join("\\n");
        let sxp = if sxp_deps.is_empty() {
            String::new()
        } else {
            format!(
                "\\n\\nSXP-серверы сессии (в навык — секция «SXP-зависимости» с командой подключения): {}",
                sxp_deps
                    .iter()
                    .map(|(n, c)| format!("{n} ({c})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let req = sint_llm::ChatRequest {
            model: self.provider.model().to_string(),
            system: Some(DISTILL_SYSTEM.into()),
            messages: vec![sint_llm::Message::user(format!(
                "Задача: {prompt}\\n\\nТрасса инструментов:\\n{trace}\\n\\nИтог: {summary}{sxp}"
            ))],
            tools: vec![],
            temperature: 0.2,
            max_tokens: Some(1200),
            stream: false,
        };
        match self.provider.chat(&req) {
            Ok(resp) => match parse_distill(&resp.content) {
                Some((name, desc, triggers, instructions, tools))
                    if instructions.chars().count() >= 80 =>
                {
                    let mut s = Skill::new(
                        sint_skills::sanitize_name(&name).chars().take(48).collect::<String>(),
                    );
                    s.description = desc.chars().take(200).collect();
                    s.triggers = triggers
                        .into_iter()
                        .map(|t| t.chars().take(40).collect::<String>())
                        .filter(|t| !t.trim().is_empty())
                        .take(5)
                        .collect();
                    s.instructions = instructions.chars().take(16000).collect();
                    s.tools = tools;
                    s.source = "авто".into();
                    s
                }
                _ => fallback(),
            },
            Err(_) => fallback(),
        }
    }

    /// Записать результат tool-вызова в историю/журнал (общая точка).''',
'agent: distill_skill')

patch(AG, '''// ━━━━━━━━━━ реестры ━━━━━━━━━━''',
'''/// Системный промпт дистилляции навыка: уроки, не лог (стандарт гермеса).
const DISTILL_SYSTEM: &str = r#"Ты дистиллируешь успешный опыт агента в переиспользуемый навык. Верни ТОЛЬКО JSON: {"name": "kebab-имя до 48 символов", "description": "одна строка — что делает", "triggers": ["1-5 подстрок, которые вероятно встретятся в похожем запросе"], "instructions": "тело навыка", "tools": ["использованные инструменты"]}.
Тело навыка — уроки, не лог: секции «Когда применять» (1 строка), «Процедура» (шаги по порядку с рабочими командами), «Подводные камни» (что реально ломалось и как обошли), «Проверка» (как убедиться в успехе). Обобщай повторяемое, не пересказывай транскрипт построчно; не вставляй одноразовые пути/имена, если они не суть приёма; для SXP-инструментов добавь секцию «SXP-зависимости» с командой подключения сервера."#;

/// Разбор ответа дистилляции: первый { … последний } → JSON навыка.
fn parse_distill(
    text: &str,
) -> Option<(String, String, Vec<String>, String, Vec<String>)> {
    let s = text.trim();
    let a = s.find('{')?;
    let b = s.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(&s[a..=b]).ok()?;
    let str_arr = |key: &str| -> Vec<String> {
        v.get(key)
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some((
        v.get("name")?.as_str()?.to_string(),
        v.get("description")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        str_arr("triggers"),
        v.get("instructions")?.as_str()?.to_string(),
        str_arr("tools"),
    ))
}

// ━━━━━━━━━━ skill_create: агент сам фиксирует навык (путь гермеса) ━━━━━━━━━━

/// Инструмент создания навыка самим агентом. Субагентам недоступен.
struct SkillCreateToolDef {
    /// Каталог библиотеки навыков.
    dir: Option<std::path::PathBuf>,
}

impl Tool for SkillCreateToolDef {
    fn name(&self) -> &str {
        "skill_create"
    }

    fn description(&self) -> &str {
        "Сохранить проверенный приём как переиспользуемый навык. Тело — уроки, не лог: \
         секции «Когда применять», «Процедура» (шаги с рабочими командами), \
         «Подводные камни» (что ломалось и как обошли), «Проверка»; для SXP — \
         «SXP-зависимости» с командами подключения серверов."
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "короткое kebab-имя (до 48 символов)"},
                "description": {"type": "string", "description": "одна строка — что делает навык"},
                "triggers": {"type": "array", "items": {"type": "string"},
                    "description": "1–5 подстрок, вероятно встречающихся в похожем запросе"},
                "instructions": {"type": "string", "description": "тело навыка: уроки, не лог"},
                "tools": {"type": "array", "items": {"type": "string"},
                    "description": "опц.: whitelist инструментов, включая sxp_<сервер>_<тул>"}
            },
            "required": ["name", "description", "triggers", "instructions"]
        })
    }

    fn run(&self, args: &serde_json::Value, _ctx: &ToolCtx) -> ToolResult {
        let Some(dir) = &self.dir else {
            return ToolResult::err("skill_create: библиотека навыков недоступна");
        };
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let desc = args
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let instructions = args
            .get("instructions")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let mut s = Skill::new(sint_skills::sanitize_name(name));
        s.name = s.name.chars().take(48).collect();
        s.description = desc.chars().take(200).collect();
        s.triggers = args
            .get("triggers")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|t| t.chars().take(40).collect::<String>())
                    .filter(|t| !t.trim().is_empty())
                    .take(5)
                    .collect()
            })
            .unwrap_or_default();
        s.instructions = instructions.chars().take(16000).collect();
        s.tools = args
            .get("tools")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        s.source = "агент".into();
        let issues = sint_skills::lint_skill(&s);
        let rejects: Vec<_> = issues
            .iter()
            .filter(|i| i.starts_with("reject"))
            .cloned()
            .collect();
        if !rejects.is_empty() {
            return ToolResult::err(format!("skill_create отклонён: {}", rejects.join("; ")));
        }
        if sint_skills::skill_path(dir, &s.name).exists() {
            return ToolResult::err(format!(
                "навык «{}» уже есть — выберите другое имя",
                s.name
            ));
        }
        match sint_skills::save(dir, &s) {
            Ok(_) => {
                let warns: Vec<_> = issues
                    .iter()
                    .filter(|i| !i.starts_with("reject"))
                    .cloned()
                    .collect();
                if warns.is_empty() {
                    ToolResult::ok(format!(
                        "навык «{}» сохранён — активируется при совпадении триггеров",
                        s.name
                    ))
                } else {
                    ToolResult::ok(format!(
                        "навык «{}» сохранён; замечания линтера: {}",
                        s.name,
                        warns.join("; ")
                    ))
                }
            }
            Err(e) => ToolResult::err(format!("skill_create: {e}")),
        }
    }
}

// ━━━━━━━━━━ реестры ━━━━━━━━━━''', 'agent: skill_create tool')

# ══ регистрация в assemble (субагентам не даём) ═════════════════════════
patch(AG, '''        let agent = Agent {
            cfg,''',
'''        // skill_create: агент сам фиксирует навыки (субагенту — нельзя).
        if cfg.skills_dir.is_some() {
            registry.register(Box::new(SkillCreateToolDef {
                dir: cfg.skills_dir.clone(),
            }));
        }
        let agent = Agent {
            cfg,''', 'agent: регистрация skill_create')

# ══ системный промпт ×2 (unix + windows): тул-строка и пункт 9 ═══════════
patch(AG, '''Инструменты: bash, read_file, write_file, edit_file, glob, grep, ls, oracle, done, task.''',
'''Инструменты: bash, read_file, write_file, edit_file, glob, grep, ls, oracle, done, task, skill_create.''',
'agent: тул-строка ×2', count=2)

patch(AG, '''Отвечай на языке пользователя; пояснения короткие и по делу, без воды."#;''',
'''9. Успешный многошаговый процесс (или путь, найденный после ошибок) — зафиксируй как навык: skill_create {name, description, triggers, instructions}. Тело — уроки, не лог: «Когда применять / Процедура (с рабочими командами) / Подводные камни (что ломалось) / Проверка»; для SXP-инструментов — «SXP-зависимости» с командой подключения сервера. Не фиксируй тривиальное (1–2 шага) и то, что и так есть в контексте.
Отвечай на языке пользователя; пояснения короткие и по делу, без воды."#;''',
'agent: пункт 9 ×2', count=2)

print('agent done, FAILED:', FAILED)
