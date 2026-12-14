//! sint — CLI SINT-OS: run / demo / status / verify / dump / serve / architect.
//!
//! Примеры:
//! ```text
//! sint demo                                  # полный цикл на демо-контракте (без LLM)
//! sint run --contract examples/contracts/demo-primes.brev --out artifacts
//! sint status --vault vault
//! sint verify --vault vault --run r-xxxx
//! sint dump   --vault vault --run r-xxxx --n 3
//! sint serve  --vault vault --addr 127.0.0.1:8787   # workspace = текущий
//!                                                   # каталог: боты/чат/ключи
//!                                                   # работают из коробки,
//!                                                   # GUI сам откроется в браузере
//! ```

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use serde_json::json;
use sint_actors::{build_worker_by_ref, LlmConfig, Role, ScriptedMutator, Worker};
use sint_contracts::parse as parse_contract;
use sint_eml::Vault;
use sint_engine::{Engine, RunOptions, RunVerdict, Workers};

#[derive(Parser)]
#[command(
    name = "sint",
    version,
    about = "SINT-OS: Spec2Artifact Runtime — детерминированный гомеостатический мета-харнесс"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Прогнать контракт через полный цикл EAFAR.
    Run {
        /// Путь к BREV-контракту.
        #[arg(long)]
        contract: PathBuf,
        /// Каталог ваулта (.eml).
        #[arg(long, default_value = "vault")]
        vault: PathBuf,
        /// Куда записать принятый артефакт.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Лимит среза контекста, байт.
        #[arg(long, default_value_t = 6000)]
        ctx_bytes: usize,
        /// База OpenAI-совместимого API (для воркеров api://…).
        #[arg(long)]
        api_base: Option<String>,
        /// Модель по умолчанию для api://-воркеров.
        #[arg(long, default_value = "local")]
        api_model: String,
        /// Имя переменной окружения с API-ключом.
        #[arg(long, default_value = "OPENAI_API_KEY")]
        api_key_env: String,
    },
    /// Демонстрация полного цикла на встроенном демо-контракте (без LLM и сети).
    Demo {
        #[arg(long, default_value = "demo-vault")]
        vault: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Сводка по прогонам ваулта.
    Status {
        #[arg(long, default_value = "vault")]
        vault: PathBuf,
    },
    /// Проверить BLAKE3-цепочку прогона.
    Verify {
        #[arg(long, default_value = "vault")]
        vault: PathBuf,
        #[arg(long)]
        run: String,
    },
    /// Показать сырой .eml сообщения прогона.
    Dump {
        #[arg(long, default_value = "vault")]
        vault: PathBuf,
        #[arg(long)]
        run: String,
        #[arg(long, default_value_t = 1)]
        n: usize,
    },
    /// Локальный сервер: инспектор + API v1 (чат, навыки, SXP, подписки).
    Serve {
        #[arg(long, default_value = "vault")]
        vault: PathBuf,
        /// Каталог JSONL-сессий агента (по умолчанию <workspace>/.sint/sessions).
        #[arg(long)]
        sessions: Option<PathBuf>,
        /// Workspace для живого чата (по умолчанию — текущий каталог;
        /// боты/навыки/SXP/ключи живут в <workspace>/.sint).
        #[arg(long, default_value = ".")]
        workspace: Option<PathBuf>,
        /// Только инспектор прогонов: без workspace боты/чат/навыки/SXP
        /// и настройка провайдера из GUI выключены.
        #[arg(long)]
        no_workspace: bool,
        /// Спека провайдера для чата.
        #[arg(long)]
        provider: Option<String>,
        /// Mock-провайдер для чата (детерминированный).
        #[arg(long)]
        mock: bool,
        /// Токен-бюджет контекста чата (авто-компакция при пороге; 0 — 100k).
        #[arg(long, default_value_t = 0)]
        budget: u64,
        /// Файл API-ключей с планами (без него — локальный режим без авторизации).
        #[arg(long)]
        keys: Option<PathBuf>,
        #[arg(long, default_value = "127.0.0.1:8787")]
        addr: String,
        /// Не открывать GUI в браузере автоматически (desktop-режим по умолчанию вкл).
        #[arg(long)]
        no_open: bool,
    },
    /// Интерактивная сессия агента с инструментами (REPL, стриминг, resume).
    Chat {
        /// Спека провайдера: openai://model | anthropic://model | local://model@base | mock://demo.
        #[arg(long)]
        provider: Option<String>,
        /// Детерминированный mock-провайдер (без сети и ключей).
        #[arg(long)]
        mock: bool,
        /// Корень workspace для инструментов (по умолчанию текущий каталог).
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// BREV-контракт: привязывает оракулы и финальную проверку Sieve.
        #[arg(long)]
        contract: Option<PathBuf>,
        /// Продолжить существующую сессию по id.
        #[arg(long)]
        session: Option<String>,
        /// Лимит ходов модели на одну задачу.
        #[arg(long, default_value_t = 24)]
        max_turns: u32,
        /// Тайм-аут bash-команд, сек.
        #[arg(long, default_value_t = 60)]
        tool_timeout: u64,
        /// Approval-слой: подтверждать изменяющие инструменты (y/n).
        #[arg(long)]
        approve: bool,
    },
    /// Headless-запуск задачи агентом: полный цикл до done/oracle.
    Exec {
        /// Текст задачи.
        task: String,
        /// Спека провайдера (см. sint chat --provider).
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        mock: bool,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        #[arg(long)]
        contract: Option<PathBuf>,
        #[arg(long, default_value_t = 24)]
        max_turns: u32,
        #[arg(long, default_value_t = 60)]
        tool_timeout: u64,
        /// Тихий режим: только итог.
        #[arg(long)]
        quiet: bool,
        /// Печать итога в JSON.
        #[arg(long)]
        json: bool,
    },
    /// Список сессий агента.
    Sessions {
        #[arg(long, default_value = ".sint/sessions")]
        dir: PathBuf,
    },
    /// Библиотека навыков: list / enable / disable / prune / doctor.
    Skills {
        #[command(subcommand)]
        op: SkillsOp,
    },
    /// Пакеты экосистемы: навыки + контракты + SXP-серверы.
    Pkg {
        #[command(subcommand)]
        op: PkgOp,
    },
    /// Сохранить ключ провайдера в .sint/keys.env (chmod 600).
    Login {
        /// openai | anthropic | local
        #[arg(long)]
        provider: String,
        /// Значение ключа (для local можно опустить).
        #[arg(long)]
        key: Option<String>,
        /// Корень workspace.
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Мастер настройки: импорт учёток подписок (Claude/ChatGPT/OpenCode) и
    /// выбор модели по умолчанию. `--yes` — подключить всё найденное без вопросов.
    Setup {
        /// Подключить всё найденное автоматически и не задавать вопросов.
        #[arg(long)]
        yes: bool,
        /// Спека провайдера по умолчанию (пишется в .sint/provider.txt).
        #[arg(long)]
        provider: Option<String>,
        /// Корень workspace.
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Состояние провайдеров и ключей.
    Providers {
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Боты: профили агентов (список/создание/удаление).
    Bots {
        #[command(subcommand)]
        op: BotsOp,
    },
    /// BREV-clause: выполнить .brev программу (клаузы, budgets, caps).
    Brev {
        /// run — выполнить; check — только разбор.
        #[command(subcommand)]
        op: BrevOp,
    },
    /// RPC-режим: NDJSON over stdio (как у Pi, для IDE/скриптов).
    Rpc {
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        mock: bool,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Скелет контракта от Архитектора под цель.
    Architect {
        #[arg(long)]
        goal: String,
    },
}

fn main() {
    let cli = Cli::parse();
    let code = match cli.cmd {
        Cmd::Demo { vault, out } => cmd_demo(&vault, out),
        Cmd::Run {
            contract,
            vault,
            out,
            ctx_bytes,
            api_base,
            api_model,
            api_key_env,
        } => cmd_run(
            &contract,
            &vault,
            out,
            ctx_bytes,
            api_base,
            api_model,
            api_key_env,
        ),
        Cmd::Status { vault } => cmd_status(&vault),
        Cmd::Verify { vault, run } => cmd_verify(&vault, &run),
        Cmd::Dump { vault, run, n } => cmd_dump(&vault, &run, n),
        Cmd::Serve {
            vault,
            sessions,
            workspace,
            provider,
            mock,
            keys,
            addr,
            no_open,
            no_workspace,
            budget,
        } => cmd_serve(
            &vault,
            sessions,
            if no_workspace { None } else { workspace },
            provider,
            mock,
            keys,
            &addr,
            no_open,
            budget,
        ),
        Cmd::Architect { goal } => {
            println!("{}", sint_actors::architect_template(&goal));
            0
        }
        Cmd::Chat {
            provider,
            mock,
            workspace,
            contract,
            session,
            max_turns,
            tool_timeout,
            approve,
        } => cmd_chat(
            provider,
            mock,
            &workspace,
            contract,
            session,
            max_turns,
            tool_timeout,
            approve,
        ),
        Cmd::Skills { op } => cmd_skills(op),
        Cmd::Pkg { op } => cmd_pkg(op),
        Cmd::Login {
            provider,
            key,
            workspace,
        } => cmd_login(&provider, key.as_deref(), &workspace),
        Cmd::Setup {
            yes,
            provider,
            workspace,
        } => cmd_setup(yes, provider, &workspace),
        Cmd::Providers { workspace } => cmd_providers(&workspace),
        Cmd::Bots { op } => cmd_bots(op),
        Cmd::Brev { op } => cmd_brev(op),
        Cmd::Rpc {
            provider,
            mock,
            workspace,
        } => cmd_rpc(provider, mock, &workspace),
        Cmd::Exec {
            task,
            provider,
            mock,
            workspace,
            contract,
            max_turns,
            tool_timeout,
            quiet,
            json,
        } => cmd_exec(
            &task,
            provider,
            mock,
            &workspace,
            contract,
            max_turns,
            tool_timeout,
            quiet,
            json,
        ),
        Cmd::Sessions { dir } => cmd_sessions(&dir),
    };
    std::process::exit(code);
}

fn build_workers(contract: &sint_contracts::Contract, llm: Option<LlmConfig>) -> Workers {
    let mut mutators: Vec<Box<dyn Worker>> = Vec::new();
    for r in &contract.workers.mutator {
        if let Some(w) = build_worker_by_ref(r, llm.as_ref(), Role::Mutator) {
            mutators.push(w);
        }
    }
    if mutators.is_empty() {
        mutators.push(Box::new(ScriptedMutator::new()));
    }
    let refiner = contract
        .workers
        .refiner
        .iter()
        .find_map(|r| build_worker_by_ref(r, llm.as_ref(), Role::Refiner));
    Workers {
        mutators,
        adversary: None,
        refiner,
    }
}

fn cmd_run(
    contract_path: &PathBuf,
    vault: &PathBuf,
    out: Option<PathBuf>,
    ctx_bytes: usize,
    api_base: Option<String>,
    api_model: String,
    api_key_env: String,
) -> i32 {
    let src = match std::fs::read_to_string(contract_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "не удалось прочитать контракт {}: {e}",
                contract_path.display()
            );
            return 2;
        }
    };
    let contract = match parse_contract(&src) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("контракт некорректен: {e}");
            return 2;
        }
    };
    let llm = api_base.map(|base_url| LlmConfig {
        base_url,
        model: api_model,
        api_key_env,
        timeout_s: 120,
        temperature: 0.7,
    });
    let workers = build_workers(&contract, llm);
    run_engine(contract, workers, vault, out, ctx_bytes)
}

fn cmd_demo(vault: &PathBuf, out: Option<PathBuf>) -> i32 {
    println!("== SINT-OS demo: полный цикл SPEC→…→ACCEPTED без LLM ==");
    let contract = match parse_contract(sint_engine::DEMO_CONTRACT_BREV) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("встроенный контракт сломан (сообщите об ошибке): {e}");
            return 2;
        }
    };
    println!(
        "контракт: {} · артефакт: {}",
        contract.id, contract.artifact.path
    );
    let workers = Workers {
        mutators: vec![Box::new(ScriptedMutator::new())],
        adversary: None,
        refiner: None,
    };
    run_engine(contract, workers, vault, out, 6000)
}

fn run_engine(
    contract: sint_contracts::Contract,
    workers: Workers,
    vault: &PathBuf,
    out: Option<PathBuf>,
    ctx_bytes: usize,
) -> i32 {
    if let Some(parent) = vault.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let opts = RunOptions {
        max_ctx_bytes: ctx_bytes,
        out_dir: out,
        progress: true,
        with_refiner: false,
    };
    let mut engine = match Engine::new(contract, workers, vault, opts) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("не удалось запустить движок: {e}");
            return 2;
        }
    };
    let run_id = engine.vault.run_id.clone();
    let summary = engine.run();
    println!("\n== Итог прогона {} ==", summary.run_id);
    println!("вердикт:      {}", summary.verdict);
    println!("попыток:      {}", summary.attempts);
    println!("токенов:      {}", summary.tokens);
    println!("время:        {} мс", summary.elapsed_ms);
    println!(
        "артефакт:     {}",
        summary.artifact_path.as_deref().unwrap_or("—")
    );
    println!(
        "цепочка BLAKE3: {}",
        if summary.chain_ok {
            "валидна"
        } else {
            "ПОВРЕЖДЕНА"
        }
    );
    println!("журнал оракулов:");
    for e in &summary.log {
        println!(
            "  попытка {} канд.{} {:>9} {} {}",
            e.attempt,
            e.candidate,
            e.stage,
            if e.pass { "PASS" } else { "FAIL" },
            e.summary
        );
    }
    println!(
        "\nинспектор:  sint serve --vault {} --run {}",
        vault.display(),
        run_id
    );
    match summary.verdict {
        RunVerdict::Accepted => 0,
        _ => 1,
    }
}

fn cmd_status(vault: &PathBuf) -> i32 {
    let Ok(entries) = std::fs::read_dir(vault) else {
        eprintln!("ваулт {} не найден", vault.display());
        return 2;
    };
    let mut any = false;
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        let run_id = d
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if let Ok(v) = Vault::open(vault, &run_id) {
            any = true;
            let chain = if v.verify_chain().is_ok() {
                "ok"
            } else {
                "ПОВРЕЖДЕНА"
            };
            println!(
                "{} · контракт {} · {} · сообщений {} · цепочка {}",
                run_id,
                v.messages()
                    .first()
                    .map(|m| m.contract_id.as_str())
                    .unwrap_or("?"),
                v.messages().last().map(|m| m.state.as_str()).unwrap_or("-"),
                v.len(),
                chain
            );
        }
    }
    if !any {
        println!("прогонов нет — запустите `sint demo`");
    }
    0
}

fn cmd_verify(vault: &PathBuf, run: &str) -> i32 {
    match Vault::open(vault, run) {
        Ok(v) => match v.verify_chain() {
            Ok(()) => {
                println!("цепочка {} валидна: {} сообщений", run, v.len());
                for (i, m) in v.messages().iter().enumerate() {
                    println!(
                        "{:>3} {:>12} {} {}",
                        i + 1,
                        m.state.as_str(),
                        &m.state_hash[..16.min(m.state_hash.len())],
                        m.message_id
                    );
                }
                0
            }
            Err(e) => {
                eprintln!("цепочка {} повреждена: {e}", run);
                1
            }
        },
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

fn cmd_dump(vault: &PathBuf, run: &str, n: usize) -> i32 {
    if n == 0 {
        eprintln!("номер сообщения — с 1");
        return 2;
    }
    match Vault::open(vault, run) {
        Ok(v) => match v.raw_path(n - 1) {
            Some(p) => match std::fs::read_to_string(&p) {
                Ok(s) => {
                    print!("{s}");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    2
                }
            },
            None => {
                eprintln!("сообщение #{n} отсутствует (всего {})", v.len());
                1
            }
        },
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

fn cmd_serve(
    vault: &PathBuf,
    sessions: Option<PathBuf>,
    workspace: Option<PathBuf>,
    provider: Option<String>,
    mock: bool,
    keys: Option<PathBuf>,
    addr: &str,
    no_open: bool,
    budget: u64,
) -> i32 {
    if let Err(e) = std::fs::create_dir_all(vault) {
        eprintln!("не удалось создать ваулт: {e}");
        return 2;
    }
    // Сессии по умолчанию живут рядом с workspace — иначе чат пишет в
    // <workspace>/.sint/sessions, а GET /sessions читал cwd и GUI «Сессии»
    // всегда была пустой. Явный --sessions по-прежнему приоритетен.
    let sessions = sessions.unwrap_or_else(|| {
        workspace
            .as_ref()
            .map(|w| w.join(".sint").join("sessions"))
            .unwrap_or_else(|| PathBuf::from(".sint/sessions"))
    });
    let _ = std::fs::create_dir_all(&sessions);
    let keystore = workspace.as_ref().map(|w| w.join(".sint").join("keys.env"));
    let ctx = sint_webui::api::ServeCtx {
        vault: vault.clone(),
        sessions,
        workspace: workspace.clone(),
        provider_spec: if mock {
            Some("mock://demo".into())
        } else {
            provider
        },
        keystore,
        keys_file: keys,
        budget,
    };
    println!(
        "SINT-OS GUI v4: http://{addr} — окна/сессии/боты + API v1 ({}{}). Ctrl+C для выхода",
        if ctx.workspace.is_some() {
            "чат/навыки/SXP"
        } else {
            "только инспектор"
        },
        if ctx.keys_file.is_some() {
            ", авторизация Bearer"
        } else {
            ", без авторизации"
        }
    );
    if no_open {
        println!("desktop-режим выключен (--no-open): откройте http://{addr} вручную");
    } else {
        let url = browse_url(addr);
        println!("desktop-режим: GUI откроется в браузере — {url}");
        // Ждём, пока сервер реально начнёт принимать соединения, и только
        // тогда зовём системный «открыть в браузере». Ошибки тихие: xdg-open
        // может отсутствовать в headless-окружении — это не фатально.
        let probe_addr = addr.to_string();
        let open_url = url.clone();
        std::thread::spawn(move || {
            if wait_listening(&probe_addr, std::time::Duration::from_secs(5)) {
                if let Err(e) = open_in_browser(&open_url) {
                    eprintln!("браузер открыть не удалось ({e}) — откройте {open_url} вручную");
                }
            } else {
                eprintln!("сервер не поднялся за 5с — браузер не открываем");
            }
        });
    }
    match sint_webui::serve(ctx, addr) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("сервер: {e}");
            2
        }
    }
}

// ━━━━━━━━━━━━━━━━ desktop-режим: сервер + браузер ━━━━━━━━━━━━━━━━

/// URL для браузера: 0.0.0.0/[::] заменяем на 127.0.0.1, иначе часть
/// платформ не умеет открывать «все интерфейсы» как адрес.
fn browse_url(addr: &str) -> String {
    let host_port = addr.trim();
    let url = if let Some(rest) = host_port.strip_prefix("[::]:") {
        format!("127.0.0.1:{rest}")
    } else if let Some(rest) = host_port.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{rest}")
    } else {
        host_port.to_string()
    };
    format!("http://{url}/")
}

/// Блокирующе ждём, пока {addr} начнёт принимать TCP-соединения.
fn wait_listening(addr: &str, timeout: std::time::Duration) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < timeout {
        if std::net::TcpStream::connect(addr).is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

/// Системный «открыть URL» без внешних крейтов: start (Windows),
/// open (macOS), xdg-open (Linux/BSD). Возвращаем ошибку, если
/// команда отсутствует или не запустилась — вызывающий печатает подсказку.
fn open_in_browser(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("cmd");
        c.args(["/c", "start", "", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    match cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// ━━━━━━━━━━━━━━━━ агентский слой: chat / exec / sessions ━━━━━━━━━━━━━━━━

/// Фабрика провайдеров из флагов CLI (ключи: окружение + .sint/keys.env).
fn build_factory(
    provider: Option<&str>,
    mock: bool,
    workspace: &PathBuf,
) -> Result<sint_agent::ProviderFactory, String> {
    let ks = sint_llm::KeyStore::new(workspace.join(".sint").join("keys.env"));
    // Override из GUI/`sint setup` (.sint/provider.txt) — дефолт для всех CLI-команд.
    let gui_override: Option<String> =
        std::fs::read_to_string(workspace.join(".sint").join("provider.txt"))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
    let spec = if mock {
        "mock://demo".to_string()
    } else if let Some(spec) = provider {
        spec.to_string()
    } else if let Some(spec) = &gui_override {
        spec.clone()
    } else if ks.get("OPENAI_API_KEY").is_some() {
        "openai://gpt-4o-mini".to_string()
    } else if ks.get("ANTHROPIC_API_KEY").is_some() {
        "anthropic://claude-sonnet-4-5".to_string()
    } else if ks.get("CLAUDE_OAUTH_TOKEN").is_some() {
        "claude://claude-sonnet-4-5".to_string()
    } else if ks.get("CHATGPT_ACCESS_TOKEN").is_some() {
        "codex://gpt-5-codex".to_string()
    } else if ks.get("GEMINI_API_KEY").is_some() {
        "gemini://gemini-2.5-pro".to_string()
    } else {
        return Err(
            "укажите провайдера: подключите подписку (`sint setup` — импорт учёток Claude/ChatGPT) \
             или --provider openai://gpt-4o-mini | anthropic://claude-sonnet-4-5 | \
             local://qwen@http://127.0.0.1:8080/v1 | --mock (детерминированный, без сети)"
                .into(),
        );
    };
    // Первичная сборка — валидация спеки/ключа прямо сейчас.
    sint_llm::provider_from_spec_keystore(&spec, &ks).map_err(|e| e.to_string())?;
    Ok(std::sync::Arc::new(move || {
        // Каждый вызов фабрики — свежий экземпляр (субагенты/compress/чат).
        match sint_llm::provider_from_spec_keystore(&spec, &ks) {
            Ok(p) => p,
            Err(_) => Box::new(sint_llm::MockProvider::script(
                sint_llm::MockProvider::demo(),
            )) as Box<dyn sint_llm::Provider>,
        }
    }))
}

fn build_agent(
    provider: Option<&str>,
    mock: bool,
    workspace: &PathBuf,
    contract_path: Option<&PathBuf>,
    session: Option<&str>,
    max_turns: u32,
    tool_timeout: u64,
    approve: bool,
) -> Result<sint_agent::Agent, String> {
    let factory = build_factory(provider, mock, workspace)?;
    let mut cfg = sint_agent::AgentConfig::new(workspace.clone());
    cfg.max_turns = max_turns;
    cfg.tool_timeout_s = tool_timeout;
    cfg.approve = approve;
    let contract = match contract_path {
        Some(p) => {
            let src = std::fs::read_to_string(p)
                .map_err(|e| format!("контракт {} не читается: {e}", p.display()))?;
            Some(sint_contracts::parse(&src).map_err(|e| format!("контракт некорректен: {e}"))?)
        }
        None => None,
    };
    let registry = sint_agent::standard_registry();
    match session {
        Some(id) => sint_agent::Agent::resume(cfg, factory, registry, contract, id)
            .map_err(|e| e.to_string()),
        None => sint_agent::Agent::new(cfg, factory, registry, contract).map_err(|e| e.to_string()),
    }
}

/// Печать событий агента в терминал (для chat и exec).
fn print_event(e: &sint_agent::AgentEvent) {
    match e {
        sint_agent::AgentEvent::TurnStart(t) => {
            println!("\x1b[2m── ход {} ──\x1b[0m", t);
        }
        sint_agent::AgentEvent::Delta(text) => {
            use std::io::Write as _;
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
        }
        sint_agent::AgentEvent::MemoryInjected {
            count,
            injected_tokens,
        } => {
            println!(
                "\x1b[36m[память]\x1b[0m припомнено записей: {} ({} токенов)",
                count, injected_tokens
            );
        }
        sint_agent::AgentEvent::Plan { steps } => {
            let done = steps.iter().filter(|s| s.status == "done").count();
            let marks = steps
                .iter()
                .map(|s| {
                    let m = match s.status.as_str() {
                        "done" => "x",
                        "in_progress" => ">",
                        _ => " ",
                    };
                    format!("[{}] {}", m, s.title)
                })
                .collect::<Vec<_>>()
                .join("; ");
            println!("\x1b[34m[план]\x1b[0m {}/{} — {}", done, steps.len(), marks);
        }
        sint_agent::AgentEvent::SubagentStart { prompt, budget } => {
            let short: String = prompt.chars().take(80).collect();
            println!(
                "\x1b[35m[субагент]\x1b[0m старт (бюджет {} ходов): {}",
                budget, short
            );
        }
        sint_agent::AgentEvent::SubagentDone {
            done,
            turns,
            tokens,
        } => {
            println!(
                "\x1b[35m[субагент]\x1b[0m {} ({} ходов, {} токенов)",
                if *done {
                    "завершил"
                } else {
                    "бюджет исчерпан"
                },
                turns,
                tokens
            );
        }
        sint_agent::AgentEvent::Cache {
            read,
            write,
            input,
            ctx_used,
            ctx_budget,
        } => {
            let denom = read + write + input;
            let share = if denom > 0 { read * 100 / denom } else { 0 };
            let ctx = if *ctx_budget > 0 {
                format!(" | контекст {}/{}", ctx_used, ctx_budget)
            } else {
                String::new()
            };
            println!(
                "\x1b[36m[кэш]\x1b[0m чтение {} ток. ({}%), запись {} ток.{}",
                read, share, write, ctx
            );
        }
        sint_agent::AgentEvent::CacheBust { reason } => {
            println!("\x1b[33m[кэш]\x1b[0m сброс префикса: {}", reason);
        }
        sint_agent::AgentEvent::Compact { before, after } => {
            println!(
                "\x1b[33m[компакция]\x1b[0m контекст {} → {} ток.",
                before, after
            );
        }
        sint_agent::AgentEvent::SkillMatched {
            name,
            injected_tokens,
        } => {
            println!(
                "\x1b[32m[skill]\x1b[0m {} активирован (инъекция {} токенов)",
                name, injected_tokens
            );
        }
        sint_agent::AgentEvent::ApprovalRequested { name, arguments } => {
            println!(
                "\x1b[35m[approval]\x1b[0m запрос: {} {}",
                name,
                arguments.chars().take(120).collect::<String>()
            );
        }
        sint_agent::AgentEvent::ToolCall { name, arguments } => {
            println!(
                "\n\x1b[36m[tool]\x1b[0m {} {}",
                name,
                arguments.chars().take(160).collect::<String>()
            );
        }
        sint_agent::AgentEvent::ToolResult { name, ok, output } => {
            let tail: String = output
                .chars()
                .rev()
                .take(300)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            println!(
                "\x1b[36m[tool]\x1b[0m {} → {} {}",
                name,
                if *ok { "ok" } else { "err" },
                tail.replace('\n', " ⏎ ")
            );
        }
        sint_agent::AgentEvent::Final(text) => {
            if !text.is_empty() {
                println!("\n\x1b[33m{sint}\x1b[0m {text}", sint = "›");
            }
        }
    }
}

/// Доступные спеки провайдеров в этом workspace: облачные ключи + подключённые
/// подписки. Возвращает (спека, источник) в порядке приоритета авто-выбора.
fn available_specs(workspace: &PathBuf) -> Vec<(String, String)> {
    let ks = sint_llm::KeyStore::new(workspace.join(".sint").join("keys.env"));
    let mut out: Vec<(String, String)> = Vec::new();
    if ks.get("OPENAI_API_KEY").is_some() {
        out.push(("openai://gpt-4o-mini".into(), "ключ OPENAI_API_KEY".into()));
    }
    if ks.get("ANTHROPIC_API_KEY").is_some() {
        out.push((
            "anthropic://claude-sonnet-4-5".into(),
            "ключ ANTHROPIC_API_KEY".into(),
        ));
    }
    if ks.get("CLAUDE_OAUTH_TOKEN").is_some() {
        out.push((
            "claude://claude-sonnet-4-5".into(),
            "подписка Claude Pro/Max".into(),
        ));
    }
    if ks.get("CHATGPT_ACCESS_TOKEN").is_some() {
        out.push((
            "codex://gpt-5-codex".into(),
            "подписка ChatGPT Plus/Pro".into(),
        ));
    }
    if ks.get("GEMINI_API_KEY").is_some() {
        out.push((
            "gemini://gemini-2.5-pro".into(),
            "ключ Gemini AI Studio".into(),
        ));
    }
    out
}

fn cmd_chat(
    provider: Option<String>,
    mock: bool,
    workspace: &PathBuf,
    contract: Option<PathBuf>,
    session: Option<String>,
    max_turns: u32,
    tool_timeout: u64,
    approve: bool,
) -> i32 {
    let mut agent = match build_agent(
        provider.as_deref(),
        mock,
        workspace,
        contract.as_ref(),
        session.as_deref(),
        max_turns,
        tool_timeout,
        approve,
    ) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if approve {
        eprintln!("[approval] изменяющие инструменты требуют подтверждения (y/n)");
    }
    println!(
        "SINT-OS chat · модель {}:{} · сессия {} · workspace {}",
        agent.session().provider,
        agent.session().model,
        agent.session_id(),
        workspace.display()
    );
    println!(
        "команды: /help /providers /model /tools /tokens /skills /undo /retry /compress /quit"
    );
    let stdin = std::io::stdin();
    let mut last_task: Option<String> = None;
    // Текущая спека (после /model — заданная пользователем; до — из сессии).
    let mut cur_spec: Option<String> = None;
    let cur_label = |cur: &Option<String>, agent: &sint_agent::Agent| match cur {
        Some(s) => s.clone(),
        None => format!("{}:{}", agent.session().provider, agent.session().model),
    };
    loop {
        use std::io::Write as _;
        print!("\nyou> ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            println!();
            return 0; // EOF
        }
        let line = line.trim();
        match line {
            "" => continue,
            l if l.starts_with("/model") => {
                let spec = l["/model".len()..].trim();
                if spec.is_empty() {
                    println!("использование: /model <спека> — список: /providers");
                    continue;
                }
                // Валидация до пересборки: недоступная спека не рвёт сессию.
                let ks = sint_llm::KeyStore::new(workspace.join(".sint").join("keys.env"));
                if let Err(e) = sint_llm::provider_from_spec_keystore(spec, &ks) {
                    eprintln!("спека «{spec}» недоступна: {e}");
                    continue;
                }
                let sid = agent.session_id().to_string();
                match build_agent(
                    Some(spec),
                    false,
                    workspace,
                    contract.as_ref(),
                    Some(&sid),
                    max_turns,
                    tool_timeout,
                    approve,
                ) {
                    Ok(a) => {
                        agent = a;
                        cur_spec = Some(spec.to_string());
                        println!(
                            "модель переключена: {spec} — история сессии {} сохранена",
                            agent.session_id()
                        );
                    }
                    Err(e) => {
                        eprintln!(
                            "переключение не удалось, остаёмся на {}: {e}",
                            cur_label(&cur_spec, &agent)
                        )
                    }
                }
                continue;
            }
            "/quit" | "/exit" => return 0,
            "/help" => {
                println!(
                    "/providers — доступные модели и подписки · /model <спека> — сменить на лету"
                );
                println!("/tools — инструменты · /tokens — расход · /skills — библиотека навыков");
                println!(
                    "/undo — откат к checkpoint перед последней задачей · /retry — повторить её"
                );
                println!("/compress — сжать историю · /quit — выход");
                continue;
            }
            "/providers" => {
                println!(
                    "текущая: {} (сессия {})",
                    cur_label(&cur_spec, &agent),
                    agent.session_id()
                );
                for (spec, src) in available_specs(workspace) {
                    println!("  {} — {}", spec, src);
                }
                println!("  mock://demo — детерминированный, без сети");
                println!("  local://модель@http://127.0.0.1:8080/v1 — свой сервер");
                println!("смена: /model <спека> (история сессии сохранится)");
                continue;
            }
            "/tools" => {
                println!(
                    "инструменты: {}",
                    sint_agent::standard_registry().names().join(", ")
                );
                continue;
            }
            "/tokens" => {
                println!("токенов в сессии: {}", agent.session().tokens);
                continue;
            }
            "/skills" => {
                if let Some(dir) = agent.config().skills_dir.clone() {
                    let r = sint_skills::Router::load(&dir);
                    let list = r.skills();
                    if list.is_empty() {
                        println!("навыков нет — успешные задачи создают их автоматически");
                    } else {
                        for sk in list {
                            println!(
                                "{} v{} [{}] триггеры: {} · {} исп./{} усп./{} пров.",
                                sk.name,
                                sk.version,
                                if sk.enabled { "вкл" } else { "выкл" },
                                sk.triggers.join(", "),
                                sk.stats.uses,
                                sk.stats.ok,
                                sk.stats.fail
                            );
                        }
                    }
                }
                continue;
            }
            "/undo" => {
                if agent.undo_last() {
                    println!("история откачена к checkpoint перед последней задачей");
                } else {
                    println!("откатывать нечего");
                }
                continue;
            }
            "/retry" => {
                match last_task.clone() {
                    Some(task) => {
                        agent.undo_last();
                        let result = agent.run(&task, &mut |e| print_event(&e));
                        match result {
                            Ok(o) => println!(
                                "\x1b[2m(retry: done={} · ходов {} · токенов {})\x1b[0m",
                                o.done, o.turns, o.tokens
                            ),
                            Err(e) => eprintln!("ошибка агента: {e}"),
                        }
                    }
                    None => println!("ещё не было задач — повторять нечего"),
                }
                continue;
            }
            "/compress" => {
                match agent.compress() {
                    Ok(summary) => {
                        println!(
                            "история сжата. Сводка:\n{}",
                            summary.chars().take(500).collect::<String>()
                        )
                    }
                    Err(e) => eprintln!("compress: {e}"),
                }
                continue;
            }
            l if l.starts_with('/') => {
                println!("неизвестная команда; /help — список");
                continue;
            }
            task => {
                last_task = Some(task.to_string());
                let mut err = None;
                let result = {
                    let sink = |e: sint_agent::AgentEvent| match &e {
                        sint_agent::AgentEvent::ToolResult { ok, .. } if !ok => {
                            print_event(&e);
                        }
                        _ => print_event(&e),
                    };
                    agent.run(task, &mut { sink })
                };
                match result {
                    Ok(outcome) => {
                        println!(
                            "\x1b[2m(сессия {} · ходов {} · токенов {}{})\x1b[0m",
                            outcome.session_id,
                            outcome.turns,
                            outcome.tokens,
                            outcome
                                .oracle
                                .as_ref()
                                .map(|o| if o.pass {
                                    " · ORACLE PASS"
                                } else {
                                    " · ORACLE FAIL"
                                })
                                .unwrap_or_default()
                        );
                    }
                    Err(e) => {
                        eprintln!("ошибка агента: {e}");
                        err = Some(1);
                    }
                }
                if let Some(code) = err {
                    return code;
                }
            }
        }
    }
}

fn cmd_exec(
    task: &str,
    provider: Option<String>,
    mock: bool,
    workspace: &PathBuf,
    contract: Option<PathBuf>,
    max_turns: u32,
    tool_timeout: u64,
    quiet: bool,
    json: bool,
) -> i32 {
    let mut agent = match build_agent(
        provider.as_deref(),
        mock,
        workspace,
        contract.as_ref(),
        None,
        max_turns,
        tool_timeout,
        false,
    ) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let result = if quiet {
        agent.run(task, &mut |_| {})
    } else {
        agent.run(task, &mut |e| print_event(&e))
    };
    let outcome = match result {
        Ok(o) => o,
        Err(e) => {
            eprintln!("ошибка агента: {e}");
            return 2;
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "session": outcome.session_id,
                "done": outcome.done,
                "final": outcome.final_text,
                "turns": outcome.turns,
                "tokens": outcome.tokens,
                "oracle": outcome.oracle.as_ref().map(|o| serde_json::json!({
                    "pass": o.pass,
                    "lines": o.lines,
                })),
            })
        );
    } else if quiet {
        println!("{}", outcome.final_text);
        println!(
            "\x1b[2m(сессия {} · ходов {} · токенов {}{})\x1b[0m",
            outcome.session_id,
            outcome.turns,
            outcome.tokens,
            outcome
                .oracle
                .as_ref()
                .map(|o| if o.pass {
                    " · ORACLE PASS"
                } else {
                    " · ORACLE FAIL"
                })
                .unwrap_or_default()
        );
    }
    let oracle_ok = outcome.oracle.as_ref().map(|o| o.pass).unwrap_or(true);
    if outcome.done && oracle_ok {
        0
    } else {
        1
    }
}

fn cmd_sessions(dir: &PathBuf) -> i32 {
    let list = sint_agent::list_sessions(dir);
    if list.is_empty() {
        println!(
            "сессий нет в {} — запустите `sint chat` или `sint exec`",
            dir.display()
        );
        return 0;
    }
    for s in &list {
        println!(
            "{} · {}:{} · ходов {} · токенов {} · сообщений {}",
            s["id"].as_str().unwrap_or("?"),
            s["provider"].as_str().unwrap_or("?"),
            s["model"].as_str().unwrap_or("?"),
            s["turns"],
            s["tokens"],
            s["messages"]
        );
    }
    0
}

// ━━━━━━━━━━━━━━━━ навыки / пакеты / логин / провайдеры / RPC ━━━━━━━━━━━━━━━━

#[derive(clap::Subcommand)]
enum SkillsOp {
    /// Список навыков со статистикой.
    List {
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Включить навык.
    Enable {
        name: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Выключить навык (роутер перестаёт его активировать).
    Disable {
        name: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Диагностика библиотеки (коллизии триггеров, пустые рецепты, «мигающие»).
    Doctor {
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Удалить стабильно провальные навыки.
    Prune {
        #[arg(long, default_value_t = 5)]
        min_uses: u32,
        #[arg(long, default_value_t = 0.8)]
        fail_rate: f64,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
}

fn cmd_skill_toggle(name: &str, enabled: bool, workspace: &PathBuf) -> i32 {
    let dir = workspace.join(".sint").join("skills");
    match sint_skills::set_enabled(&dir, name, enabled) {
        Ok(()) => {
            println!(
                "навык «{name}»: {}",
                if enabled {
                    "включён"
                } else {
                    "выключен"
                }
            );
            0
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

fn cmd_skills(op: SkillsOp) -> i32 {
    match op {
        SkillsOp::List { workspace } => {
            let dir = workspace.join(".sint").join("skills");
            let _ = sint_skills::ensure_defaults(&dir);
            let (skills, _) = sint_skills::load_dir(&dir);
            if skills.is_empty() {
                println!(
                    "навыков нет в {} — успешные задачи создают их автоматически",
                    dir.display()
                );
                return 0;
            }
            for sk in &skills {
                println!(
                    "{} v{} [{}] {} исп./{} усп./{} пров. — {}",
                    sk.name,
                    sk.version,
                    if sk.enabled { "вкл" } else { "выкл" },
                    sk.stats.uses,
                    sk.stats.ok,
                    sk.stats.fail,
                    sk.description
                );
                println!("  триггеры: {}", sk.triggers.join(", "));
            }
            0
        }
        SkillsOp::Enable { name, workspace } => cmd_skill_toggle(&name, true, &workspace),
        SkillsOp::Disable { name, workspace } => cmd_skill_toggle(&name, false, &workspace),
        SkillsOp::Doctor { workspace } => {
            let dir = workspace.join(".sint").join("skills");
            let issues = sint_skills::doctor(&dir);
            if issues.is_empty() {
                println!("библиотека навыков в порядке");
                0
            } else {
                for i in &issues {
                    println!("! {i}");
                }
                1
            }
        }
        SkillsOp::Prune {
            min_uses,
            fail_rate,
            workspace,
        } => {
            let dir = workspace.join(".sint").join("skills");
            let removed = sint_skills::prune(&dir, min_uses, fail_rate);
            if removed.is_empty() {
                println!("бесполезных навыков нет");
            } else {
                for r in &removed {
                    println!("удалён: {r}");
                }
            }
            0
        }
    }
}

#[derive(clap::Subcommand)]
enum PkgOp {
    /// Установить пакет из каталога или git-URL.
    Add {
        /// Путь к каталогу пакета или git-URL.
        source: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Список установленных пакетов.
    List {
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
}

/// Манифест пакета: (package (name …) (skills dir) (contracts dir) (server name cmd)).
fn pkg_manifest(path: &Path) -> Result<sint_brev::Brev, String> {
    let src = std::fs::read_to_string(path.join("manifest.brev"))
        .map_err(|_| format!("в {} нет manifest.brev", path.display()))?;
    let items = sint_brev::parse(&src).map_err(|e| e.to_string())?;
    items
        .into_iter()
        .find(|v| v.head() == Some("package"))
        .ok_or_else(|| "нет узла (package …)".to_string())
}

fn cmd_pkg(op: PkgOp) -> i32 {
    match op {
        PkgOp::List { workspace } => {
            let dir = workspace.join(".sint").join("packages");
            match std::fs::read_to_string(dir.join("installed.json")) {
                Ok(text) => {
                    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                    for k in v["packages"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default()
                        .keys()
                    {
                        println!("{k}");
                    }
                    if v["packages"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default()
                        .is_empty()
                    {
                        println!("пакетов нет — установите: sint pkg add <путь|git-url>");
                    }
                }
                Err(_) => println!("пакетов нет — установите: sint pkg add <путь|git-url>"),
            }
            0
        }
        PkgOp::Add { source, workspace } => {
            // git-URL: клонируем во временный каталог (если сеть доступна).
            let tmp = tempfile::tempdir();
            let pkg_dir: PathBuf = if source.starts_with("http") || source.ends_with(".git") {
                let Ok(tmp) = tmp else { return 2 };
                let dst = tmp.path().join("pkg");
                let st = std::process::Command::new("git")
                    .args([
                        "clone",
                        "--depth",
                        "1",
                        &source,
                        dst.to_str().unwrap_or_default(),
                    ])
                    .status();
                match st {
                    Ok(st) if st.success() => dst,
                    _ => {
                        eprintln!(
                            "git clone не удался (сеть недоступна?) — используйте локальный путь"
                        );
                        return 2;
                    }
                }
            } else {
                PathBuf::from(&source)
            };
            let node = match pkg_manifest(&pkg_dir) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            };
            let body = node.list().unwrap_or(&[]);
            let name = sint_brev::section_str(body, "name").unwrap_or_else(|| {
                pkg_dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            let sint_dir = workspace.join(".sint");
            let mut installed = serde_json::json!({"packages": {}});
            // навыки
            if let Some(dir) = sint_brev::section_str(body, "skills") {
                let src = pkg_dir.join(&dir);
                if src.is_dir() {
                    let dst = sint_dir.join("skills");
                    let _ = std::fs::create_dir_all(&dst);
                    let mut n = 0;
                    if let Ok(entries) = std::fs::read_dir(&src) {
                        for e in entries.filter_map(|e| e.ok()) {
                            let d = e.path();
                            if d.join("skill.brev").exists() {
                                let name_dir = std::path::PathBuf::from(d.file_name().unwrap());
                                let _ = std::fs::create_dir_all(dst.join(&name_dir));
                                let _ = std::fs::copy(
                                    d.join("skill.brev"),
                                    dst.join(&name_dir).join("skill.brev"),
                                );
                                n += 1;
                            }
                        }
                    }
                    println!("навыков установлено: {n}");
                    installed["packages"][&name]["skills"] = json!(n);
                }
            }
            // контракты
            if let Some(dir) = sint_brev::section_str(body, "contracts") {
                let src = pkg_dir.join(&dir);
                if src.is_dir() {
                    let dst = workspace.join("contracts");
                    let _ = std::fs::create_dir_all(&dst);
                    let mut n = 0;
                    if let Ok(entries) = std::fs::read_dir(&src) {
                        for e in entries.filter_map(|e| e.ok()) {
                            let f = e.path();
                            if f.extension().map_or(false, |x| x == "brev") {
                                if let Some(fname) = f.file_name() {
                                    let _ = std::fs::copy(&f, dst.join(fname));
                                    n += 1;
                                }
                            }
                        }
                    }
                    println!("контрактов установлено: {n}");
                    installed["packages"][&name]["contracts"] = json!(n);
                }
            }
            // SXP-серверы
            if let Some(_body_node) = sint_brev::section(body, "server") {
                // (server (name "x") (cmd "…")) может быть несколько — берём все
                // через повторный разбор манифеста
                let src =
                    std::fs::read_to_string(pkg_dir.join("manifest.brev")).unwrap_or_default();
                let mut servers = 0;
                for item in sint_brev::parse(&src).unwrap_or_default().iter() {
                    if let Some(l) = item.list() {
                        if l.first().and_then(|b| b.atom()) == Some("server") {
                            let sname = sint_brev::section_str(l, "name").unwrap_or_default();
                            let scmd = sint_brev::section_str(l, "cmd").unwrap_or_default();
                            if !sname.is_empty() && !scmd.is_empty() {
                                let sxp_dir = sint_dir.join("sxp");
                                match sint_sxp::Registry::enable(&sxp_dir, &sname, &scmd) {
                                    Ok(()) => servers += 1,
                                    Err(e) => eprintln!("SXP «{sname}»: {e}"),
                                }
                            }
                        }
                    }
                }
                if servers > 0 {
                    println!("SXP-серверов включено: {servers}");
                    installed["packages"][&name]["sxp_servers"] = json!(servers);
                }
            }
            installed["packages"][&name]["source"] = json!(source);
            let pdir = sint_dir.join("packages");
            let _ = std::fs::create_dir_all(&pdir);
            let _ = std::fs::write(
                pdir.join("installed.json"),
                serde_json::to_string_pretty(&installed).unwrap_or_default(),
            );
            println!("пакет «{name}» установлен");
            0
        }
    }
}

fn cmd_login(provider: &str, key: Option<&str>, workspace: &PathBuf) -> i32 {
    let ks = sint_llm::KeyStore::new(workspace.join(".sint").join("keys.env"));
    let env_name = match provider {
        "openai" => "OPENAI_API_KEY",
        "anthropic" => "ANTHROPIC_API_KEY",
        "local" => "OPENAI_API_KEY", // ключ опционален
        other => {
            eprintln!("неизвестный провайдер: {other} (openai|anthropic|local)");
            return 2;
        }
    };
    let Some(value) = key.map(str::to_string).or_else(|| {
        // интерактивный ввод (не эхо не делаем — локальный инструмент)
        eprintln!("вставьте ключ для {env_name}:");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).ok()?;
        let t = line.trim().to_string();
        (!t.is_empty()).then_some(t)
    }) else {
        if provider == "local" {
            println!("local:// ключ не требуется — используйте local://модель@http://…");
            return 0;
        }
        eprintln!("ключ не введён");
        return 2;
    };
    match ks.set(env_name, &value) {
        Ok(()) => {
            println!(
                "ключ сохранён в {} (права 600); проверка: sint providers",
                workspace.join(".sint").join("keys.env").display()
            );
            0
        }
        Err(e) => {
            eprintln!("не удалось сохранить: {e}");
            2
        }
    }
}

fn cmd_setup(yes: bool, provider: Option<String>, workspace: &PathBuf) -> i32 {
    let sint = workspace.join(".sint");
    if let Err(e) = std::fs::create_dir_all(&sint) {
        eprintln!("создание {}: {e}", sint.display());
        return 2;
    }
    let keystore = sint.join("keys.env");
    let ks = sint_llm::KeyStore::new(&keystore);
    let ctx = sint_webui::api::ServeCtx {
        vault: workspace.join("vault"),
        sessions: sint.join("sessions"),
        workspace: Some(workspace.clone()),
        provider_spec: None,
        keystore: Some(keystore.clone()),
        keys_file: None,
        budget: 0,
    };
    println!("SINT-OS setup · workspace {}", workspace.display());
    println!("1) учётки подписок — импорт из CLI-инструментов:");
    let sources = sint_webui::connections::import_sources(&ctx);
    let mut connected = 0usize;
    for s in &sources {
        if s.service == "gemini" {
            continue; // ключ Gemini — отдельный шаг ниже
        }
        if !s.found {
            println!("   · {} — не найдено ({})", s.title, s.path);
            continue;
        }
        let answer = if yes {
            "y".into()
        } else {
            ask(&format!(
                "   {} найдено: {} — подключить? [Y/n]",
                s.title, s.path
            ))
        };
        let ok = matches!(
            answer.trim().to_lowercase().as_str(),
            "" | "y" | "yes" | "д" | "да"
        );
        if !ok {
            println!("     пропущено");
            continue;
        }
        match sint_webui::connections::import_from_cli(&ctx, s.service) {
            Ok(c) => {
                println!("     ✓ {} → {} ({})", s.title, c.spec, c.label);
                connected += 1;
            }
            Err(e) => eprintln!("     ✗ {}", e),
        }
    }
    println!("2) ключ Gemini AI Studio (GEMINI_API_KEY):");
    if yes {
        println!("   пропуск: вставьте через GUI «Подключения» или POST /api/v1/connections");
    } else {
        let t = ask("   вставить ключ (пусто — пропустить):")
            .trim()
            .to_string();
        if !t.is_empty() {
            match sint_webui::connections::connect_manual(&ctx, "gemini", &t, "") {
                Ok(c) => println!("     ✓ Gemini → {}", c.spec),
                Err(e) => eprintln!("     ✗ {}", e),
            }
        }
    }
    println!("3) модель по умолчанию:");
    let specs = available_specs(workspace);
    if specs.is_empty() {
        println!("   доступных бэкендов нет — chat потребует --provider или --mock");
    } else {
        for (spec, src) in &specs {
            println!("   {spec} — {src}");
        }
    }
    println!("   без выбора сервер и CLI сами возьмут первый доступный бэкенд");
    let chosen: Option<String> = match provider {
        Some(spec) => Some(spec),
        None if yes => None,
        None => {
            let a = ask("   спека по умолчанию (Enter — оставить авто):")
                .trim()
                .to_string();
            (!a.is_empty()).then_some(a)
        }
    };
    if let Some(spec) = chosen {
        if let Err(e) = sint_llm::provider_from_spec_keystore(&spec, &ks) {
            eprintln!("спека «{spec}» недоступна: {e}");
            return 2;
        }
        if let Err(e) = std::fs::write(sint.join("provider.txt"), &spec) {
            eprintln!("запись provider.txt: {e}");
            return 2;
        }
        println!("   записано: {}", sint.join("provider.txt").display());
    }
    println!("готово: подключений {connected}. дальше — sint chat (без --provider),");
    println!("GUI «🔗 Подключения» (Alt+L) для refresh/отключения, /model — смена на лету.");
    0
}

/// Строка-подсказка + чтение ответа.
fn ask(prompt: &str) -> String {
    use std::io::Write as _;
    print!("{prompt} ");
    let _ = std::io::stdout().flush();
    let mut l = String::new();
    if std::io::stdin().read_line(&mut l).unwrap_or(0) == 0 {
        println!();
        return "n".into(); // EOF — безопасный отказ
    }
    l
}

fn cmd_providers(workspace: &PathBuf) -> i32 {
    let ks = sint_llm::KeyStore::new(workspace.join(".sint").join("keys.env"));
    for (name, env, spec) in [
        ("OpenAI", "OPENAI_API_KEY", "openai://gpt-4o-mini"),
        (
            "Anthropic",
            "ANTHROPIC_API_KEY",
            "anthropic://claude-sonnet-4-5",
        ),
    ] {
        let state = match ks.get(env) {
            Some(_) => "ключ есть ✓",
            None => "ключа нет —",
        };
        println!("{name:10} {state} {spec}");
    }
    for (name, env, spec, hint) in [
        (
            "Claude",
            "CLAUDE_OAUTH_TOKEN",
            "claude://claude-sonnet-4-5",
            "Pro/Max: импорт из Claude Code",
        ),
        (
            "ChatGPT",
            "CHATGPT_ACCESS_TOKEN",
            "codex://gpt-5-codex",
            "Plus/Pro: импорт из Codex CLI",
        ),
        (
            "Gemini",
            "GEMINI_API_KEY",
            "gemini://gemini-2.5-pro",
            "AI Studio: ключ/вставка",
        ),
        (
            "OpenCode",
            "OPENCODE_API_KEY",
            "zen://gpt-5.3-codex",
            "Go/Zen: импорт из opencode auth.json",
        ),
        (
            "Google",
            "GOOGLE_OAUTH_ACCESS_TOKEN",
            "google://gemini-2.5-pro",
            "gemini-cli OAuth: Code Assist",
        ),
    ] {
        let state = match ks.get(env) {
            Some(_) => "подключено ✓",
            None => "не подключено —",
        };
        println!("{name:10} {state} {spec} ({hint})");
    }
    println!(
        "{}",
        "Local      —     local://модель@http://127.0.0.1:8080/v1 (ollama/llama.cpp/dso-ai-runtime)"
    );
    println!("Mock       —     mock://demo (детерминированный, для тестов)");
    let over = std::fs::read_to_string(workspace.join(".sint").join("provider.txt"))
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    if let Some(spec) = over {
        println!("по умолчанию (provider.txt): {spec}");
    } else {
        println!("по умолчанию: авто — первый доступный бэкенд (или `sint setup`)");
    }
    0
}

fn cmd_rpc(provider: Option<String>, mock: bool, workspace: &PathBuf) -> i32 {
    use std::io::{BufRead as _, Write as _};
    eprintln!("[sint rpc] NDJSON over stdio: ops = chat | sessions | skills");
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            let _ = writeln!(
                out,
                "{}",
                serde_json::json!({"t":"error","error":"не NDJSON"})
            );
            let _ = out.flush();
            continue;
        };
        match v["op"].as_str() {
            Some("chat") => {
                let Some(task) = v["task"].as_str().map(str::to_string) else {
                    let _ = writeln!(
                        out,
                        "{}",
                        serde_json::json!({"t":"error","error":"нужно поле task"})
                    );
                    let _ = out.flush();
                    continue;
                };
                let mut agent = match build_agent(
                    provider.as_deref(),
                    mock,
                    workspace,
                    None,
                    v["session"].as_str(),
                    24,
                    60,
                    false,
                ) {
                    Ok(a) => a,
                    Err(e) => {
                        let _ = writeln!(out, "{}", serde_json::json!({"t":"error","error":e}));
                        let _ = out.flush();
                        continue;
                    }
                };
                let outcome = agent.run(&task, &mut |e| {
                    let ev = match &e {
                        sint_agent::AgentEvent::TurnStart(n) => serde_json::json!({"t":"turn","n":n}),
                        sint_agent::AgentEvent::Delta(text) => serde_json::json!({"t":"delta","text":text}),
                        sint_agent::AgentEvent::ToolCall { name, arguments } => {
                            serde_json::json!({"t":"tool_call","name":name,"arguments":arguments})
                        }
                        sint_agent::AgentEvent::ToolResult { name, ok, output } => {
                            serde_json::json!({"t":"tool_result","name":name,"ok":ok,"output":output})
                        }
                        sint_agent::AgentEvent::MemoryInjected { count, injected_tokens } => {
                            serde_json::json!({"t":"memory","count":count,"injected_tokens":injected_tokens})
                        }
                        sint_agent::AgentEvent::Plan { steps } => {
                            let done = steps.iter().filter(|s| s.status == "done").count();
                            serde_json::json!({
                                "t":"plan",
                                "steps": steps.iter().map(|s| serde_json::json!({
                                    "title": s.title, "status": s.status,
                                })).collect::<Vec<_>>(),
                                "done": done, "total": steps.len(),
                            })
                        }
                        sint_agent::AgentEvent::SubagentStart { prompt, budget } => {
                            serde_json::json!({"t":"subagent_start","prompt":prompt,"budget":budget})
                        }
                        sint_agent::AgentEvent::SubagentDone { done, turns, tokens } => {
                            serde_json::json!({"t":"subagent_done","done":done,"turns":turns,"tokens":tokens})
                        }
                        sint_agent::AgentEvent::Cache { read, write, input, ctx_used, ctx_budget } => {
                            let denom = read + write + input;
                            let share = if denom > 0 { read * 100 / denom } else { 0 };
                            serde_json::json!({"t":"cache","read":read,"write":write,"input":input,"share":share,"ctx_used":ctx_used,"ctx_budget":ctx_budget})
                        }
                        sint_agent::AgentEvent::CacheBust { reason } => {
                            serde_json::json!({"t":"cache_bust","reason":reason})
                        }
                        sint_agent::AgentEvent::Compact { before, after } => {
                            serde_json::json!({"t":"compact","before":before,"after":after,"saved":(*before).saturating_sub(*after)})
                        }
                        sint_agent::AgentEvent::SkillMatched { name, injected_tokens } => {
                            serde_json::json!({"t":"skill","name":name,"injected_tokens":injected_tokens})
                        }
                        sint_agent::AgentEvent::ApprovalRequested { name, arguments } => {
                            serde_json::json!({"t":"approval","name":name,"arguments":arguments})
                        }
                        sint_agent::AgentEvent::Final(text) => serde_json::json!({"t":"assistant_final","text":text}),
                    };
                    let _ = writeln!(out, "{ev}");
                    let _ = out.flush();
                });
                match outcome {
                    Ok(o) => {
                        let _ = writeln!(
                            out,
                            "{}",
                            serde_json::json!({
                                "t":"final","done":o.done,"session":o.session_id,
                                "turns":o.turns,"tokens":o.tokens,"skill":o.skill,
                                "final":o.final_text,
                            })
                        );
                    }
                    Err(e) => {
                        let _ = writeln!(
                            out,
                            "{}",
                            serde_json::json!({"t":"error","error":e.to_string()})
                        );
                    }
                }
                let _ = out.flush();
            }
            Some("sessions") => {
                let list = sint_agent::list_sessions(&workspace.join(".sint").join("sessions"));
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::json!({"t":"sessions","sessions":list})
                );
                let _ = out.flush();
            }
            Some("skills") => {
                let (skills, _) = sint_skills::load_dir(&workspace.join(".sint").join("skills"));
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::json!({
                        "t":"skills",
                        "skills": skills.iter().map(|s| serde_json::json!({
                            "name": s.name, "enabled": s.enabled, "uses": s.stats.uses,
                        })).collect::<Vec<_>>(),
                    })
                );
                let _ = out.flush();
            }
            _ => {
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::json!({"t":"error","error":"неизвестный op (chat|sessions|skills)"})
                );
                let _ = out.flush();
            }
        }
    }
    0
}

// ━━━━━━━━━━━━━━━━ BREV-clause ━━━━━━━━━━━━━━━━

#[derive(clap::Subcommand)]
enum BrevOp {
    /// Выполнить программу: клаузы + бюджеты + caps.
    Run {
        /// Путь к .brev файлу.
        file: PathBuf,
        /// Бюджет топлива: каждый вызов −1; 0 — без лимита.
        #[arg(long, default_value_t = 100_000)]
        fuel: u64,
        /// Предел глубины рекурсии; 0 — без лимита.
        #[arg(long, default_value_t = 500)]
        max_depth: u64,
    },
    /// Проверить разбор без выполнения (диагностика с кодом E-PARSE).
    Check { file: PathBuf },
}

fn cmd_brev(op: BrevOp) -> i32 {
    use std::sync::mpsc;
    match op {
        BrevOp::Run {
            file,
            fuel,
            max_depth,
        } => {
            let src = match std::fs::read_to_string(&file) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("{}: {e}", file.display());
                    return 2;
                }
            };
            let (tx, rx) = mpsc::channel();
            let mut m = match sint_brev::clause_eval::Machine::new(&src, fuel, max_depth, tx) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
            match m.run() {
                Ok(values) => {
                    // эффекты уже напечатаны по мере исполнения
                    for v in values {
                        if !matches!(v, sint_brev::clause_eval::Value::Nil) {
                            println!("=> {v}");
                        }
                    }
                    while let Ok(e) = rx.try_recv() {
                        if let sint_brev::clause_eval::Effect::Print(line) = e {
                            println!("{line}");
                        }
                    }
                    0
                }
                Err(e) => {
                    // добираем всё, что успело напечататься до ошибки
                    while let Ok(e) = rx.try_recv() {
                        if let sint_brev::clause_eval::Effect::Print(line) = e {
                            println!("{line}");
                        }
                    }
                    eprintln!("{e}");
                    1
                }
            }
        }
        BrevOp::Check { file } => {
            let src = match std::fs::read_to_string(&file) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("{}: {e}", file.display());
                    return 2;
                }
            };
            match sint_brev::clause::parse_program(&src) {
                Ok(items) => {
                    println!("ok: {} элементов", items.len());
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
    }
}

// ━━━━━━━━━━━━━━━━ боты (CLI поверх .sint/bots.json) ━━━━━━━━━━━━━━━━

#[derive(clap::Subcommand)]
enum BotsOp {
    /// Список ботов workspace.
    List {
        /// Каталог workspace (.sint/bots.json).
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Создать/обновить бота.
    Add {
        name: String,
        /// Системный промпт (роль).
        #[arg(long, default_value = "")]
        system: String,
        /// Провайдер-override (openai://… / anthropic://… / local://… / mock://demo).
        #[arg(long, default_value = "")]
        provider: String,
        /// Разрешённые навыки через запятую (пусто — все).
        #[arg(long, default_value = "")]
        skills: String,
        /// Лимит ходов.
        #[arg(long, default_value_t = 24)]
        max_turns: u32,
        /// Бюджет токенов (0 — без лимита).
        #[arg(long, default_value_t = 0)]
        budget_tokens: u64,
        /// Цвет чипа (hex).
        #[arg(long, default_value = "#58a6ff")]
        color: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
    /// Удалить бота.
    Rm {
        name: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
    },
}

fn cmd_bots(op: BotsOp) -> i32 {
    match op {
        BotsOp::List { workspace } => {
            let bots = sint_webui::bots::load(&workspace);
            if bots.is_empty() {
                println!("ботов нет");
            }
            for b in bots {
                println!(
                    "{:<16} цвет {} ходов≤{} {}{} — {}",
                    b.name,
                    b.color,
                    b.max_turns,
                    b.provider
                        .clone()
                        .unwrap_or_else(|| "серверный провайдер".into()),
                    if b.budget_tokens > 0 {
                        format!(" ≤{} ток.", b.budget_tokens)
                    } else {
                        String::new()
                    },
                    b.system.chars().take(60).collect::<String>()
                );
            }
            0
        }
        BotsOp::Add {
            name,
            system,
            provider,
            skills,
            max_turns,
            budget_tokens,
            color,
            workspace,
        } => {
            let bot = sint_webui::bots::Bot {
                name,
                system,
                provider: (!provider.is_empty()).then_some(provider),
                skills: skills
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect(),
                max_turns,
                budget_tokens,
                color,
                created: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            };
            match sint_webui::bots::upsert(&workspace, bot) {
                Ok(()) => {
                    println!("бот сохранён: {} ({} .sint/bots.json)", "ok", ".sint");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        BotsOp::Rm { name, workspace } => match sint_webui::bots::delete(&workspace, &name) {
            Ok(true) => {
                println!("удалён: {name}");
                0
            }
            Ok(false) => {
                eprintln!("бот не найден: {name}");
                1
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
    }
}

#[cfg(test)]
mod convenience_tests {
    use super::*;

    #[test]
    fn available_specs_lists_subscriptions() {
        let dir = std::env::temp_dir().join(format!("conv-specs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".sint")).unwrap();
        let ks = sint_llm::KeyStore::new(dir.join(".sint").join("keys.env"));
        ks.set("CLAUDE_OAUTH_TOKEN", "sk-ant-oat01-t").unwrap();
        ks.set("GEMINI_API_KEY", "AIza-t").unwrap();
        let specs = available_specs(&dir);
        assert!(specs
            .iter()
            .any(|(s, src)| s == "claude://claude-sonnet-4-5" && src.contains("Claude")));
        assert!(specs.iter().any(|(s, _)| s == "gemini://gemini-2.5-pro"));
        assert!(
            !specs.iter().any(|(s, _)| s.starts_with("openai://")),
            "ключа OpenAI нет"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_factory_provider_txt_then_connections_fallback() {
        // 1) provider.txt выигрывает у ключей
        let dir = std::env::temp_dir().join(format!("conv-factory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".sint")).unwrap();
        std::fs::write(dir.join(".sint/provider.txt"), "mock://demo").unwrap();
        let ks = sint_llm::KeyStore::new(dir.join(".sint").join("keys.env"));
        ks.set("CLAUDE_OAUTH_TOKEN", "sk-ant-oat01-t").unwrap();
        let f = build_factory(None, false, &dir).unwrap();
        assert_eq!(f().name(), "mock", "provider.txt приоритетнее подключений");
        // 2) без provider.txt — фолбэк на подписку Claude
        std::fs::remove_file(dir.join(".sint/provider.txt")).unwrap();
        let f2 = build_factory(None, false, &dir).unwrap();
        let p = f2();
        assert_eq!((p.name(), p.model()), ("anthropic", "claude-sonnet-4-5"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::browse_url;

    #[test]
    fn browse_url_passthrough_localhost() {
        assert_eq!(browse_url("127.0.0.1:8787"), "http://127.0.0.1:8787/");
        assert_eq!(browse_url("192.168.1.5:8902"), "http://192.168.1.5:8902/");
    }

    #[test]
    fn browse_url_replaces_wildcard_hosts() {
        assert_eq!(browse_url("0.0.0.0:8787"), "http://127.0.0.1:8787/");
        assert_eq!(browse_url("[::]:8787"), "http://127.0.0.1:8787/");
    }
}
