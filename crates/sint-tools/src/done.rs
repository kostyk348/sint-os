//! `done` — структурное завершение задачи: единственный способ для агента
//! остановить цикл с осмысленным итогом (по образцу pi-агентов и SINT-ТЗ:
//! ACCEPTED только через явное подтверждение).

use crate::{arg_str, obj_schema, Tool, ToolCtx, ToolResult};
use serde_json::{json, Value};

pub struct DoneTool;

impl Tool for DoneTool {
    fn name(&self) -> &str {
        "done"
    }
    fn description(&self) -> &str {
        "Завершить задачу. Вызывается ОДИН раз, когда результат проверен: передай итоговое summary."
    }
    fn parameters(&self) -> Value {
        obj_schema(
            json!({"summary": {"type": "string", "description": "Что сделано и чем подтверждено"}}),
            &["summary"],
        )
    }
    fn run(&self, args: &Value, _ctx: &ToolCtx) -> ToolResult {
        let summary = arg_str(args, "summary").unwrap_or_else(|| "(без summary)".into());
        ToolResult::ok(format!("DONE: {summary}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCtx;

    #[test]
    fn done_returns_summary() {
        let t = DoneTool;
        let ctx = ToolCtx::new(".", 5, 1000);
        let r = t.run(&json!({"summary": "готово"}), &ctx);
        assert!(r.ok);
        assert_eq!(r.output, "DONE: готово");
        let r = t.run(&json!({}), &ctx);
        assert_eq!(r.output, "DONE: (без summary)");
    }
}
