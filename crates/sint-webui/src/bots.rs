//! Боты v1.0: именованные профили агентов в workspace `.sint/bots.json`.
//! Бот = системный промпт + провайдер-override + allowlist навыков + лимиты
//! (max_turns, budget_tokens) + цвет/иконка. Чат принимает `bot` и строит
//! AgentConfig из профиля. Файл отсутствует → засев трёх дефолтов (0 токенов).

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[derive(Clone, Debug)]
pub struct Bot {
    pub name: String,
    /// Системный промпт (роль бота).
    pub system: String,
    /// Override провайдера (None — серверный default).
    pub provider: Option<String>,
    /// Allowlist навыков (пусто — все включённые).
    pub skills: Vec<String>,
    pub max_turns: u32,
    /// Бюджет токенов на сессию (0 — без лимита).
    pub budget_tokens: u64,
    /// Цвет чипа в GUI (hex).
    pub color: String,
    pub created: u64,
}

impl Bot {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "system": self.system,
            "provider": self.provider,
            "skills": self.skills,
            "max_turns": self.max_turns,
            "budget_tokens": self.budget_tokens,
            "color": self.color,
            "created": self.created,
        })
    }

    fn from_json(v: &Value) -> Option<Bot> {
        let name = v["name"].as_str()?.to_string();
        Some(Bot {
            name,
            system: v["system"].as_str().unwrap_or_default().to_string(),
            provider: v["provider"].as_str().map(str::to_string),
            skills: v["skills"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            max_turns: v["max_turns"].as_u64().unwrap_or(24) as u32,
            budget_tokens: v["budget_tokens"].as_u64().unwrap_or(0),
            color: v["color"].as_str().unwrap_or("#58a6ff").to_string(),
            created: v["created"].as_u64().unwrap_or(0),
        })
    }
}

pub const DEFAULT_COLORS: &[(&str, &str)] = &[
    ("dev", "#58a6ff"),
    ("review", "#3fb950"),
    ("explore", "#d29922"),
];

/// Дефолтная тройка ботов — зеркала ролей SINT: Скриптовый мутатор (автомат),
/// LLM-воркер, историк. В mock-режиме работают без токенов.
pub fn seed_defaults() -> Vec<Bot> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    vec![
        Bot {
            name: "Разработчик".into(),
            system: "Ты SINT-бот «Разработчик»: пишешь и правишь код в workspace, запускаешь shell-команды и тесты, чинишь падения. Проговаривай коротко, что делаешь и почему — не вызывай инструменты подряд молча; в конце скажи словами, что изменено и как проверено. Артефакты оформляй файлами."
                .into(),
            provider: None,
            skills: vec![],
            max_turns: 24,
            budget_tokens: 0,
            color: "#58a6ff".into(),
            created: now,
        },
        Bot {
            name: "Ревизор".into(),
            system: "Ты SINT-бот «Ревизор»: проверяешь код и артефакты, ищешь дефекты, не изменяешь файлы без явной просьбы. Отвечай словами: что в порядке, что сломано и почему — со ссылками на файл и строку; утверждения только из прочитанного кода."
                .into(),
            provider: None,
            skills: vec![],
            max_turns: 12,
            budget_tokens: 0,
            color: "#3fb950".into(),
            created: now + 1,
        },
        Bot {
            name: "Исследователь".into(),
            system: "Ты SINT-бот «Исследователь»: разбираешься в кодовой базе и данных, объясняешь, как что устроено, и предлагаешь план действий. Твой главный результат — связный текст с выводами, а не перечень вызовов инструментов."
                .into(),
            provider: None,
            skills: vec![],
            max_turns: 16,
            budget_tokens: 0,
            color: "#d29922".into(),
            created: now + 2,
        },
    ]
}

pub fn bots_path(workspace: &Path) -> PathBuf {
    workspace.join(".sint").join("bots.json")
}

pub fn load(workspace: &Path) -> Vec<Bot> {
    let path = bots_path(workspace);
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            let bots = v["bots"]
                .as_array()
                .map(|a| a.iter().filter_map(Bot::from_json).collect::<Vec<_>>())
                .unwrap_or_default();
            if !bots.is_empty() {
                return bots;
            }
        }
    }
    let bots = seed_defaults();
    let _ = save(workspace, &bots); // лучший вариант — молча
    bots
}

pub fn save(workspace: &Path, bots: &[Bot]) -> Result<(), String> {
    let path = bots_path(workspace);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let v = json!({"bots": bots.iter().map(|b| b.to_json()).collect::<Vec<_>>()});
    std::fs::write(&path, v.to_string()).map_err(|e| e.to_string())
}

pub fn upsert(workspace: &Path, bot: Bot) -> Result<(), String> {
    let mut bots = load(workspace);
    bots.retain(|b| b.name != bot.name);
    bots.push(bot);
    bots.sort_by(|a, b| a.created.cmp(&b.created));
    save(workspace, &bots)
}

pub fn delete(workspace: &Path, name: &str) -> Result<bool, String> {
    let mut bots = load(workspace);
    let before = bots.len();
    bots.retain(|b| b.name != name);
    if bots.len() == before {
        return Ok(false);
    }
    save(workspace, &bots)?;
    Ok(true)
}

pub fn find(workspace: &Path, name: &str) -> Option<Bot> {
    load(workspace).into_iter().find(|b| b.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        // Уникальная папка на вызов: тесты гоняются параллельно в одном
        // процессе, общая директория приводила к гонке load/upsert (на CI
        // left: 24 vs right: 40 — второй load() перезасеивал дефолты).
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "sint-bots-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn seed_upsert_delete_roundtrip() {
        let ws = tmp();
        // первый load — засев дефолтов и запись файла
        let bots = load(&ws);
        assert_eq!(bots.len(), 3);
        assert!(bots.iter().any(|b| b.name == "Разработчик"));
        // upsert по имени заменяет
        let mut dev = bots[0].clone();
        dev.max_turns = 40;
        upsert(&ws, dev).unwrap();
        let bots = load(&ws);
        assert_eq!(bots.len(), 3);
        assert_eq!(
            bots.iter()
                .find(|b| b.name == "Разработчик")
                .unwrap()
                .max_turns,
            40
        );
        // delete
        assert!(delete(&ws, "Ревизор").unwrap());
        assert!(!delete(&ws, "Ревизор").unwrap());
        assert_eq!(load(&ws).len(), 2);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn find_and_json_roundtrip() {
        let ws = tmp();
        load(&ws);
        let b = find(&ws, "Исследователь").unwrap();
        let v = b.to_json();
        let back = Bot::from_json(&v).unwrap();
        assert_eq!(back.name, b.name);
        assert_eq!(back.color, b.color);
        let _ = std::fs::remove_dir_all(&ws);
    }
}
