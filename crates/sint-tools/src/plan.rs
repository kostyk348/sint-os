//! План задачи: список шагов со статусами, который агент ведёт сам.
//!
//! Экономика как у навыков/памяти: план — это brev-файл
//! `.sint/plan/current.brev` в workspace; в контекст он НЕ подмешивается
//! (модель видит план только через собственные вызовы тула), а харнесс
//! рисует его из событий `plan` стрима. Тул заменяет план целиком —
//! модель каждый раз отправляет актуальное состояние (как todo-списки
//! в зрелых харнессах), это проще и надёжнее диффов.

use std::fs;
use std::path::{Path, PathBuf};

use crate::{Tool, ToolCtx, ToolResult};
use sint_brev::{parse, section_str};

/// Статусы шага плана.
pub const PLAN_STATUSES: [&str; 3] = ["pending", "in_progress", "done"];

/// Шаг плана: заголовок + статус.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanStep {
    pub title: String,
    pub status: String,
}

/// Парсинг шагов из аргументов тула (`{"steps":[{"title","status"}...]}`).
pub fn steps_from_json(v: &serde_json::Value) -> Vec<PlanStep> {
    v["steps"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let title = s["title"].as_str()?.trim();
                    if title.is_empty() {
                        return None;
                    }
                    Some(PlanStep {
                        title: title.chars().take(120).collect(),
                        status: s["status"].as_str().unwrap_or("pending").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Число выполненных шагов.
pub fn done_count(steps: &[PlanStep]) -> usize {
    steps.iter().filter(|s| s.status == "done").count()
}

/// Краткая сводка «2/3» для ответа тула и событий.
pub fn progress(steps: &[PlanStep]) -> String {
    format!("{}/{}", done_count(steps), steps.len())
}

/// Файл плана (`.sint/plan/current.brev` от корня workspace).
pub fn plan_path(root: &Path) -> PathBuf {
    root.join(".sint").join("plan").join("current.brev")
}

/// Сохранить план целиком. Err — если шаги невалидны.
pub fn save_plan(root: &Path, steps: &[PlanStep]) -> Result<(), String> {
    if steps.is_empty() {
        return Err("план пуст — минимум 1 шаг".into());
    }
    if steps.len() > 12 {
        return Err("план больше 12 шагов — разбей задачу".into());
    }
    for s in steps {
        if s.title.trim().is_empty() {
            return Err("пустой заголовок шага".into());
        }
        if !PLAN_STATUSES.contains(&s.status.as_str()) {
            return Err(format!(
                "статус «{}» — ожидается {}",
                s.status,
                PLAN_STATUSES.join(" / ")
            ));
        }
    }
    let p = plan_path(root);
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| format!("mkdir: {e}"))?;
    }
    let esc = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('\n', "\\n")
            .replace('"', "\\\"")
    };
    let mut out = format!(
        "(plan (updated {})\n",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    for s in steps {
        out.push_str(&format!(
            "  (step (title \"{}\") (status \"{}\"))\n",
            esc(&s.title),
            esc(&s.status)
        ));
    }
    out.push_str(")\n");
    fs::write(&p, out).map_err(|e| format!("запись {p:?}: {e}"))?;
    Ok(())
}

/// Загрузить план (None — файла/раздела нет; битые шаги пропускаются).
pub fn load_plan(root: &Path) -> Option<Vec<PlanStep>> {
    let src = fs::read_to_string(plan_path(root)).ok()?;
    let items = parse(&src).ok()?;
    let node = items.iter().find(|v| v.head() == Some("plan"))?;
    let l = node.list()?;
    let mut out = Vec::new();
    for v in l {
        if v.head() != Some("step") {
            continue;
        }
        let Some(sl) = v.list() else { continue };
        let title = section_str(sl, "title").unwrap_or_default();
        let status = section_str(sl, "status").unwrap_or_else(|| "pending".into());
        if !title.is_empty() {
            out.push(PlanStep { title, status });
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Тул `plan`: агент отправляет актуальное состояние всего плана.
pub struct PlanTool;

impl Tool for PlanTool {
    fn name(&self) -> &str {
        "plan"
    }
    fn description(&self) -> &str {
        "Вести план задачи: список шагов со статусами pending/in_progress/done. \
         При каждом вызове отправляй ПОЛНОЕ актуальное состояние плана; \
         отмечай шаг in_progress перед началом и done по завершении."
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "maxItems": 12,
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": {"type": "string", "description": "Заголовок шага (до 120 символов)"},
                            "status": {"type": "string", "enum": PLAN_STATUSES.to_vec()}
                        },
                        "required": ["title", "status"]
                    },
                    "description": "Все шаги плана целиком"
                }
            },
            "required": ["steps"],
            "additionalProperties": false
        })
    }
    fn run(&self, args: &serde_json::Value, ctx: &ToolCtx) -> ToolResult {
        let steps = steps_from_json(args);
        if steps.is_empty() {
            return ToolResult::err("plan: нужен непустой steps");
        }
        if let Err(e) = save_plan(&ctx.root, &steps) {
            return ToolResult::err(e);
        }
        ToolResult::ok(format!(
            "план сохранён: {} — {}",
            progress(&steps),
            steps
                .iter()
                .map(|s| format!(
                    "[{}] {}",
                    match s.status.as_str() {
                        "done" => "x",
                        "in_progress" => ">",
                        _ => " ",
                    },
                    s.title
                ))
                .collect::<Vec<_>>()
                .join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCtx;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("sint-plan-{}-test", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn steps(v: &[(&str, &str)]) -> Vec<PlanStep> {
        v.iter()
            .map(|(t, s)| PlanStep {
                title: t.to_string(),
                status: s.to_string(),
            })
            .collect()
    }

    #[test]
    fn roundtrip_brev() {
        let root = tmp();
        save_plan(
            &root,
            &steps(&[
                ("Изучить", "done"),
                ("Написать", "in_progress"),
                ("Проверить", "pending"),
            ]),
        )
        .unwrap();
        let back = load_plan(&root).expect("план загрузился");
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].status, "done");
        assert_eq!(back[1].title, "Написать");
        assert_eq!(progress(&back), "1/3");
    }

    #[test]
    fn lint_gates() {
        let root = tmp();
        assert!(save_plan(&root, &[]).is_err(), "пустой план");
        assert!(
            save_plan(&root, &steps(&[("шаг", "неведомо")])).is_err(),
            "плохой статус"
        );
        let many: Vec<PlanStep> = (0..13)
            .map(|i| PlanStep {
                title: format!("шаг {i}"),
                status: "pending".into(),
            })
            .collect();
        assert!(save_plan(&root, &many).is_err(), "13 шагов");
    }

    #[test]
    fn tool_runs_and_reports() {
        let root = tmp();
        let ctx = ToolCtx::new(root.clone(), 5, 4096);
        let r = PlanTool.run(
            &serde_json::json!({"steps": [
                {"title": "Раз", "status": "done"},
                {"title": "Два", "status": "pending"}
            ]}),
            &ctx,
        );
        assert!(r.ok, "{}", r.output);
        assert!(r.output.contains("1/2"));
        assert!(plan_path(&root).exists());
        let r = PlanTool.run(&serde_json::json!({"steps": []}), &ctx);
        assert!(!r.ok);
    }

    #[test]
    fn json_parsing() {
        let steps = steps_from_json(&serde_json::json!({
            "steps": [
                {"title": "  "},
                {"title": "ок", "status": "done"},
                {"title": "дефолт"}
            ]
        }));
        assert_eq!(
            steps.len(),
            2,
            "пустой заголовок отброшен, статус по умолчанию"
        );
        assert_eq!(steps[1].status, "pending");
    }
}
