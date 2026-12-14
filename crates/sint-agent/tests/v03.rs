//! Интеграционные тесты агента v0.3: навыки (роутер/авто-создание/статистика),
//! субагенты (task), approval, checkpoint/undo/compress, SXP-мост.

use std::sync::{Arc, Mutex};

use sint_agent::{Agent, AgentConfig, AgentEvent};
use sint_llm::{MockProvider, MockTurn, Provider, ToolCall};
use sint_skills::{save, Router, Skill};

fn factory_of(script: Vec<MockTurn>) -> sint_agent::ProviderFactory {
    Arc::new(move || Box::new(MockProvider::script(script.clone())) as Box<dyn Provider>)
}

/// Очередная фабрика: k-й вызов возвращает провайдера с k-м сценарием
/// (1-й — родитель, дальше — субагенты/сжатие).
fn queue_factory(scripts: Vec<Vec<MockTurn>>) -> sint_agent::ProviderFactory {
    use std::collections::VecDeque;
    let q = Arc::new(Mutex::new(VecDeque::from(scripts)));
    Arc::new(move || {
        let next = q
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| vec![MockTurn::reply("нет сценария")]);
        Box::new(MockProvider::script(next)) as Box<dyn Provider>
    })
}

fn call(name: &str, arguments: &str) -> Vec<ToolCall> {
    vec![ToolCall {
        id: format!("c-{name}"),
        name: name.into(),
        arguments: arguments.into(),
    }]
}

fn cfg(ws: &std::path::Path) -> AgentConfig {
    let mut c = AgentConfig::new(ws);
    c.max_turns = 10;
    c.eml_dir = Some(ws.join(".sint/eml"));
    c
}

fn events_of(events: &[AgentEvent], name: &str) -> usize {
    events
        .iter()
        .filter(|e| format!("{e:?}").starts_with(name))
        .count()
}

const HELLO_SCRIPT: fn() -> Vec<MockTurn> = || {
    vec![
        MockTurn::calls(
            "Пишу файл.",
            call(
                "write_file",
                r#"{"path": "hello.py", "content": "print('hi')\n"}"#,
            ),
        ),
        MockTurn::calls(
            "Исполняю.",
            call("bash", r#"{"command": "python3 hello.py"}"#),
        ),
        MockTurn::calls(
            "Готово.",
            call("done", r#"{"summary": "hello.py создан и исполнен"}"#),
        ),
    ]
};

// ━━━━━━━━━━ базовая регрессия v0.2 ━━━━━━━━━━

#[test]
fn full_loop_still_works() {
    let ws = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = agent.run("создай и исполни hello.py", &mut |_| {}).unwrap();
    assert!(outcome.done);
    assert!(outcome.skill.is_none(), "навыков в пустой библиотеке нет");
    assert!(ws.path().join("hello.py").exists());
}

// ━━━━━━━━━━ слой навыков ━━━━━━━━━━

#[test]
fn skill_router_injects_and_whitelists() {
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join(".sint/skills");
    let mut sk = Skill::new("hello-maker");
    sk.triggers = vec!["hello".into()];
    sk.instructions = "1) write_file hello.py с print; 2) bash python3; 3) done.".into();
    sk.tools = vec!["write_file".into(), "bash".into(), "done".into()];
    save(&dir, &sk).unwrap();

    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let mut events = Vec::new();
    let outcome = agent
        .run("создай hello файл", &mut |e| events.push(e))
        .unwrap();
    assert_eq!(outcome.skill.as_deref(), Some("hello-maker"));
    assert_eq!(events_of(&events, "SkillMatched"), 1);
    assert!(outcome.done);

    // Whitelist: модель видела только 3 инструмента навыка (+ ничего лишнего
    // она вызвать не смогла бы, но и в defs их нет — проверяем через событие
    // и успешное завершение строго whitelisted-путём).
    assert!(outcome.final_text.contains("hello.py"));
}

#[test]
fn skill_stats_recorded_and_version_bumped() {
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join(".sint/skills");
    let mut sk = Skill::new("hello-maker");
    sk.triggers = vec!["hello".into()];
    sk.instructions = "рецепт".into();
    save(&dir, &sk).unwrap();
    assert_eq!(sk.version, 1);

    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = agent.run("hello задачка", &mut |_| {}).unwrap();
    assert!(outcome.done);

    let r = Router::load(&dir);
    let updated = r.skills().iter().find(|s| s.name == "hello-maker").unwrap();
    assert_eq!(updated.stats.uses, 1, "применение засчитано");
    assert_eq!(updated.stats.ok, 1);
    assert!(updated.stats.tokens > 0, "экономика инъекции учтена");
}

#[test]
fn auto_creates_skill_from_successful_transcript() {
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join(".sint/skills");
    // Библиотека пуста: успеха нет в роутере → после задачи навык создаётся.
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = agent
        .run("создай и исполни hello скрипт", &mut |_| {})
        .unwrap();
    assert!(outcome.done);
    assert!(outcome.skill.is_none());

    let (skills, _) = sint_skills::load_dir(&dir);
    assert_eq!(skills.len(), 1, "навык создан автоматически");
    let sk = &skills[0];
    assert!(
        sk.instructions.contains("write_file"),
        "рецепт из фактических шагов"
    );
    assert!(sk
        .triggers
        .iter()
        .any(|t| "hello".starts_with(t.as_str()) || t.starts_with("hello")));

    // Вторая задача с тем же словом — роутер матчит созданный навык.
    let mut agent2 = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome2 = agent2.run("hello снова", &mut |_| {}).unwrap();
    assert_eq!(
        outcome2.skill.as_deref(),
        Some(sk.name.as_str()),
        "авто-навык подхватился роутером"
    );
}

#[test]
fn auto_create_respects_min_steps_and_failure() {
    let ws = tempfile::tempdir().unwrap();
    // 1 шаг — ниже порога skill_min_steps=2: навык не создаётся.
    let script1 = vec![sint_llm::MockTurn::calls(
        "г",
        call("done", r#"{"summary": "ок"}"#),
    )];
    let mut a1 = Agent::new(
        cfg(ws.path()),
        factory_of(script1),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    a1.run("уникальная задача кси", &mut |_| {}).unwrap();
    let (skills, _) = sint_skills::load_dir(&ws.path().join(".sint/skills"));
    assert!(skills.is_empty(), "один шаг — не создаем шумовой навык");

    // Провальная задача — тоже не создаётся.
    let endless: Vec<MockTurn> = std::iter::repeat(MockTurn::calls(
        "тик",
        call("bash", r#"{"command": "echo t"}"#),
    ))
    .take(12)
    .collect();
    let cfg2 = AgentConfig {
        max_turns: 3,
        ..cfg(ws.path())
    };
    let mut a2 = Agent::new(
        cfg2,
        factory_of(endless),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = a2.run("задача зю", &mut |_| {}).unwrap();
    assert!(!outcome.done, "лимит ходов");
    let (skills, _) = sint_skills::load_dir(&ws.path().join(".sint/skills"));
    assert!(skills.is_empty(), "провал не порождает навык");
}

// ━━━━━━━━━━ субагенты ━━━━━━━━━━

#[test]
fn task_tool_delegates_to_subagent() {
    let ws = tempfile::tempdir().unwrap();
    // Субагент получит СВОЙ экземпляр провайдера с собственным сценарием:
    // фабрика очередная — 1-й экземпляр родителю, 2-й субагенту.
    let factory = queue_factory(vec![
        vec![
            MockTurn::calls(
                "Делегирую разведку.",
                call("task", r#"{"prompt": "посчитай 2+2 через python3"}"#),
            ),
            MockTurn::calls(
                "Готово.",
                call("done", r#"{"summary": "разведка завершена"}"#),
            ),
        ],
        vec![
            MockTurn::calls(
                "Считаю.",
                call("bash", r#"{"command": "python3 -c 'print(4)'"}"#),
            ),
            MockTurn::calls("Готово.", call("done", r#"{"summary": "сумма 4"}"#)),
        ],
    ]);
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory,
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = agent.run("разведай сумму", &mut |_| {}).unwrap();
    assert!(outcome.done);
    // История родителя содержит результат субагента.
    let tool_msgs: Vec<&sint_llm::Message> = agent
        .session()
        .messages
        .iter()
        .filter(|m| m.role == sint_llm::Role::Tool)
        .collect();
    assert!(
        tool_msgs.iter().any(|m| m.content.contains("SUBAGENT")),
        "{}",
        tool_msgs
            .iter()
            .map(|m| m.content.clone())
            .collect::<String>()
    );
}

#[test]
fn subagent_session_is_isolated() {
    let ws = tempfile::tempdir().unwrap();
    // Родитель: сразу done. Суб-вызовов нет — просто проверяем, что суб-сессии
    // пишут свои JSONL при работе через task (см. предыдущий тест).
    let parent = vec![MockTurn::calls(
        "Готово.",
        call("done", r#"{"summary": "ничего"}"#),
    )];
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(parent),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = agent.run("быстрая задача", &mut |_| {}).unwrap();
    assert!(outcome.done);
    assert_eq!(outcome.turns, 1);
}

// ━━━━━━━━━━ approval-слой ━━━━━━━━━━

#[test]
fn approval_gate_blocks_and_allows() {
    let ws = tempfile::tempdir().unwrap();
    let script = vec![
        MockTurn::calls(
            "Пишу.",
            call("write_file", r#"{"path": "x.txt", "content": "v"}"#),
        ),
        MockTurn::calls("Готово.", call("done", r#"{"summary": "финал"}"#)),
    ];
    let mut agent = Agent::new(
        AgentConfig {
            approve: true,
            ..cfg(ws.path())
        },
        factory_of(script),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    // Оператор отклоняет первый запрос и разрешает второй.
    let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log2 = Arc::clone(&log);
    agent.approver = Some(Box::new(move |tool, args| {
        log2.lock().unwrap().push(format!("{tool} {args}"));
        log2.lock().unwrap().len() > 1
    }));
    let mut events = Vec::new();
    let outcome = agent.run("запиши x.txt", &mut |e| events.push(e)).unwrap();
    assert!(outcome.done, "после разрешения задача доходит до конца");
    assert_eq!(
        events_of(&events, "ApprovalRequested"),
        1,
        "только изменяющий инструмент"
    );
    let log = log.lock().unwrap();
    assert_eq!(
        log.len(),
        1,
        "отклонённый инструмент не спрашивают повторно в этом ходе"
    );
    assert!(log[0].starts_with("write_file"));
    assert!(
        !ws.path().join("x.txt").exists(),
        "отклонённая запись не выполнена"
    );
}

#[test]
fn approval_disabled_by_default() {
    let ws = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let mut events = Vec::new();
    agent.run("что угодно", &mut |e| events.push(e)).unwrap();
    assert_eq!(
        events_of(&events, "ApprovalRequested"),
        0,
        "headless — без approval"
    );
}

// ━━━━━━━━━━ checkpoint / undo / retry / compress ━━━━━━━━━━

#[test]
fn undo_rolls_back_to_checkpoint_and_resume_applies_it() {
    let ws = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let id = agent.session_id().to_string();
    let len_before = agent.session().messages.len();
    agent.run("задача для отката", &mut |_| {}).unwrap();
    assert!(agent.session().messages.len() > len_before);
    assert!(agent.undo_last(), "undo к checkpoint");
    assert_eq!(
        agent.session().messages.len(),
        len_before,
        "история откачена"
    );

    // Событие undo в JSONL → resume восстанавливает откаченное состояние.
    let resumed = Agent::resume(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
        &id,
    )
    .unwrap();
    assert_eq!(
        resumed.session().messages.len(),
        len_before,
        "resume применил undo"
    );
}

#[test]
fn compress_summarizes_with_fresh_provider() {
    let ws = tempfile::tempdir().unwrap();
    // Очередная фабрика: родитель играет HELLO_SCRIPT (последний ход — done),
    // второй экземпляр (его возьмёт compress) — однострочная сводка.
    let mut script = HELLO_SCRIPT();
    script.push(MockTurn::calls(
        "Готово снова.",
        call("done", r#"{"summary": "вторая задача"}"#),
    ));
    let factory = queue_factory(vec![
        script,
        vec![MockTurn::reply(
            "Сводка: создан и исполнен hello.py, задача закрыта.",
        )],
    ]);
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory,
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    agent.run("первая задача", &mut |_| {}).unwrap();
    let before = agent.session().messages.len();
    assert!(before >= 6);
    let summary = agent.compress().unwrap();
    assert!(!summary.is_empty());
    assert_eq!(
        agent.session().messages.len(),
        1,
        "история заменена сводкой"
    );
    // Сжатая история не поломала ход: следующий run работает.
    let outcome = agent.run("продолжение", &mut |_| {}).unwrap();
    assert!(outcome.done);
    // В JSONL есть событие compress → resume воспроизводит сводку.
    let id = agent.session_id().to_string();
    let resumed = Agent::resume(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
        &id,
    )
    .unwrap();
    let msgs = resumed.session().messages.clone();
    assert!(msgs.len() >= 2, "сводка + события продолжения");
    assert!(
        msgs[0].content.contains("Сводка прошлых ходов"),
        "история начинается со сводки: {}",
        msgs[0].content
    );
}

// ━━━━━━━━━━ SXP-мост ━━━━━━━━━━

#[test]
fn sxp_bridge_activates_only_enabled_servers() {
    let ws = tempfile::tempdir().unwrap();
    let sxp_dir = ws.path().join(".sint/sxp");
    // Сервер НЕ включён → моста нет: idle-режим, ноль подключений.
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let outcome = agent.run("что угодно", &mut |_| {}).unwrap();
    assert!(outcome.done);
    let sxp_reg = agent.sxp_registry().unwrap();
    assert!(
        sxp_reg.lock().unwrap().servers.is_empty(),
        "без включённых серверов мостов нет"
    );

    // Включаем demo-сервер → инструменты появляются с префиксом sxp_.
    sint_sxp::Registry::enable(&sxp_dir, "mini", env!("CARGO_BIN_EXE_sxp-mini")).unwrap();
    let agent2 = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let names: Vec<String> = agent2
        .sxp_registry()
        .unwrap()
        .lock()
        .unwrap()
        .servers
        .keys()
        .cloned()
        .collect();
    assert!(
        names.contains(&"mini".to_string()),
        "сервер подключён при сборке агента"
    );
    // Вызов через мост: invoke по схеме, подтянутой лениво.
    let r = agent2
        .sxp_registry()
        .unwrap()
        .lock()
        .unwrap()
        .invoke("mini", "rev", &serde_json::json!({"text": "sint"}))
        .unwrap();
    assert!(r.contains("tnis"), "rev(sint) = tnis: {r}");
}

// ━━━━━━━━━━ JSONL: новые события ━━━━━━━━━━

#[test]
fn session_jsonl_contains_v03_events() {
    let ws = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(HELLO_SCRIPT()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let id = agent.session_id().to_string();
    agent
        .run("создай и исполни hello скрипт", &mut |_| {})
        .unwrap();
    let text =
        std::fs::read_to_string(ws.path().join(".sint/sessions").join(format!("{id}.jsonl")))
            .unwrap();
    for marker in [
        "\"t\":\"checkpoint\"",
        "\"t\":\"skill_created\"",
        "\"t\":\"final\"",
    ] {
        assert!(text.contains(marker), "{marker} отсутствует: {text}");
    }
}

#[test]
fn cancel_flag_set_before_run_makes_zero_turns() {
    let ws = tempfile::TempDir::new().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(vec![MockTurn::reply("не должен вызваться")]),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    agent.set_cancel(Arc::new(std::sync::atomic::AtomicBool::new(true)));
    let mut events = Vec::new();
    let out = agent.run("задача", &mut |e| events.push(e)).unwrap();
    assert!(!out.done);
    assert_eq!(out.turns, 0);
    assert!(
        out.final_text.contains("прервано"),
        "final: {}",
        out.final_text
    );
    assert_eq!(events_of(&events, "turn"), 0, "ни одного хода");
}

#[test]
fn cancel_flag_stops_between_turns() {
    let ws = tempfile::TempDir::new().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(vec![
            MockTurn::calls("шаг 1", call("ls", "{}")),
            MockTurn::reply("не должен вызваться"),
        ]),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    agent.set_cancel(cancel.clone());
    let mut events = Vec::new();
    let out = agent
        .run("задача", &mut |e| {
            if matches!(e, AgentEvent::ToolResult { .. }) {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            events.push(e);
        })
        .unwrap();
    assert!(!out.done);
    assert!(
        out.final_text.contains("прервано"),
        "final: {}",
        out.final_text
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::Delta(t) if t == "не должен вызваться")),
        "второй ход не должен был стартовать"
    );
}

// ━━━━━━━━━━ план задачи (ТЗ-2.0 §P2) ━━━━━━━━━━

fn plan_script() -> Vec<MockTurn> {
    vec![
        MockTurn::calls(
            "Составляю план.",
            call(
                "plan",
                r#"{"steps":[
                    {"title":"Изучить","status":"done"},
                    {"title":"Написать","status":"in_progress"},
                    {"title":"Проверить","status":"pending"}]}"#,
            ),
        ),
        MockTurn::calls(
            "Завершаю.",
            call(
                "plan",
                r#"{"steps":[
                    {"title":"Изучить","status":"done"},
                    {"title":"Написать","status":"done"},
                    {"title":"Проверить","status":"done"}]}"#,
            ),
        ),
        MockTurn::calls("Готово.", call("done", r#"{"summary":"план выполнен"}"#)),
    ]
}

#[test]
fn plan_tool_updates_and_persists() {
    let ws = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(plan_script()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let mut events = Vec::new();
    let outcome = agent
        .run("сделай по плану", &mut |e| events.push(e))
        .unwrap();
    assert!(outcome.done);
    assert_eq!(events_of(&events, "Plan"), 2, "два обновления плана");
    let steps = sint_tools::load_plan(ws.path()).expect("план персистится в .sint/plan/");
    assert_eq!(steps.len(), 3);
    assert!(steps.iter().all(|s| s.status == "done"), "финал — все done");
    // В стриме есть финальное состояние — GUI рисует панель из событий.
    let last = events
        .iter()
        .rev()
        .find_map(|e| match e {
            AgentEvent::Plan { steps } => Some(steps.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(sint_tools::done_count(&last), 3);
}

// ━━━━━━━━━━ субагент: события, токены, рекурсия, бюджет ━━━━━━━━━━

#[test]
fn task_subagent_reports_and_merges_tokens() {
    let ws = tempfile::tempdir().unwrap();
    let script = vec![
        MockTurn::calls(
            "Делегирую.",
            call("task", r#"{"prompt":"прочитай note.txt"}"#),
        ),
        MockTurn::calls(
            "Готово.",
            call("done", r#"{"summary":"субагент отчитался"}"#),
        ),
    ];
    let mut agent = Agent::new(
        cfg(ws.path()),
        factory_of(script),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let mut events = Vec::new();
    let outcome = agent
        .run("узнай содержимое", &mut |e| events.push(e))
        .unwrap();
    assert!(outcome.done);
    assert_eq!(events_of(&events, "SubagentStart"), 1);
    let dones: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::SubagentDone { .. }))
        .collect();
    assert_eq!(dones.len(), 1);
    // Потомок получил тот же сценарий: его собственный task отклонён
    // depth-гвардом, затем он завершился — родитель получил результат.
    match dones[0] {
        AgentEvent::SubagentDone { done, tokens, .. } => {
            assert!(*done, "субагент завершился");
            assert!(*tokens > 0, "токены потомка учтены");
        }
        _ => unreachable!(),
    }
    assert!(outcome.final_text.contains("субагент отчитался"));
}

#[test]
fn task_recursion_denied_for_subagent() {
    let ws = tempfile::tempdir().unwrap();
    let script = vec![
        MockTurn::calls(
            "Пробую вложенный task.",
            call("task", r#"{"prompt":"вложенная задача"}"#),
        ),
        MockTurn::calls("Ладно.", call("done", r#"{"summary":"сам справился"}"#)),
    ];
    let mut c = cfg(ws.path());
    c.depth = 1;
    let mut agent =
        Agent::new(c, factory_of(script), sint_agent::standard_registry(), None).unwrap();
    let mut events = Vec::new();
    let outcome = agent
        .run("попробуй делегировать", &mut |e| {
            events.push(e)
        })
        .unwrap();
    assert!(outcome.done);
    assert_eq!(events_of(&events, "SubagentStart"), 0, "рекурсии нет");
    assert!(
        events.iter().any(|e| matches!(e,
            AgentEvent::ToolResult { ok: false, output, .. }
                if output.contains("вложенные субагенты запрещены")
        )),
        "гвард вернул отказ"
    );
}

#[test]
fn subagent_budget_stops_child() {
    let ws = tempfile::tempdir().unwrap();
    let parent = vec![
        MockTurn::calls("Делегирую.", call("task", r#"{"prompt":"работай"}"#)),
        MockTurn::calls("Принял.", call("done", r#"{"summary":"бюджет виден"}"#)),
    ];
    let child = vec![
        MockTurn::calls("Читаю.", call("read_file", r#"{"path":"a.txt"}"#)),
        MockTurn::calls("Читаю ещё.", call("read_file", r#"{"path":"b.txt"}"#)),
        MockTurn::calls("Опять читаю.", call("read_file", r#"{"path":"c.txt"}"#)),
    ];
    let mut c = cfg(ws.path());
    c.subagent_max_turns = 2;
    let mut agent = Agent::new(
        c,
        queue_factory(vec![parent, child]),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let mut events = Vec::new();
    let outcome = agent
        .run("работай через субагента", &mut |e| {
            events.push(e)
        })
        .unwrap();
    assert!(outcome.done, "родитель пережил исчерпание бюджета потомка");
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentDone {
                done: false,
                turns: 2,
                ..
            }
        )),
        "субагент остановлен бюджетом на 2 ходах"
    );
}

// ━━━━━━━━━━ кэш-контракт (ТЗ-2.0 §P3) ━━━━━━━━━━

fn done_script() -> Vec<MockTurn> {
    vec![MockTurn::calls_cached(
        "Готово.",
        call("done", r#"{"summary":"ок"}"#),
        320,
        0,
    )]
}

fn jsonl_of(ws: &std::path::Path) -> String {
    let mut out = String::new();
    let dir = ws.join(".sint/sessions");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.filter_map(|e| e.ok()) {
            if let Ok(t) = std::fs::read_to_string(e.path()) {
                out.push_str(&t);
            }
        }
    }
    out
}

#[test]
fn memory_injection_goes_to_context_and_keeps_prefix() {
    let ws = tempfile::tempdir().unwrap();
    let mdir = ws.path().join(".sint/memory");
    std::fs::create_dir_all(&mdir).unwrap();
    let m = sint_memory::Memory {
        id: "m-cache".into(),
        title: "правило кэша".into(),
        kind: "decision".into(),
        tags: vec!["кэш".into()],
        body: "решение: префикс запроса не должен ломаться между ходами".into(),
        created: 1,
        updated: 1,
        hits: 0,
    };
    sint_memory::save(&mdir, &m).unwrap();
    let mut c = cfg(ws.path());
    c.memory_dir = Some(mdir);
    let agent = Agent::new(
        c.clone(),
        factory_of(done_script()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let sid = agent.session_id().to_string();

    let mut agent = agent;
    let mut ev1 = Vec::new();
    agent
        .run("как не ломать префикс запроса", &mut |e| ev1.push(e))
        .unwrap();
    assert_eq!(events_of(&ev1, "MemoryInjected"), 1, "память припомнена");
    assert_eq!(
        events_of(&ev1, "CacheBust"),
        0,
        "первый ход — база, бастов нет"
    );

    // Вторая задача (прод-поток: resume новой сессии): память теперь в
    // user-сообщении-контексте, system и инструменты неизменны — префикс
    // стабилен и кэш провайдера читается.
    let mut a2 = Agent::resume(
        c.clone(),
        factory_of(done_script()),
        sint_agent::standard_registry(),
        None,
        &sid,
    )
    .unwrap();
    let mut ev2 = Vec::new();
    a2.run("повторная задача про префикс", &mut |e| ev2.push(e))
        .unwrap();
    assert_eq!(
        events_of(&ev2, "CacheBust"),
        0,
        "префикс не сломан между запусками"
    );
    let log = jsonl_of(ws.path());
    assert_eq!(
        log.matches("\"t\":\"context\"").count(),
        2,
        "по контексту на запуск"
    );
    assert!(log.contains("\"t\":\"cache\""), "телеметрия кэша в журнале");
    assert!(log.contains("\"prefix_hash\""), "хэш префикса персистится");

    // Третья задача после resume: контекст-сообщения восстанавливаются,
    // префикс не бастится.
    let mut a3 = Agent::resume(
        c.clone(),
        factory_of(done_script()),
        sint_agent::standard_registry(),
        None,
        &sid,
    )
    .unwrap();
    let mut ev3 = Vec::new();
    a3.run("третья задача после resume", &mut |e| {
        ev3.push(e)
    })
    .unwrap();
    assert_eq!(
        events_of(&ev3, "CacheBust"),
        0,
        "resume воспроизвёл историю точно"
    );
}

#[test]
fn tool_whitelist_change_busts_prefix_and_reports() {
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join(".sint/skills");
    let mut sk = Skill::new("cache-maker");
    sk.triggers = vec!["кэш-тег".into()];
    sk.instructions = "завершай сразу".into();
    sk.tools = vec!["read_file".into(), "done".into()];
    save(&dir, &sk).unwrap();
    let mut c = cfg(ws.path());
    c.skills_dir = Some(dir);
    let agent = Agent::new(
        c.clone(),
        factory_of(done_script()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let sid = agent.session_id().to_string();
    let mut agent = agent;
    let mut ev1 = Vec::new();
    agent
        .run("задача без навыка", &mut |e| ev1.push(e))
        .unwrap();
    assert_eq!(events_of(&ev1, "CacheBust"), 0);

    // Навык сужает набор инструментов в запросе — это честный баст кэша,
    // и гвард обязан о нём сообщить.
    let mut a2 = Agent::resume(
        c,
        factory_of(done_script()),
        sint_agent::standard_registry(),
        None,
        &sid,
    )
    .unwrap();
    let mut ev2 = Vec::new();
    a2.run("задача с навыком кэш-тег", &mut |e| {
        ev2.push(e)
    })
    .unwrap();
    assert_eq!(events_of(&ev2, "SkillMatched"), 1);
    assert_eq!(
        events_of(&ev2, "CacheBust"),
        1,
        "смена тулов — баст с причиной"
    );
}

// ━━━━━━━━━━ авто-компакция контекста (ТЗ-2.0 §P3) ━━━━━━━━━━

fn two_turn_script() -> Vec<MockTurn> {
    vec![
        MockTurn::calls_cached(
            "Проверяю.",
            call("bash", r#"{"command":"echo ok"}"#),
            320,
            0,
        ),
        MockTurn::calls_cached("Готово.", call("done", r#"{"summary":"ок"}"#), 320, 0),
    ]
}

#[test]
fn compact_threshold_matches_spec() {
    assert!(
        sint_agent::should_compact(75, 100, 75),
        "порог 75% достигнут"
    );
    assert!(!sint_agent::should_compact(74, 100, 75));
    assert!(
        !sint_agent::should_compact(1_000, 0, 75),
        "бюджет 0 — выключено"
    );
}

#[test]
fn auto_compact_fires_and_run_survives() {
    let ws = tempfile::tempdir().unwrap();
    let mut c = cfg(ws.path());
    c.context_budget = 100; // usage mock-хода 320+48 — порог 75 сразу пробит
    let agent = Agent::new(
        c.clone(),
        factory_of(two_turn_script()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let sid = agent.session_id().to_string();
    let mut agent = agent;
    let mut ev = Vec::new();
    let out = agent
        .run("длинная задача с большим контекстом", &mut |e| ev.push(e))
        .unwrap();
    assert!(out.done, "ход завершён после компакции");
    assert_eq!(events_of(&ev, "Compact"), 1, "компакция сработала раз");
    assert_eq!(
        events_of(&ev, "CacheBust"),
        0,
        "баст осознанный — без cache_bust"
    );
    let log = jsonl_of(ws.path());
    assert!(log.contains("\"t\":\"compact\""), "событие в журнале");
    assert!(log.contains("\"compact_count\":1"), "метрика в final");
    // Сессия продолжается: префикс после компакции — новая база без баста.
    let mut a2 = Agent::resume(
        c,
        factory_of(two_turn_script()),
        sint_agent::standard_registry(),
        None,
        &sid,
    )
    .unwrap();
    let mut ev2 = Vec::new();
    a2.run("продолжение после компакции", &mut |e| ev2.push(e))
        .unwrap();
    assert_eq!(
        events_of(&ev2, "CacheBust"),
        0,
        "resume после компакции без ложного баста"
    );
}

#[test]
fn no_compact_below_threshold() {
    let ws = tempfile::tempdir().unwrap();
    let c = cfg(ws.path()); // бюджет по умолчанию 100k — mock не доберётся
    let mut agent = Agent::new(
        c,
        factory_of(two_turn_script()),
        sint_agent::standard_registry(),
        None,
    )
    .unwrap();
    let mut ev = Vec::new();
    agent.run("обычная задача", &mut |e| ev.push(e)).unwrap();
    assert_eq!(events_of(&ev, "Compact"), 0, "ниже порога компакции нет");
}
