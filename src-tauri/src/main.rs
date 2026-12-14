//! SINT-OS Desktop — Tauri-обёртка: нативное окно поверх локального
//! сервера sint-webui. Сервер поднимается в том же процессе на
//! 127.0.0.1 (порт выбирается свободный по умолчанию), окно открывает
//! http://127.0.0.1:<port>/ — та же GUI v4.2, что и в браузерном
//! desktop-режиме `sint serve`, но без внешнего браузера.
//!
//! Никакого IPC из вебвью не требуется: GUI целиком работает по HTTP
//! против локального сервера, поэтому capabilities пустые.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use sint_webui::api::ServeCtx;
use std::path::PathBuf;
use tauri::{WebviewUrl, WebviewWindowBuilder};

/// Флаги командной строки — те же, что у `sint serve` (подмножество).
struct Opts {
    vault: PathBuf,
    sessions: Option<PathBuf>,
    /// Всегда Some: без явного --workspace берём ~/.sint-os/workspace —
    /// cwd при запуске .exe из «Пуска» случаен, и раньше весь GUI гас
    /// («нет workspace»: чат/боты/сессии выключены).
    workspace: Option<PathBuf>,
    provider: Option<String>,
    mock: bool,
    addr: String,
}

impl Opts {
    fn from_env() -> Self {
        let mut o = Opts {
            vault: PathBuf::new(),
            sessions: None,
            workspace: None,
            provider: None,
            mock: false,
            addr: "127.0.0.1:0".into(), // порт 0 → первый свободный
        };
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let mut next = || args.next().unwrap_or_default();
            match a.as_str() {
                "--vault" => o.vault = PathBuf::from(next()),
                "--sessions" => o.sessions = Some(PathBuf::from(next())),
                "--workspace" => o.workspace = Some(PathBuf::from(next())),
                "--provider" => o.provider = Some(next()),
                "--mock" => o.mock = true,
                "--addr" => o.addr = next(),
                "--help" | "-h" => {
                    println!("SINT-OS Desktop [--vault DIR] [--workspace DIR] [--provider SPEC] [--mock] [--sessions DIR] [--addr HOST:PORT]");
                    std::process::exit(0);
                }
                _ => eprintln!("неизвестный аргумент: {a} (--help — справка)"),
            }
        }
        // Дефолт-workspace в домашнем каталоге: создаём каталоги сразу,
        // чтобы первый запуск был полностью рабочим.
        let ws = o
            .workspace
            .take()
            .unwrap_or_else(sint_webui::api::default_workspace_dir);
        let _ = std::fs::create_dir_all(ws.join(".sint").join("sessions"));
        o.workspace = Some(ws);
        if o.vault.as_os_str().is_empty() {
            o.vault = o.workspace.as_ref().unwrap().join("vault");
        }
        o
    }
}

fn build_ctx(o: &Opts) -> ServeCtx {
    let sessions = o
        .sessions
        .clone()
        .unwrap_or_else(|| match &o.workspace {
            Some(w) => w.join(".sint").join("sessions"),
            None => PathBuf::from(".sint/sessions"),
        });
    let _ = std::fs::create_dir_all(&o.vault);
    let _ = std::fs::create_dir_all(&sessions);
    ServeCtx {
        vault: o.vault.clone(),
        sessions,
        workspace: o.workspace.clone(),
        provider_spec: provider_for_ctx(o),
        keystore: o.workspace.as_ref().map(|w| w.join(".sint").join("keys.env")),
        keys_file: None,
    }
}

/// Провайдер первого запуска: без ключей и подключений — детерминированный
/// mock (рабочий стол живой сразу); реальную модель подключают в GUI.
fn provider_for_ctx(o: &Opts) -> Option<String> {
    let ws = o.workspace.as_ref().unwrap();
    sint_webui::api::first_run_provider(ws, o.provider.clone(), o.mock)
}

fn main() {
    let opts = Opts::from_env();
    let ctx = build_ctx(&opts);
    tauri::Builder::default()
        .setup(move |app| {
            let listener = std::net::TcpListener::bind(&opts.addr)
                .map_err(|e| format!("не удалось занять {}: {e}", opts.addr))?;
            let url = {
                let a = listener
                    .local_addr()
                    .map_err(|e| format!("адрес слушателя: {e}"))?;
                tauri::Url::parse(&format!("http://{a}/"))
                    .map_err(|e| format!("url: {e}"))?
                    budget: 0,
    };
            eprintln!("[sint-desktop] сервер: {url}");
            eprintln!(
                "[sint-desktop] workspace: {}",
                opts.workspace.as_ref().map(|w| w.display().to_string()).unwrap_or_default()
            );
            eprintln!(
                "[sint-desktop] провайдер: {} (подключить реальную модель — окно «🔗 Подключения» Alt+L или ⚙ Настройки)",
                provider_for_ctx(&opts).unwrap_or_else(|| "авто (ключи/подключения найдены)".into())
            );
            std::thread::spawn(move || {
                if let Err(e) = sint_webui::serve_on(listener, ctx) {
                    eprintln!("[sint-desktop] сервер остановлен: {e}");
                }
            });
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("SINT-OS")
                .inner_size(1366.0, 850.0)
                .min_inner_size(960.0, 600.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("SINT-OS Desktop: не удалось запустить");
}
