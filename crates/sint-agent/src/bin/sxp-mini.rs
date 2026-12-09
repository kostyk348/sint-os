//! Минимальный SXP-сервер (пример интеграции + тестовая поддержка).
//! Два инструмента: `echo {text}` и `rev {text}`. Транспорт — NDJSON over stdio.

use std::io::{BufRead, Write as _};
use std::process::exit;

fn manifest() -> String {
    serde_json::json!({"ok":true,"tools":[
        {"name":"echo","summary":"возвращает text как есть","hash":"a1"},
        {"name":"rev","summary":"переворачивает text","hash":"b2"}
    ]})
    .to_string()
}

fn schema(tool: &str) -> Option<serde_json::Value> {
    match tool {
        "echo" | "rev" => Some(serde_json::json!({
            "type":"object",
            "properties":{"text":{"type":"string"}},
            "required":["text"]
        })),
        _ => None,
    }
}

fn invoke(tool: &str, args: &serde_json::Value) -> Option<serde_json::Value> {
    let text = args["text"].as_str().unwrap_or("").to_string();
    match tool {
        "echo" => Some(serde_json::json!({"out": text})),
        "rev" => Some(serde_json::json!({"out": text.chars().rev().collect::<String>()})),
        _ => None,
    }
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let resp = match v["op"].as_str() {
            Some("hello") => {
                serde_json::json!({"ok":true,"proto":1,"name":"mini","version":"0.3.0"})
            }
            Some("manifest") => serde_json::from_str(&manifest()).unwrap(),
            Some("schema") => match schema(v["tool"].as_str().unwrap_or("")) {
                Some(s) => serde_json::json!({"ok":true,"tool":v["tool"],"schema":s}),
                None => serde_json::json!({"ok":false,"error":"нет инструмента"}),
            },
            Some("invoke") => match invoke(v["tool"].as_str().unwrap_or(""), &v["args"]) {
                Some(r) => serde_json::json!({"ok":true,"result":r}),
                None => serde_json::json!({"ok":false,"error":"нет инструмента"}),
            },
            Some("shutdown") => {
                let _ = writeln!(out, "{}", serde_json::json!({"ok":true,"bye":true}));
                let _ = out.flush();
                exit(0);
            }
            _ => serde_json::json!({"ok":false,"error":"неизвестный op"}),
        };
        let _ = writeln!(out, "{resp}");
        let _ = out.flush();
    }
}
