# SINT-OS — Spec2Artifact Runtime v0.3

Детерминированный агентский харнесс уровня Pi/Hermes **с полной экосистемой**:
агентный цикл с tool-calling и сессиями, **живой чат в GUI**, **API v1 с
ключами и тарифами**, **пакеты расширений**, **самосовершенствующаяся система
навыков** и **SXP — свой протокол внешних инструментов вместо MCP** (0 токенов
в idle) — поверх иммутабельного `.eml`-хранилища (mime-os).

## Скриншоты

![Живой чат с агентом: навык pytest-fix активирован роутером (инъекция 35 ток.), whitelist-гейт, стриминг tool-вызовов](docs/screenshots/02-chat-streaming.png)
![Прогоны: .eml-инспектор с BLAKE3-цепочкой SPEC→DRAFT→ORACLE_CHECK→HOMEO_RESET](docs/screenshots/01-runs-inspector.png)
![Навыки: библиотека + живая проверка роутера](docs/screenshots/03-skills.png)
![SXP-серверы: fingerprint-кеш, компактные манифесты](docs/screenshots/04-sxp.png)
![Сессии агента: JSONL-события с навыками и субагентами](docs/screenshots/06-sessions.png)
![Терминал: BREV-clause — факториал, пайплайн, E-CAP и E-FUEL](docs/screenshots/07-brev-clause.png)
![Терминал: exec + skills list — авто-создание навыка из успешной задачи](docs/screenshots/08-cli-agent.png)
![Терминал: пакеты, RPC, API v1 (чат/навык/ledger)](docs/screenshots/09-ecosystem.png)

## Матрица фич vs Pi / Hermes (v0.3)

| Возможность | SINT-OS v0.3 | Pi | Hermes |
|---|---|---|---|
| Мультипровайдерный LLM API | ✅ OpenAI/Anthropic/local/mock + keystore (`sint login`) | ✅ | ✅ |
| Tool-calling + стриминг | ✅ (терминал, GUI, API, RPC) | ✅ | ✅ |
| REPL / headless | ✅ `chat` / `exec` (+ /undo /retry /compress /skills) | ✅ | ✅ |
| Сессии с resume | ✅ JSONL + транзакции истории (undo/compress) | ✅ | ✅ |
| **API + подписки** | ✅ `/api/v1`: Bearer-ключи, планы free/pro/team, квоты, ledger | — | частично (Portal) |
| **GUI с живым чатом** | ✅ веб-инспектор: чат со стримингом, навыки, SXP, расход | ✅ TUI | ✅ TUI+desktop |
| **Пакеты расширений** | ✅ `sint pkg add` (навыки+контракты+SXP-серверы; локальный путь/git) | ✅ npm/git | ✅ Skills Hub |
| **RPC / print-режим** | ✅ `sint rpc` NDJSON over stdio | ✅ | ✅ gateway |
| Approval-слой | ✅ `--approve` + callback/API | ✅ | ✅ |
| Субагенты | ✅ tool `task` (изолированная сессия, depth 1) | ❌ by design | ✅ |
| Память | ✅ Historian (BM25+decay) + навыки самоулучшаются | ❌ | ✅ |
| **Система навыков (авто-поиск + авто-создание)** | ✅ **уникально**: детерминированный роутер, Factory, doctor/prune | ❌ | Skills (agentskills.io) |
| **Свой протокол вместо MCP** | ✅ **уникально**: SXP — fingerprint-кеш, ленивые схемы, idle = 0 токенов | ❌ | ✅ MCP |
| Детерминированные оракулы по контракту | ✅ **уникально** (Oracle Sieve) | ❌ | ❌ |
| Гомеостаз (L/D/T, Tabu, эскалация) | ✅ **уникально** | ❌ | частично |
| Провенанс BLAKE3-цепочкой | ✅ **уникально** (.eml) | sessions | FTS5 |

✅ готово · — отсутствует

## Быстрый старт

```bash
cargo build --release -p sint-cli -p sint-sxp
cargo test --workspace          # 162+ теста, включая E2E бинарником, API и BREV-программами

# Логин и статус провайдеров (ключи в .sint/keys.env, права 600)
sint login --provider openai --key sk-...
sint providers

# Агент: mock — детерминированный E2E без сети; реальная модель — замените спеку
sint exec --mock --workspace ws "создай и исполни hello.py"
sint exec --provider openai://gpt-4o-mini "напиши pytest-тесты для solve.py и прогони"
sint chat --provider local://qwen@http://127.0.0.1:8080/v1 --approve
# REPL: /help /tools /tokens /skills /undo /retry /compress /quit

# Сервер: инспектор + GUI-чат + API v1 + подписки
sint serve --vault demo-vault --sessions ws/.sint/sessions --workspace ws \
           --provider mock://demo --keys .sint/api-keys.json --addr 127.0.0.1:8787
#   GET  /api/v1/status|sessions|skills|sxp|usage|keys
#   POST /api/v1/chat {"task":...,"session":...}   — NDJSON-стриминг событий
#   POST /api/v1/skills {"name","enabled"}  ·  /api/v1/sxp {"name","cmd"}
#   ключи API: sint-ключи создаются в .sint/api-keys.json (планы free/pro/team)

# RPC для IDE/скриптов: NDJSON over stdio
echo '{"op":"chat","task":"создай hello.py"}' | sint rpc --mock --workspace ws

# Навыки: авто-поиск + авто-создание + самоулучшение
sint skills list|enable|disable|doctor|prune

# Пакеты экосистемы (навыки + контракты + SXP-серверы)
sint pkg add ./my-pack          # или git-URL
sint pkg list

# BREV-clause: детерминированные проверки без LLM (референс kostyk348/brev)
sint brev run examples/factorial.brev          # 6! = 720
sint brev run examples/pipeline.brev --fuel 100000
sint brev check my_checks.brev

# Spec2Artifact-конвейер (без LLM): demo/run/verify/dump
sint demo --vault demo-vault
```

Документация: [HARNESS.md](HARNESS.md) — цикл агента и безопасность;
[SKILLS.md](SKILLS.md) — навыки и экономика инъекций;
[SXP.md](SXP.md) — протокол внешних инструментов vs MCP;
[BREV.md](BREV.md) — сверка семантики BREV с референсом и два профиля языка.

## Архитектура (15 крейтов)

| Крейт | Слой | Содержимое |
|---|---|---|
| `sint-brev` | L4 | **два профиля**: BREV-clause (язык клауз из [kostyk348/brev](https://github.com/kostyk348/brev): арностные аргументы, пайпы, макросы, caps, fuel/depth) + BREV-data (S-выражения для манифестов) + язык патчей |
| `sint-eml` | L1/L2 | .eml-ваулт, BLAKE3-цепочка, шина событий |
| `sint-contracts` | L4 | модель контрактов UGS/ACP |
| `sint-homeo` | L3 | L_t/D_t/T_t, Tabu, лестница реакций |
| `sint-slicer` | L4 | DSO-Slicer минимального контекста |
| `sint-actors` | роли | ScriptedMutator, LLM-воркер (на sint-llm), Historian |
| `sint-oracles` | проверка | Oracle Sieve: 7 ступеней в песочнице |
| `sint-engine` | L3 | EAFAR: FSM Spec2Artifact |
| `sint-llm` | агент | единый LLM API + KeyStore (.sint/keys.env) |
| `sint-tools` | агент | bash/read/write/edit/glob/grep/ls/oracle/done |
| `sint-agent` | агент | цикл, сессии-транзакции, task-субагенты, approval, SXP-мост |
| **`sint-skills`** | уникально | навыки: роутер (0 ток. в idle), Factory, stats, doctor/prune |
| **`sint-sxp`** | уникально | SXP: клиент, fingerprint-кеш, ленивые схемы, реестр (+ демо-серверы) |
| `sint-webui` | L5/API | инспектор + GUI-чат + /api/v1: ключи, планы, квоты, ledger |
| `sint-cli` | L5 | chat/exec/sessions/skills/pkg/login/providers/rpc/serve/run/demo/verify… |

## Лицензия

MIT. Референсы: [pi](https://github.com/earendil-works/pi) (минимализм),
[Hermes](https://github.com/NousResearch/hermes-agent) (память/сессии);
репозитории kostyk348 — см. отчёт, раздел «Ссылки».
