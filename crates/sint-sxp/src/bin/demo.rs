//! Демо-сервер SXP: детерминированный процесс для тестов и примеров.
//! Протокол — NDJSON over stdio, см. crates/sint-sxp/src/lib.rs.

use std::io::{BufRead, Write as _};
use std::process::exit;

// Манифест-образец для отладки клиентов SXP (используется тестами вручную).
#[allow(dead_code)]
const MANIFEST: &str = r#"{"ok":true,"tools":[
 {"name":"calc","summary":"арифметика: a op b (+-*)","hash":"c0"},
 {"name":"when","summary":"дата-время сервера","hash":"d1"},
 {"name":"hash","summary":"blake3-хэш строки text","hash":"e2"}]}"#;

fn manifest_json() -> String {
    serde_json::json!({"ok":true,"tools":[
        {"name":"calc","summary":"арифметика: a op b (+-*)","hash":"c0"},
        {"name":"when","summary":"дата-время сервера","hash":"d1"},
        {"name":"hash","summary":"blake3-хэш строки text","hash":"e2"}
    ]})
    .to_string()
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            let _ = writeln!(out, "{}", r#"{"ok":false,"error":"не NDJSON"}"#);
            let _ = out.flush();
            continue;
        };
        match v["op"].as_str() {
            Some("hello") => {
                let _ = writeln!(
                    out,
                    "{}",
                    r#"{"ok":true,"proto":1,"name":"demo","version":"0.3.0"}"#
                );
            }
            Some("manifest") => {
                // Компакт: имена + однострочник + hash схемы. БЕЗ полных схем.
                // ВАЖНО: одна строка — транспорт строго NDJSON.
                let _ = writeln!(out, "{}", manifest_json());
            }
            Some("schema") => {
                let tool = v["tool"].as_str().unwrap_or("");
                let schema = match tool {
                    "calc" => serde_json::json!({
                        "type":"object",
                        "properties":{"a":{"type":"number"},"b":{"type":"number"},"op":{"type":"string","enum":["+","-","*"]}},
                        "required":["a","b","op"]
                    }),
                    "when" => {
                        serde_json::json!({"type":"object","properties":{},"additionalProperties":false})
                    }
                    "hash" => serde_json::json!({
                        "type":"object",
                        "properties":{"text":{"type":"string"}},
                        "required":["text"]
                    }),
                    _ => serde_json::Value::Null,
                };
                if schema.is_null() {
                    let _ = writeln!(
                        out,
                        "{}",
                        format!(r#"{{"ok":false,"error":"нет инструмента {tool}"}}"#)
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{}",
                        format!(r#"{{"ok":true,"tool":"{tool}","schema":{schema}}}"#)
                    );
                }
            }
            Some("invoke") => {
                let tool = v["tool"].as_str().unwrap_or("");
                let args = &v["args"];
                let result = match tool {
                    "calc" => {
                        let a = args["a"].as_f64().unwrap_or(0.0);
                        let b = args["b"].as_f64().unwrap_or(0.0);
                        let r = match args["op"].as_str() {
                            Some("+") => a + b,
                            Some("-") => a - b,
                            Some("*") => a * b,
                            _ => {
                                let _ =
                                    writeln!(out, "{}", r#"{"ok":false,"error":"неизвестная op"}"#);
                                let _ = out.flush();
                                continue;
                            }
                        };
                        serde_json::json!({"value": r})
                    }
                    "when" => serde_json::json!({"now": "2026-12-08T00:00:00Z"}),
                    "hash" => {
                        let text = args["text"].as_str().unwrap_or("").as_bytes();
                        let mut h = blake3::Hasher::new();
                        h.update(text);
                        serde_json::json!({"hex": h.finalize().to_hex().to_string()})
                    }
                    _ => {
                        let _ = writeln!(
                            out,
                            "{}",
                            format!(r#"{{"ok":false,"error":"нет инструмента {tool}"}}"#)
                        );
                        let _ = out.flush();
                        continue;
                    }
                };
                let _ = writeln!(out, "{}", format!(r#"{{"ok":true,"result":{result}}}"#));
            }
            Some("shutdown") => {
                let _ = writeln!(out, "{}", r#"{"ok":true,"bye":true}"#);
                let _ = out.flush();
                exit(0);
            }
            _ => {
                let _ = writeln!(out, "{}", r#"{"ok":false,"error":"неизвестный op"}"#);
            }
        }
        let _ = out.flush();
    }
}
