//! sint-sxp — SXP (SINT eXchange Protocol): свой протокол внешних
//! инструментов, замена MCP, спроектированная под экономию токенов.
//!
//! Три контраста с MCP:
//! 1. **Idle = 0 токенов.** Клиент хранит только *fingerprint* манифеста
//!    сервера (blake3 от имён+однострочников+хэшей схем). Пока сервер не
//!    изменился и не нужен — в контекст не попадает ничего. MCP же
//!    инъецирует полные JSON-схемы всех серверов в каждый запрос.
//! 2. **Включается по требованию.** Сервер подключается к сессии только
//!    когда он есть в реестре активных (`servers.json`) и задача совпала
//!    (роутер навыков или явное указание). Схема конкретного инструмента
//!    подтягивается лениво — при первом вызове.
//! 3. **Компактный манифест.** `manifest` возвращает не JSON-Schema, а
//!    кортежи `name/summary/hash` (~15 токенов на сервер), которых агенту
//!    достаточно, чтобы решить, нужен ли инструмент.
//!
//! Транспорт: NDJSON over stdio (спавн процесса, без shell). Сообщения:
//! клиент → сервер: `hello`, `manifest`, `schema {tool}`, `invoke {tool, args}`,
//! `shutdown`; сервер → клиент: `ok/error` с соответствующей нагрузкой.

use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

pub const PROTO_VERSION: u32 = 1;

// ━━━━━━━━━━━━━━━━ клиент ━━━━━━━━━━━━━━━━

/// Краткая запись инструмента из манифеста (БЕЗ полной схемы).
#[derive(Clone, Debug, PartialEq)]
pub struct ToolStub {
    pub name: String,
    pub summary: String,
    /// Хэш схемы на стороне сервера — меняется → схема перечитывается.
    pub hash: String,
}

pub struct SxpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
    pub server_name: String,
}

impl SxpClient {
    /// Запустить сервер (без shell: argv-массив).
    pub fn spawn(program: &str, args: &[&str]) -> Result<SxpClient, String> {
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("SXP: не удалось запустить сервер «{program}»: {e}"))?;
        let mut c = SxpClient {
            stdin: child.stdin.take(),
            stdout: child.stdout.take().map(BufReader::new),
            child,
            server_name: String::new(),
        };
        let hello = c.request(&json!({"op": "hello"}))?;
        c.server_name = hello["name"].as_str().unwrap_or("unnamed").to_string();
        let proto = hello["proto"].as_u64().unwrap_or(0);
        if proto != PROTO_VERSION as u64 {
            c.kill();
            return Err(format!(
                "SXP: сервер «{program}» говорит на протоколе v{proto}, клиент v{PROTO_VERSION}"
            ));
        }
        Ok(c)
    }

    fn request(&mut self, msg: &Value) -> Result<Value, String> {
        let stdin = self.stdin.as_mut().ok_or("SXP: stdin закрыт")?;
        writeln!(stdin, "{msg}").map_err(|e| format!("SXP: запись: {e}"))?;
        stdin.flush().map_err(|e| format!("SXP: flush: {e}"))?;
        let stdout = self.stdout.as_mut().ok_or("SXP: stdout закрыт")?;
        let mut line = String::new();
        let n = stdout
            .read_line(&mut line)
            .map_err(|e| format!("SXP: чтение: {e}"))?;
        if n == 0 {
            return Err("SXP: сервер закрыл поток".into());
        }
        serde_json::from_str(line.trim()).map_err(|e| format!("SXP: ответ не NDJSON: {e}"))
    }

    fn check_ok(&self, resp: &Value) -> Result<Value, String> {
        if resp["ok"].as_bool() == Some(true) {
            Ok(resp.clone())
        } else {
            Err(format!(
                "SXP: {}",
                resp["error"].as_str().unwrap_or("ошибка без описания")
            ))
        }
    }

    /// Компактный манифест: имена + однострочники + хэши схем.
    pub fn manifest(&mut self) -> Result<Vec<ToolStub>, String> {
        let resp = self.request(&json!({"op": "manifest"}))?;
        self.check_ok(&resp)?["tools"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|t| {
                Ok(ToolStub {
                    name: t["name"].as_str().unwrap_or_default().to_string(),
                    summary: t["summary"].as_str().unwrap_or_default().to_string(),
                    hash: t["hash"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect()
    }

    /// Полная JSON-схема одного инструмента (лениво, по требованию).
    pub fn schema(&mut self, tool: &str) -> Result<Value, String> {
        let resp = self.request(&json!({"op": "schema", "tool": tool}))?;
        self.check_ok(&resp)?["schema"].clone().pipe_ok()
    }

    /// Вызов инструмента.
    pub fn invoke(&mut self, tool: &str, args: &Value) -> Result<String, String> {
        let resp = self.request(&json!({"op": "invoke", "tool": tool, "args": args}))?;
        let r = self.check_ok(&resp)?;
        Ok(r["result"].to_string())
    }

    pub fn shutdown(&mut self) {
        let _ = self.request(&json!({"op": "shutdown"}));
        self.kill();
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.stdin = None;
        self.stdout = None;
    }
}

trait PipeOk {
    fn pipe_ok(self) -> Result<Value, String>;
}
impl PipeOk for Value {
    fn pipe_ok(self) -> Result<Value, String> {
        if self.is_null() {
            Err("SXP: схема отсутствует".into())
        } else {
            Ok(self)
        }
    }
}

impl Drop for SxpClient {
    fn drop(&mut self) {
        self.kill();
    }
}

// ━━━━━━━━━━━━━━━━ fingerprint и кеш ━━━━━━━━━━━━━━━━

/// Fingerprint манифеста: blake3 от «name:summary:hash», отсортированных.
pub fn fingerprint(tools: &[ToolStub]) -> String {
    let mut lines: Vec<String> = tools
        .iter()
        .map(|t| format!("{}:{}:{}", t.name, t.summary, t.hash))
        .collect();
    lines.sort();
    let mut h = blake3::Hasher::new();
    for l in &lines {
        h.update(l.as_bytes());
        h.update(b"\n");
    }
    h.finalize().to_hex().to_string()
}

/// Запись о сервере в кеше.
#[derive(Clone, Debug)]
pub struct CachedServer {
    pub name: String,
    pub cmd: String,
    pub fingerprint: String,
    pub tools: Vec<ToolStub>,
    /// Лениво подтянутые схемы (только тех, что реально вызывались).
    pub schemas: std::collections::BTreeMap<String, Value>,
}

impl CachedServer {
    /// Оценка стоимости инъекции: только схемы реально задействованных
    /// инструментов (байты/4). Не задействовано — ноль.
    pub fn active_tokens(&self, tools_used: &[String]) -> u64 {
        let bytes: usize = tools_used
            .iter()
            .filter_map(|t| self.schemas.get(t))
            .map(|s| s.to_string().len())
            .sum();
        (bytes as f64 / 4.0).ceil() as u64
    }
}

/// Реестр+кеш: `.sint/sxp/servers.json` (активные серверы) и
/// `.sint/sxp/cache.json` (манифесты/схемы). Файлы читаются только при
/// подключении — в idle агентного цикла к ним обращений нет.
pub struct Registry {
    pub dir: PathBuf,
    pub servers: std::collections::BTreeMap<String, CachedServer>,
}

impl Registry {
    pub fn load(dir: impl Into<PathBuf>) -> Registry {
        let dir = dir.into();
        let mut servers = std::collections::BTreeMap::new();
        let cache = dir.join("cache.json");
        if let Ok(text) = std::fs::read_to_string(&cache) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                if let Some(map) = v["servers"].as_object() {
                    for (name, sv) in map {
                        let tools: Vec<ToolStub> = sv["tools"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .iter()
                            .map(|t| ToolStub {
                                name: t["name"].as_str().unwrap_or_default().into(),
                                summary: t["summary"].as_str().unwrap_or_default().into(),
                                hash: t["hash"].as_str().unwrap_or_default().into(),
                            })
                            .collect();
                        let mut schemas = std::collections::BTreeMap::new();
                        if let Some(sm) = sv["schemas"].as_object() {
                            for (k, s) in sm {
                                schemas.insert(k.clone(), s.clone());
                            }
                        }
                        servers.insert(
                            name.clone(),
                            CachedServer {
                                name: name.clone(),
                                cmd: sv["cmd"].as_str().unwrap_or_default().into(),
                                fingerprint: sv["fingerprint"].as_str().unwrap_or_default().into(),
                                tools,
                                schemas,
                            },
                        );
                    }
                }
            }
        }
        Registry { dir, servers }
    }

    fn save(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let mut map = serde_json::Map::new();
        for (name, s) in &self.servers {
            map.insert(
                name.clone(),
                json!({
                    "cmd": s.cmd,
                    "fingerprint": s.fingerprint,
                    "tools": s.tools.iter().map(|t| json!({
                        "name": t.name, "summary": t.summary, "hash": t.hash,
                    })).collect::<Vec<_>>(),
                    "schemas": s.schemas,
                }),
            );
        }
        let path = self.dir.join("cache.json");
        std::fs::write(&path, json!({"servers": map}).to_string())
            .map_err(|e| format!("запись кеша: {e}"))
    }

    /// Подключить сервер: спавн, манифест, сравнение fingerprint.
    /// Если сервер не менялся — кеш переиспользуется (0 перечитанных схем).
    pub fn connect(&mut self, name: &str, cmd: &str) -> Result<Vec<ToolStub>, String> {
        let mut client = SxpClient::spawn(cmd, &[])?;
        let tools = client.manifest()?;
        client.shutdown();
        let fp = fingerprint(&tools);
        let fresh = match self.servers.get(name) {
            Some(old) if old.fingerprint == fp && old.tools == tools => {
                let mut s = old.clone();
                s.cmd = cmd.to_string();
                s
            }
            _ => CachedServer {
                name: name.to_string(),
                cmd: cmd.to_string(),
                fingerprint: fp,
                tools: tools.clone(),
                schemas: Default::default(),
            },
        };
        self.servers.insert(name.to_string(), fresh);
        self.save()?;
        Ok(tools)
    }

    /// Активные серверы (servers.json): карта «имя → команда запуска».
    /// Это единственный источник правды об активации: в idle агент не
    /// обращается ни к этому файлу, ни к серверам — 0 токенов.
    pub fn enabled_servers(dir: &Path) -> Vec<(String, String)> {
        let p = dir.join("servers.json");
        let Ok(text) = std::fs::read_to_string(&p) else {
            return vec![];
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return vec![];
        };
        v["servers"]
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|c| (k, c.to_string())))
            .collect()
    }

    /// Включить сервер для сессий (команда запуска — без shell).
    pub fn enable(dir: &Path, name: &str, cmd: &str) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let p = dir.join("servers.json");
        let mut cur: Vec<(String, String)> = Self::enabled_servers(dir);
        cur.retain(|(k, _)| k != name);
        cur.push((name.to_string(), cmd.to_string()));
        let mut map = serde_json::Map::new();
        for (k, c) in cur {
            map.insert(k, json!(c));
        }
        std::fs::write(&p, json!({"servers": map}).to_string()).map_err(|e| e.to_string())
    }

    /// Выключить сервер.
    pub fn disable(dir: &Path, name: &str) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let p = dir.join("servers.json");
        let mut cur: Vec<(String, String)> = Self::enabled_servers(dir);
        cur.retain(|(k, _)| k != name);
        let mut map = serde_json::Map::new();
        for (k, c) in cur {
            map.insert(k, json!(c));
        }
        std::fs::write(&p, json!({"servers": map}).to_string()).map_err(|e| e.to_string())
    }

    /// Схема инструмента: из кеша, иначе — ленивый запрос к серверу.
    pub fn ensure_schema(&mut self, server: &str, tool: &str) -> Result<Value, String> {
        let cmd = self
            .servers
            .get(server)
            .ok_or_else(|| format!("SXP: сервер «{server}» не подключён"))?
            .cmd
            .clone();
        let has_schema = self
            .servers
            .get(server)
            .and_then(|s| s.schemas.get(tool))
            .is_some();
        if has_schema {
            return Ok(self.servers[server].schemas[tool].clone());
        }
        let mut client = SxpClient::spawn(&cmd, &[])?;
        let schema = client.schema(tool)?;
        client.shutdown();
        let s = self
            .servers
            .get_mut(server)
            .ok_or("сервер исчез из реестра")?;
        s.schemas.insert(tool.to_string(), schema.clone());
        self.save()?;
        Ok(schema)
    }

    /// Вызов инструмента сервера.
    pub fn invoke(&mut self, server: &str, tool: &str, args: &Value) -> Result<String, String> {
        let cmd = self
            .servers
            .get(server)
            .ok_or_else(|| format!("SXP: сервер «{server}» не подключён"))?
            .cmd
            .clone();
        let mut client = SxpClient::spawn(&cmd, &[])?;
        // Схема подтягивается лениво при первом вызове инструмента.
        let _ = self.ensure_schema(server, tool);
        let r = client.invoke(tool, args);
        client.shutdown();
        r
    }

    /// Имена инструментов в виде `sxp_<сервер>_<инструмент>`.
    pub fn bridged_names(&self, server: &str) -> Vec<String> {
        self.servers
            .get(server)
            .map(|s| {
                s.tools
                    .iter()
                    .map(|t| format!("sxp_{server}_{}", t.name))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn fingerprint_stable_and_sensitive() {
        let a = vec![ToolStub {
            name: "t".into(),
            summary: "s".into(),
            hash: "h".into(),
        }];
        let b = a.clone();
        assert_eq!(fingerprint(&a), fingerprint(&b));
        let c = vec![ToolStub {
            name: "t".into(),
            summary: "s2".into(),
            hash: "h".into(),
        }];
        assert_ne!(fingerprint(&a), fingerprint(&c));
        let mut d = a.clone();
        d.push(ToolStub {
            name: "u".into(),
            summary: "x".into(),
            hash: "z".into(),
        });
        assert_ne!(fingerprint(&a), fingerprint(&d));
    }

    #[test]
    fn enabled_servers_roundtrip() {
        let dir = tempdir().unwrap();
        assert!(Registry::enabled_servers(dir.path()).is_empty());
        Registry::enable(dir.path(), "demo", "/usr/bin/sxp-demo").unwrap();
        assert_eq!(
            Registry::enabled_servers(dir.path()),
            vec![("demo".to_string(), "/usr/bin/sxp-demo".to_string())]
        );
        Registry::disable(dir.path(), "demo").unwrap();
        assert!(Registry::enabled_servers(dir.path()).is_empty());
    }
}
