//! SINT-OS Inspector + API v1: локальный веб-инспектор (.eml-ваулт, сессии,
//! навыки, SXP) и полноценный программный API — чат со стримингом, ключи,
//! тарифные планы, журнал расхода. См. api.rs.

pub mod api;
pub mod bots;
pub mod connections;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use api::ServeCtx;
use sint_eml::{Body, SintState, Vault};

const INDEX_HTML: &str = include_str!("index.html");

/// Запустить сервер: инспектор + API v1 (чат/навыки/SXP/подписки).
pub fn serve(ctx: ServeCtx, addr: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    eprintln!(
        "[sint-webui] сервер: http://{addr} (ваулт: {}, сессии: {}{})",
        ctx.vault.display(),
        ctx.sessions.display(),
        if ctx.workspace.is_some() {
            ", чат: вкл"
        } else {
            ", чат: выкл"
        }
    );
    serve_on(listener, ctx)
}

/// Цикл обслуживания на готовом listener (удобно для тестов).
pub fn serve_on(listener: TcpListener, ctx: ServeCtx) -> std::io::Result<()> {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = handle_conn(stream, &ctx);
        });
    }
    Ok(())
}

fn handle_conn(mut stream: TcpStream, ctx: &ServeCtx) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(120)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    // Заголовки: authorization + content-length.
    let mut auth: Option<String> = None;
    let mut content_length = 0usize;
    let mut consumed = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        consumed += 1;
        if consumed > 128 {
            break;
        }
        let lower = h.to_lowercase();
        if lower.starts_with("authorization:") {
            auth = h.split_once(':').map(|(_, v)| v.trim().to_string());
        } else if lower.starts_with("content-length:") {
            content_length = h
                .split_once(':')
                .and_then(|(_, v)| v.trim().parse().ok())
                .unwrap_or(0);
        }
    }
    // Тело запроса (POST JSON).
    let mut body = serde_json::Value::Null;
    if content_length > 0 && content_length < 1_048_576 {
        let mut buf = vec![0u8; content_length];
        reader.read_exact(&mut buf)?;
        body = serde_json::from_slice(&buf).unwrap_or(serde_json::Value::Null);
    }

    // API v1: свой диспетчер (чат может стримить напрямую в сокет).
    if path.starts_with("/api/v1/") {
        // Реальная отмена чата: ■ в GUI / закрытие вкладки рвут TCP.
        let cancel = api::CancelHandle::new();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        if method == "POST" && path == "/api/v1/chat" {
            if let Ok(probe) = stream.try_clone() {
                cancel.watch_tcp(probe, stop_rx);
            }
        }
        let resp = api::handle(
            ctx,
            &method,
            &path,
            &body,
            auth.as_deref(),
            &mut stream,
            &cancel,
        );
        // Прогон завершён: будить watcher, чтобы он дропнул клон сокета —
        // иначе соединение остаётся открытым и клиент не видит EOF.
        let _ = stop_tx.send(());
        drop(stop_tx);
        if let Some(r) = resp {
            let head = format!(
                "HTTP/1.1 {status} {text}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n",
                status = r.status,
                text = status_text(r.status),
                len = r.body.len(),
            );
            stream.write_all(head.as_bytes())?;
            stream.write_all(&r.body)?;
            stream.flush()?;
        }
        return Ok(());
    }

    let (status, ct, body_bytes) = if method != "GET" {
        (
            405,
            "application/json; charset=utf-8",
            br#"{"error":"method not allowed"}"#.to_vec(),
        )
    } else {
        route(&ctx.vault, &ctx.sessions, &path)
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status_text(status),
        body_bytes.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body_bytes)?;
    stream.flush()
}

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    }
}

fn route(base: &Path, sessions: &Path, path: &str) -> (u16, &'static str, Vec<u8>) {
    let path = path.split('?').next().unwrap_or(path);
    match path {
        "/" => (
            200,
            "text/html; charset=utf-8",
            INDEX_HTML.as_bytes().to_vec(),
        ),
        "/api/meta" => (
            200,
            "application/json; charset=utf-8",
            serde_json::json!({
                "vault": base.display().to_string(),
                "version": env!("CARGO_PKG_VERSION"),
            })
            .to_string()
            .into_bytes(),
        ),
        "/api/runs" => match runs_json(base) {
            Ok(v) => (200, "application/json; charset=utf-8", v.into_bytes()),
            Err(e) => (
                200,
                "application/json; charset=utf-8",
                serde_json::json!({"runs": [], "error": e})
                    .to_string()
                    .into_bytes(),
            ),
        },
        "/api/sessions" => (
            200,
            "application/json; charset=utf-8",
            serde_json::json!({ "sessions": sint_agent::list_sessions(sessions) })
                .to_string()
                .into_bytes(),
        ),
        _ => {
            // /api/run/{id}/(messages|artifact|raw/{n}) и /api/session/{id}
            let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            if segs.len() == 3 && segs[0] == "api" && segs[1] == "session" {
                return match sint_agent::read_session(sessions, segs[2]) {
                    Some(evs) => (
                        200,
                        "application/json; charset=utf-8",
                        serde_json::json!({ "events": evs })
                            .to_string()
                            .into_bytes(),
                    ),
                    None => (
                        404,
                        "application/json; charset=utf-8",
                        serde_json::json!({"error": "сессия не найдена"})
                            .to_string()
                            .into_bytes(),
                    ),
                };
            }
            if segs.len() >= 4 && segs[0] == "api" && segs[1] == "run" {
                let run_id = segs[2];
                match Vault::open(base, run_id) {
                    Ok(vault) => match (segs[3], segs.get(4)) {
                        ("messages", _) => (
                            200,
                            "application/json; charset=utf-8",
                            messages_json(&vault).into_bytes(),
                        ),
                        ("artifact", _) => artifact_json(&vault),
                        ("raw", Some(n)) => match n.parse::<usize>() {
                            Ok(n) if n >= 1 => raw_json(&vault, n),
                            _ => (
                                404,
                                "application/json; charset=utf-8",
                                br#"{"error":"bad index"}"#.to_vec(),
                            ),
                        },
                        _ => (
                            404,
                            "application/json; charset=utf-8",
                            br#"{"error":"no route"}"#.to_vec(),
                        ),
                    },
                    Err(e) => (
                        404,
                        "application/json; charset=utf-8",
                        serde_json::json!({"error": e.to_string()})
                            .to_string()
                            .into_bytes(),
                    ),
                }
            } else {
                (
                    404,
                    "application/json; charset=utf-8",
                    br#"{"error":"not found"}"#.to_vec(),
                )
            }
        }
    }
}

fn runs_json(base: &Path) -> Result<String, String> {
    let mut runs = Vec::new();
    let entries = std::fs::read_dir(base).map_err(|e| e.to_string())?;
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        let run_id = d
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Ok(v) = Vault::open(base, &run_id) {
            let msgs = v.messages();
            let contract = msgs
                .first()
                .map(|m| m.contract_id.clone())
                .unwrap_or_default();
            let last_state = msgs.last().map(|m| m.state.as_str()).unwrap_or("-");
            let tokens = msgs
                .iter()
                .filter_map(|m| m.metrics.as_ref().map(|s| s.tokens))
                .max()
                .unwrap_or(0);
            let oracle_checks = v.by_state(SintState::OracleCheck).len();
            let accepted = v.by_state(SintState::Accepted).len();
            runs.push(serde_json::json!({
                "run_id": run_id,
                "contract_id": contract,
                "state": last_state,
                "messages": msgs.len(),
                "oracle_checks": oracle_checks,
                "accepted": accepted,
                "tokens": tokens,
                "updated": msgs.last().map(|m| m.unix_time).unwrap_or(0),
            }));
        }
    }
    Ok(serde_json::json!({ "runs": runs }).to_string())
}

fn messages_json(vault: &Vault) -> String {
    let msgs: Vec<serde_json::Value> = vault
        .messages()
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let parts: Vec<serde_json::Value> = m
                .parts
                .iter()
                .map(|p| {
                    let size = match &p.body {
                        Body::Text(s) => s.len(),
                        Body::Bytes(b) => b.len(),
                    };
                    let preview: String = match &p.body {
                        Body::Text(s) => s.chars().take(400).collect(),
                        Body::Bytes(_) => "<binary>".into(),
                    };
                    serde_json::json!({
                        "ct": p.content_type,
                        "size": size,
                        "preview": preview,
                    })
                })
                .collect();
            serde_json::json!({
                "n": i + 1,
                "message_id": m.message_id,
                "in_reply_to": m.in_reply_to,
                "state": m.state.as_str(),
                "unix_time": m.unix_time,
                "prev_hash": m.prev_hash,
                "state_hash": m.state_hash,
                "metrics": m.metrics,
                "parts": parts,
            })
        })
        .collect();
    serde_json::json!({ "messages": msgs }).to_string()
}

fn artifact_json(vault: &Vault) -> (u16, &'static str, Vec<u8>) {
    let found = vault
        .messages()
        .iter()
        .rev()
        .flat_map(|m| m.parts.iter())
        .find(|p| p.content_type == "text/x-sint-artifact");
    match found {
        Some(p) => match &p.body {
            Body::Text(s) => (200, "text/plain; charset=utf-8", s.clone().into_bytes()),
            Body::Bytes(b) => (200, "application/octet-stream", b.clone()),
        },
        None => (
            404,
            "application/json; charset=utf-8",
            serde_json::json!({"error": "артефакт ещё не принят"})
                .to_string()
                .into_bytes(),
        ),
    }
}

fn raw_json(vault: &Vault, n: usize) -> (u16, &'static str, Vec<u8>) {
    match vault.raw_path(n - 1) {
        Some(p) => match std::fs::read(&p) {
            Ok(b) => (200, "text/plain; charset=utf-8", b),
            Err(e) => (
                500,
                "application/json; charset=utf-8",
                serde_json::json!({"error": e.to_string()})
                    .to_string()
                    .into_bytes(),
            ),
        },
        None => (
            404,
            "application/json; charset=utf-8",
            serde_json::json!({"error": "нет такого сообщения"})
                .to_string()
                .into_bytes(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sint_eml::Part;
    use sint_eml::SintMessage;

    fn make_vault(base: &Path) {
        let mut v = Vault::create(base, "r-web").unwrap();
        let mut spec = SintMessage::new(
            "c-web",
            SintState::Spec,
            None,
            vec![Part::text("text/x-brev", "(contract (id \"c-web\"))")],
        );
        v.append(&mut spec).unwrap();
        let mut acc = SintMessage::new(
            "c-web",
            SintState::Accepted,
            None,
            vec![Part::text("text/x-sint-artifact", "print('ok')")],
        );
        v.append(&mut acc).unwrap();
    }

    fn test_ctx(base: &Path) -> ServeCtx {
        let sessions = base.join(".sint/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        ServeCtx {
            vault: base.to_path_buf(),
            sessions,
            workspace: Some(base.to_path_buf()),
            provider_spec: Some("mock://demo".into()),
            keystore: None,
            keys_file: None,
            budget: 0,
        }
    }

    #[test]
    fn routes_serve_html_json_and_raw() {
        let base = std::env::temp_dir().join(format!("sint-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        make_vault(&base);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let ctx = test_ctx(&base);
        std::thread::spawn(move || {
            let _ = serve_on(listener, ctx);
        });

        let get = |path: &str| -> (u16, String) {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                .unwrap();
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let text = String::from_utf8_lossy(&buf).into_owned();
            let status: u16 = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
            (status, body)
        };
        let delete_req = |path: &str| -> (u16, String) {
            let mut s = TcpStream::connect(addr).unwrap();
            let req = format!("DELETE {path} HTTP/1.1\r\nHost: x\r\n\r\n");
            s.write_all(req.as_bytes()).unwrap();
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let text = String::from_utf8_lossy(&buf).into_owned();
            let status: u16 = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
            (status, body)
        };
        // post_raw возвращает тело НДJSON-стрима целиком
        let post_raw = |path: &str, payload: &str| -> (u16, String) {
            let mut s = TcpStream::connect(addr).unwrap();
            let req = format!(
                "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let text = String::from_utf8_lossy(&buf).into_owned();
            let status: u16 = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
            (status, body)
        };
        let post = |path: &str, payload: &str| -> (u16, String) {
            let mut s = TcpStream::connect(addr).unwrap();
            let req = format!(
                "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            let text = String::from_utf8_lossy(&buf).into_owned();
            let status: u16 = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
            (status, body)
        };

        let (st, body) = get("/");
        assert_eq!(st, 200);
        assert!(body.contains("<!DOCTYPE html>") || body.contains("<html"));

        let (st, body) = get("/api/runs");
        assert_eq!(st, 200);
        assert!(body.contains("r-web"), "{body}");

        let (st, body) = get("/api/run/r-web/messages");
        assert_eq!(st, 200);
        assert!(body.contains("ACCEPTED"));

        let (st, body) = get("/api/run/r-web/artifact");
        assert_eq!(st, 200);
        assert!(body.contains("print('ok')"));

        let (st, body) = get("/api/run/r-web/raw/1");
        assert_eq!(st, 200);
        assert!(body.contains("Message-ID:"));

        let (st, body) = get("/api/sessions");
        assert_eq!(st, 200);
        assert!(body.contains("\"sessions\""), "{body}");

        // ━━ API v1: статус, навыки (пусто), чат mock-провайдером ━━
        let (_st, body) = get("/api/v1/status");
        assert_eq!(st, 200);
        assert!(body.contains("sint-api/v1"), "{body}");

        let (st, _) = get("/api/v1/skills");
        assert_eq!(st, 200);

        let (st, _) = post(
            "/api/v1/chat",
            r#"{"task":"создай и исполни hello скрипт"}"#,
        );
        assert_eq!(st, 200, "чат mock-провайдером должен отвечать 200");

        // ━━ боты: засев → список → upsert → чат с ботом → удаление ━━
        let (_st, body) = get("/api/v1/bots");
        assert_eq!(st, 200);
        assert!(body.contains("Разработчик"), "засев дефолтов: {body}");

        let (st, _) = post(
            "/api/v1/bots",
            r##"{"name":"Бета","system":"Ты бот-ревизор.","color":"#3fb950","max_turns":8}"##,
        );
        assert_eq!(st, 200, "создание бота");
        let (_st, body) = get("/api/v1/bots");
        assert!(body.contains("Бета"), "{body}");

        // чат с ботом: mock-провайдер, профиль применён
        let (st, body) = post_raw("/api/v1/chat", r#"{"task":"проверь файлы","bot":"Бета"}"#);
        assert_eq!(st, 200, "чат с ботом должен стримить");
        assert!(body.contains("\"bot\":\"Бета\""), "бот в финале: {body}");

        // чат с несуществующим ботом → 404
        let (st, body) = post("/api/v1/chat", r#"{"task":"x","bot":"Несуществующий"}"#);
        assert_eq!(st, 404, "{body}");

        let (_st, body) = get("/api/v1/status");
        assert!(body.contains("\"version\""), "версия в статусе: {body}");

        let (st, body) = delete_req("/api/v1/bots?name=%D0%91%D0%B5%D1%82%D0%B0");
        assert_eq!(st, 200, "удаление бота: {body}");
        let (st, _) = get("/api/v1/bots");
        assert_eq!(st, 200);

        // ━━ сессии: список и удаление ━━
        let (st, body) = get("/api/v1/sessions");
        assert_eq!(st, 200);
        let sid: String = body
            .split("\"id\":\"")
            .nth(1)
            .map(|x| x.split('"').next().unwrap_or("").to_string())
            .unwrap_or_default();
        if !sid.is_empty() {
            let (st, body) = delete_req(&format!("/api/v1/sessions?id={sid}"));
            assert_eq!(st, 200, "удаление сессии: {body}");
        }
        let (st, _) = delete_req("/api/v1/sessions?id=..%2Fevil");
        assert_eq!(st, 400, "path traversal отклонён");

        let (st, body) = get("/api/v1/usage");
        assert_eq!(st, 200);
        assert!(body.contains("entries"), "{body}");

        let (st, _) = get("/nope");
        assert_eq!(st, 404);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn api_keys_plans_and_quota() {
        let base = std::env::temp_dir().join(format!("sint-api-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let kf = base.join(".sint/api-keys.json");
        let free = api::ApiKeys::create(&kf, "free").unwrap();
        let pro = api::ApiKeys::create(&kf, "pro").unwrap();
        assert_eq!(free.tokens_limit, api::plan_limit("free"));
        assert_eq!(pro.tokens_limit, 1_000_000);

        let ks = api::ApiKeys::load(&kf);
        assert!(ks.verify(&free.key).is_some());
        assert!(ks.verify("sk-bogus").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
