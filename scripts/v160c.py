#!/usr/bin/env python3
"""v1.6.0 часть 3: webui (source в API/бейджи), тесты (factory v2, lint,
brev-roundtrip, skill_create, parse_distill, промпт), версии, CHANGELOG."""
import sys
FAILED = []

def patch(path, old, new, label=None, count=1):
    if label is None:
        label = old.strip().splitlines()[0][:44]
    s = open(path, encoding='utf-8').read()
    n = s.count(old)
    if n != count:
        FAILED.append(f"{label}: count={n}")
        return
    open(path, 'w', encoding='utf-8').write(s.replace(old, new, count))
    print(f"  ok: {label}")

SK = 'crates/sint-skills/src/lib.rs'
AG = 'crates/sint-agent/src/lib.rs'
API = 'crates/sint-webui/src/api.rs'
H = 'crates/sint-webui/src/index.html'

# ══ API: source в /skills и /skills/get ═════════════════════════════════
patch(API, '''"uses": s.stats.uses, "ok": s.stats.ok, "fail": s.stats.fail,''',
'''"uses": s.stats.uses, "ok": s.stats.ok, "fail": s.stats.fail,
                    "source": s.source,''', 'api: source ×2', count=2)

# ══ GUI: бейдж источника в списке и просмотре ═══════════════════════════
patch(H, '''      tr.innerHTML = `<td><b>${esc(s.name)}</b><div class="dim" style="font-size:11px">${esc(s.description || '')}</div></td>''',
'''      tr.innerHTML = `<td><b>${esc(s.name)}</b> ${s.source && s.source !== 'авто' ? `<span class="badge">${esc(s.source)}</span>` : ''}<div class="dim" style="font-size:11px">${esc(s.description || '')}</div></td>''',
'gui: бейдж источника в списке')

patch(H, '''    <span class="badge">v${s.version}</span>''',
'''    <span class="badge">v${s.version}</span>
    <span class="badge">${esc(s.source || 'авто')}</span>''', 'gui: бейдж источника во вью')

# ══ тесты sint-skills: фабрика v2 + линт + brev source ══════════════════
patch(SK, '''    #[test]
    fn factory_creates_router_matchable_skill() {
        let seq = vec![
            ("bash".to_string(), "pytest -x -q".to_string()),
            ("read_file".to_string(), "test_calc.py".to_string()),
            (
                "edit_file".to_string(),
                "test_calc.py: исправлен импорт".to_string(),
            ),
            ("bash".to_string(), "pytest -x -q (зелёный)".to_string()),
        ];
        let s = Factory::from_transcript(
            "почини падающие pytest тесты в проекте",
            &seq,
            "тесты зелёные",
        );
        assert_eq!(s.name, "почини-падающие-pytest");
        assert!(!s.triggers.is_empty());
        assert!(s.instructions.contains("pytest -x -q"));
        assert!(s.tools.contains(&"edit_file".to_string()));''',
'''    #[test]
    fn factory_creates_router_matchable_skill() {
        let seq = vec![
            ("bash".to_string(), "pytest -x -q".to_string(), true),
            ("read_file".to_string(), "test_calc.py".to_string(), true),
            (
                "edit_file".to_string(),
                "test_calc.py: исправлен импорт".to_string(),
                true,
            ),
            (
                "sxp_ci_runner_run".to_string(),
                "{\\"cmd\\": \\"pytest\\"}".to_string(),
                false,
            ),
            ("bash".to_string(), "pytest -x -q (зелёный)".to_string(), true),
        ];
        let sxp = vec![("ci_runner".to_string(), "python3 sxp-ci-runner".to_string())];
        let s = Factory::from_transcript(
            "почини падающие pytest тесты в проекте",
            &seq,
            "тесты зелёные",
            &sxp,
        );
        assert_eq!(s.name, "почини-падающие-pytest");
        assert!(!s.triggers.is_empty());
        assert!(s.instructions.contains("pytest -x -q"));
        assert!(s.instructions.contains("Подводные камни"), "секция отказов: {}", s.instructions);
        assert!(s.instructions.contains("SXP-зависимости"), "секция SXP");
        assert!(
            s.instructions.contains("sxp connect ci_runner"),
            "команда подключения сервера"
        );
        assert_eq!(s.source, "авто");
        assert!(s.tools.contains(&"edit_file".to_string()));''',
'sk: тест фабрики v2')

patch(SK, '''    #[test]
    fn doctor_detects_collisions_and_gaps() {''',
'''    #[test]
    fn lint_rejects_junk_and_passes_structured() {
        let mut junk = Skill::new("junk");
        junk.triggers = vec!["джанк".into()];
        junk.instructions = "мало".into();
        assert!(
            lint_skill(&junk).iter().any(|i| i.starts_with("reject")),
            "пустышка отклоняется"
        );
        let mut good = Skill::new("good");
        good.description = "делает дело".into();
        good.triggers = vec!["тест".into()];
        good.instructions =
            "Когда применять: тест.\\nПроцедура:\\n1. шаг\\nПроверка: ок".into();
        assert!(lint_skill(&good).is_empty(), "лишних замечаний нет");
        let mut big = good.clone();
        big.instructions = "x".repeat(17000);
        assert!(
            lint_skill(&big).iter().any(|i| i.starts_with("reject")),
            "перекачанное тело отклоняется"
        );
    }

    #[test]
    fn brev_roundtrip_keeps_source() {
        let mut s = Skill::new("src-test");
        s.source = "агент".into();
        s.description = "тест источника".into();
        s.triggers = vec!["источник".into()];
        s.instructions = "Когда применять: источник.\\nПроцедура:\\n1. шаг\\nПроверка: ок".into();
        let dir = tempdir().unwrap();
        save(dir.path(), &s).unwrap();
        let (loaded, _) = load_dir(dir.path());
        assert_eq!(loaded[0].source, "агент");
    }

    #[test]
    fn doctor_detects_collisions_and_gaps() {''',
'sk: тесты линтера и brev')

# ══ тесты sint-agent: skill_create, parse_distill, промпт ═══════════════
patch(AG, '''    #[test]
    fn platform_aware_and_speaks_words() {''',
'''    #[test]
    fn skill_create_tool_saves_and_rejects() {
        let ws = std::env::temp_dir().join(format!("skill-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let t = SkillCreateToolDef {
            dir: Some(ws.join("skills")),
        };
        let ctx = ToolCtx::new(&ws, 30, 4000);
        let args = serde_json::json!({
            "name": "Deploy Staging!",
            "description": "деплой стейджинга",
            "triggers": ["деплой", "стейджинг"],
            "instructions": "Когда применять: деплой стейджинга.\\nПроцедура:\\n1. bash ./deploy.sh\\nПроверка: curl /healthz → 200"
        });
        let r1 = t.run(&args, &ctx);
        assert!(r1.ok, "{}", r1.output);
        assert!(
            ws.join("skills")
                .join("deploy-staging")
                .join("skill.brev")
                .exists(),
            "имя санитизировано, файл навыка создан"
        );
        // дубль — отказ
        let r2 = t.run(&args, &ctx);
        assert!(!r2.ok, "дубликат должен отклоняться: {}", r2.output);
        // джанк-тело — reject линтера
        let junk = serde_json::json!({
            "name": "junk", "description": "пустышка",
            "triggers": ["джанк"], "instructions": "мало"
        });
        let r3 = t.run(&junk, &ctx);
        assert!(!r3.ok && r3.output.contains("отклонён"), "{}", r3.output);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn parse_distill_reads_json_from_noise() {
        let (name, _d, tr, ins, _t) = parse_distill(
            "Вот навык:\\n```json\\n{\\"name\\": \\"deploy\\", \\"description\\": \\"д\\", \
             \\"triggers\\": [\\"деплой\\"], \\"instructions\\": \
             \\"Когда применять: деплой.\\nПроцедура: bash ./deploy.sh\\", \\"tools\\": [\\"bash\\"]}\\n```",
        )
        .unwrap();
        assert_eq!(name, "deploy");
        assert_eq!(tr, vec!["деплой".to_string()]);
        assert!(ins.contains("Процедура"));
    }

    #[test]
    fn prompt_teaches_skill_create() {
        let p = default_system_prompt();
        assert!(p.contains("skill_create"), "промпт учит создавать навыки");
        assert!(p.contains("уроки, не лог"), "стандарт гермеса в промпте");
    }

    #[test]
    fn platform_aware_and_speaks_words() {''', 'ag: тесты skill_create/parse/prompt')

# ══ версии 1.6.0 ════════════════════════════════════════════════════════
patch('Cargo.toml', 'version = "1.5.9"', 'version = "1.6.0"', 'Cargo.toml')
patch('src-tauri/Cargo.toml', 'version = "1.5.9"', 'version = "1.6.0"', 'tauri Cargo.toml')
patch('src-tauri/tauri.conf.json', '"version": "1.5.9"', '"version": "1.6.0"', 'tauri.conf.json')
s = open('src-tauri/Cargo.lock', encoding='utf-8').read()
old = 'name = "sint-desktop"\nversion = "1.5.9"'
if old in s:
    open('src-tauri/Cargo.lock', 'w', encoding='utf-8').write(
        s.replace(old, 'name = "sint-desktop"\nversion = "1.6.0"'))
    print('  ok: desktop lock 1.6.0')

# ══ CHANGELOG ═══════════════════════════════════════════════════════════
p = 'CHANGELOG.md'
s = open(p, encoding='utf-8').read()
old = '''Формат — Keep a Changelog, версии — semver.

## [1.5.9] — 2026-12-10'''
new = '''Формат — Keep a Changelog, версии — semver.

## [1.6.0] — 2026-12-10

### Навыки — путь гермеса: уроки, не логи

Авто-создание скиллов переработано по образцу learning loop'а Hermes Agent
(Nous Research): навык — обобщаемый урок, а не транскрипт.

- **skill_create** — новый инструмент агента: модель сама фиксирует
  проверенный процесс, как только он сложился (в т.ч. путь, найденный
  после ошибок). Системный промпт задаёт стандарт тела — секции
  «Когда применять / Процедура / Подводные камни / Проверка» — и границу:
  не фиксировать тривиальное (1–2 шага) и то, что и так в контексте.
- **Дистилляция после успеха**: для задач без матча навыка — один
  LLM-вызов превращает транскрипт (с пометками ok/✗) в структурированный
  урок. Mock-провайдер не тратится; любой сбой/кривой JSON — фолбэк в
  детерминированную фабрику.
- **Фабрика v2**: секции вместо дампа шагов; реальные отказы → «Подводные
  камни»; подряд-дубликаты шагов схлопываются, лимит 12; имя ≤48 символов.
- **SXP-зависимости**: если задача использовала SXP-инструменты, в навык
  пишется секция с командами подключения серверов — `sxp connect <имя>
  "<cmd>"` из реестра. Навык больше не «молчит» о своих зависимостях.
- **Линтер навыка** (адвайзори, как у гермеса): reject при теле <80 или
  >16k символов, пустых триггерах; warn на пустом описании и теле без
  структуры. Замечания возвращаются агенту в результате skill_create;
  авто-навык с reject не сохраняется вовсе.
- Поле **source** («штатный» / «агент» / «авто») — в BREV (обратно
  совместимо), API `/skills` и GUI: бейдж в списке и в просмотре.

## [1.5.9] — 2026-12-10'''
assert s.count(old) == 1
open(p, 'w', encoding='utf-8').write(s.replace(old, new))
print('  ok: changelog')

# ══ e2e: source в списке навыков ════════════════════════════════════════
patch('scripts/e2e_full.py', '''st, b = req(ba, 'GET', '/api/v1/skills')
check('S4: список навыков', st == 200 and b.count('"name"') >= 1, b[:120])''',
'''st, b = req(ba, 'GET', '/api/v1/skills')
check('S4: список навыков + source', st == 200 and b.count('"name"') >= 1 and '"source"' in b, b[:120])''',
'e2e: S4 source')

print('FAILED:', FAILED if FAILED else 'v1.6.0 лег')
sys.exit(1 if FAILED else 0)
