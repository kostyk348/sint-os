//! E2E протокола SXP: клиент против реального демо-сервера (собственный
//! бинарник `sxp-demo`), включая кеш fingerprint'ов и ленивые схемы.

use sint_sxp::{fingerprint, Registry, SxpClient};

#[test]
fn client_talks_to_demo_server() {
    let mut c = SxpClient::spawn(env!("CARGO_BIN_EXE_sxp-demo"), &[]).unwrap();
    assert_eq!(c.server_name, "demo");
    let tools = c.manifest().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["calc", "when", "hash"]);
    // Манифест компактный: без полных схем (каждый кортеж — строчка).
    assert!(tools.iter().all(|t| t.summary.len() < 60));

    // Схема — лениво, по одному инструменту.
    let schema = c.schema("calc").unwrap();
    assert_eq!(schema["required"][0], "a");

    // Вызовы.
    let r = c
        .invoke("calc", &serde_json::json!({"a": 6, "b": 7, "op": "*"}))
        .unwrap();
    assert!(r.contains("42"), "{r}");
    let r = c
        .invoke("hash", &serde_json::json!({"text": "sint"}))
        .unwrap();
    assert!(r.contains("hex"), "{r}");
    let err = c
        .invoke("calc", &serde_json::json!({"a": 1, "b": 2, "op": "/"}))
        .unwrap_err();
    assert!(err.contains("неизвестная op"));
    c.shutdown();
}

#[test]
fn registry_caches_manifest_and_pulls_schemas_lazily() {
    let dir = tempfile::tempdir().unwrap();
    let mut reg = Registry::load(dir.path().join("sxp"));

    // Подключение: манифест получен и закеширован с fingerprint'ом.
    let tools = reg.connect("demo", env!("CARGO_BIN_EXE_sxp-demo")).unwrap();
    assert_eq!(tools.len(), 3);

    // Перезагрузка реестра из кеша: сервер и fingerprint на месте.
    let reg2 = Registry::load(dir.path().join("sxp"));
    let cached = reg2.servers.get("demo").unwrap();
    assert_eq!(cached.fingerprint, fingerprint(&tools));
    assert!(cached.schemas.is_empty(), "в idle схем нет — 0 токенов");
    assert_eq!(reg2.bridged_names("demo").len(), 3);

    // Ленивая схема: первый вызов тянет схему и сохраняет её.
    let schema = reg.ensure_schema("demo", "calc").unwrap();
    assert_eq!(schema["type"], "object");
    let reg3 = Registry::load(dir.path().join("sxp"));
    assert!(reg3.servers["demo"].schemas.contains_key("calc"));

    // Стоимость активации = только выданные схемы, не весь манифест.
    let cost = reg3.servers["demo"].active_tokens(&["calc".to_string()]);
    assert!(
        cost > 0 && cost < 120,
        "схема одного инструмента компактна: {cost}"
    );
    let idle = reg3.servers["demo"].active_tokens(&Vec::<String>::new());
    assert_eq!(idle, 0);

    // Invoke через реестр (сервер спавнится на вызов и гасится).
    let r = Registry::load(dir.path().join("sxp"))
        .invoke(
            "demo",
            "calc",
            &serde_json::json!({"a": 2, "b": 3, "op": "+"}),
        )
        .unwrap();
    assert!(r.contains("5"), "{r}");
}

#[test]
fn stale_fingerprint_is_refreshed() {
    // Кеш с «устаревшим» fingerprint должен обновиться при connect.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("sxp");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("cache.json"),
        r#"{"servers":{"demo":{"cmd":"none","fingerprint":"stale","tools":[],"schemas":{}}}}"#,
    )
    .unwrap();
    let mut reg = Registry::load(&root);
    reg.connect("demo", env!("CARGO_BIN_EXE_sxp-demo")).unwrap();
    assert_ne!(reg.servers["demo"].fingerprint, "stale");
    assert_eq!(reg.servers["demo"].tools.len(), 3);
}
