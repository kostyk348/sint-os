# SINT-OS — Spec2Artifact Runtime v1.2

Детерминированный агентский харнесс уровня Pi/Hermes **с полной экосистемой**:
агентный цикл с tool-calling и сессиями, **живой чат в GUI**, **API v1 с
ключами и тарифами**, **пакеты расширений**, **самосовершенствующаяся система
навыков** и **SXP — свой протокол внешних инструментов вместо MCP** (0 токенов
в idle) — поверх иммутабельного `.eml`-хранилища (mime-os).

## Скриншоты — GUI v4 (v1.0)

![Бесконечный холст: 8 окон на 74%, мини-карта, зум-кластер −/74%/+/⤢](docs/screenshots/v11-canvas-many.png)
![Холст в зуме: окна масштабируются как объекты холста, сетка — с ними](docs/screenshots/v11-canvas-zoomin.png)
![Рабочий стол GUI v4: мозаика окон — сессии, чат с ботом, боты-карточки](docs/screenshots/v10-desktop.png)
![Мульти-чат каскадом: каждое окно — свой бот (чип «Ревизор» зелёный) и своя сессия](docs/screenshots/v10-multichat.png)
![Шесть окон одновременно: сессии, чат, боты, JSONL-просмотр сессии, расход, прогоны, SXP](docs/screenshots/v10-six-windows.png)
![Чат с ботом «Разработчик»: навык авто-создан SkillFactory из успешной задачи](docs/screenshots/v10-chat-bot.png)
![Форма бота: роль/провайдер/навыки/лимиты/цвет](docs/screenshots/v10-bot-form.png)
![События сессии: JSONL-цепочка с checkpoint](docs/screenshots/v10-session-view.png)
![Терминал: BREV-clause — факториал, пайплайн, E-CAP и E-FUEL](docs/screenshots/07-brev-clause.png)
![Терминал: exec + skills list — авто-создание навыка из успешной задачи](docs/screenshots/08-cli-agent.png)
![Терминал: пакеты, RPC, API v1 (чат/навык/ledger)](docs/screenshots/09-ecosystem.png)

Страница GUI — один самодостаточный HTML (~71 КБ), ванильный JS без
фреймворков: ~1.1 МБ JS-кучи после полного диалога, кольцевой буфер лога на
500 узлов, drag/pan на pointer-events с rAF-батчингом, мини-карта — один
`<canvas>`, ни одного polling-цикла. Холст: screen = world·z + (x, y),
координаты клампятся к ±2^53 (i64-диапазон).

## Матрица фич vs Pi / Hermes (v1.2)

| Возможность | SINT-OS v1.2 | Pi | Hermes |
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
cargo test --workspace          # 152 теста: E2E бинарником, API, BREV-программы, GUI-сервер

# Логин и статус провайдеров (ключи в .sint/keys.env, права 600)
sint login --provider openai --key sk-...
sint providers

# Агент: mock — детерминированный E2E без сети; реальная модель — замените спеку
sint exec --mock --workspace ws "создай и исполни hello.py"
sint exec --provider openai://gpt-4o-mini "напиши pytest-тесты для solve.py и прогони"
sint chat --provider local://qwen@http://127.0.0.1:8080/v1 --approve
# REPL: /help /tools /tokens /skills /undo /retry /compress /quit

# Сервер: инспектор + GUI-чат + API v1 + подписки
sint serve --vault demo-vault --workspace ws \
           --provider mock://demo --keys .sint/api-keys.json --addr 127.0.0.1:8787
#   workspace теперь по умолчанию = текущий каталог: боты/чат/навыки/SXP
#   работают из коробки; чистый инспектор — sint serve --no-workspace
#   desktop-режим: GUI сам открывается в браузере по готовности сервера
#   (start/open/xdg-open); --no-open — выключить автооткрытие
#   сессии по умолчанию — ws/.sint/sessions (видны в GUI сразу);
#   GET  /api/v1/status|sessions|skills|sxp|usage|keys|provider
#   POST /api/v1/chat {"task":...,"session":...,"bot":...} — NDJSON-стриминг
#   POST /api/v1/skills {"name","enabled"}  ·  /api/v1/sxp {"name","cmd"}
#   POST /api/v1/bots {"name","system","provider","max_turns","color"}
#   POST /api/v1/provider {"spec","set_keys":{NAME:value}} — модель и ключи
#        провайдера из GUI, применяются без перезапуска (.sint/keys.env, 600)
#   POST /api/v1/keys {"plan":free|pro|team} · DELETE /api/v1/keys?key=…
#        · POST /api/v1/keys/plan {"key","plan"} — подписки из GUI; первый
#        созданный ключ включает Bearer-авторизацию сервера

# RPC для IDE/скриптов: NDJSON over stdio
echo '{"op":"chat","task":"создай hello.py"}' | sint rpc --mock --workspace ws

# Навыки: авто-поиск + авто-создание + самоулучшение
sint skills list|enable|disable|doctor|prune

# Пакеты экосистемы (навыки + контракты + SXP-серверы)
sint pkg add ./my-pack          # или git-URL
sint pkg list

# GUI v4.3: бесконечный холст — окна/сессии/боты (панорама фоном,
# Ctrl+колесо — зум к курсору 0.15–4x, мини-карта, ⤢ показать всё)
# Ctrl+K — переключатель окон, F1 — справка по хоткеям, Enter — отправка в чате,
# ■ — прервать стриминг, ⧉ — скопировать ответ
# ⚙ Настройки (Alt+P): провайдер и ключи модели, выдача/отзыв ключей
#   подписок, смена тарифа — всё без правки файлов руками
sint serve --vault demo-vault --workspace ./ws --provider mock://demo
#  → http://127.0.0.1:8787: чаты в окнах на холсте, боты-профили, сессии

# Подключения подписок (GUI «🔗 Подключения», Alt+L)
#   Claude Pro/Max:   импорт из ~/.claude/.credentials.json → claude://claude-sonnet-4-5
#   ChatGPT Plus/Pro: импорт из ~/.codex/auth.json          → codex://gpt-5-codex
#                     (Responses API против chatgpt.com/backend-api/codex,
#                      авто-обновление access-токена по refresh_token)
#   Gemini:           ключ AI Studio                        → gemini://gemini-2.5-pro
#   OpenCode:         перенос ключей из ~/.local/share/opencode/auth.json
#   спеку можно указать у бота/в чате/в «Настройках» — или не указывать вовсе:
#   сервер сам возьмёт первую доступную учётку
#   GET  /api/v1/connections · POST /api/v1/connections {service,token}
#   POST /api/v1/connections/import {service} · /refresh {id} · DELETE /connections?id=

# Боты из CLI
sint bots list && sint bots add Ревизор --system "проверяешь код" --color "#3fb950"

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

## ⬇ Скачать v1.4.0

Готовые бинарники — в [**Releases**](https://github.com/kostyk348/sint-os/releases/latest):
каждый тег `v*` собирается GitHub Actions (release-профиль, LTO thin) на четырёх раннерах.

| Платформа | Архив |
|---|---|
| **Windows** x64 | `sint-v*-x86_64-pc-windows-msvc.zip` |
| **Linux** x64 | `sint-v*-x86_64-unknown-linux-gnu.tar.gz` |
| **Linux** arm64 | `sint-v*-aarch64-unknown-linux-gnu.tar.gz` |
| **macOS** Apple Silicon | `sint-v*-aarch64-apple-darwin.zip` (Intel — сборка из исходников) |

В архиве: `sint` (CLI + GUI-сервер), `sxp-demo` (демо SXP-серверы), README; рядом — файл `.sha256`.
Кросс-платформенная сборка проверяется CI (`build-smoke`: Windows/Linux/macOS) на каждый пуш.

### 🖥 Desktop-приложение (Tauri)

На том же теге в Release лежат нативные приложения с иконкой и окном —
внутри тот же локальный сервер `sint-webui` + GUI v4.2, без внешнего браузера:

| Платформа | Артефакт |
|---|---|
| **Windows** x64 | `SINT-OS_*_x64-setup.exe` (NSIS) / `SINT-OS_*_x64_en-US.msi` |
| **macOS** Apple Silicon | `SINT-OS_*_aarch64.dmg` |
| **Linux** x64 | `SINT-OS_*_amd64.deb` / `sint-os_*_amd64.AppImage` |

Desktop-бинарник принимает те же флаги, что `sint serve`:
`SINT-OS --workspace ./ws --provider mock://demo` (порт по умолчанию — первый
свободный; адрес виден в логе запуска). Браузерный вариант остаётся:
`sint serve --workspace ./ws` сам открывает GUI в браузере.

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
