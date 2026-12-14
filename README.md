<div align="center">

# 🧠 SINT-OS

### Spec2Artifact Runtime · Детерминированный агентский харнесс с полной экосистемой
### Deterministic agent harness with a full ecosystem

**Работает на ваших подписках: Claude Pro/Max · ChatGPT Plus · Gemini · OpenCode**
**Runs on your subscriptions: Claude Pro/Max · ChatGPT Plus · Gemini · OpenCode**

![CI](https://github.com/kostyk348/sint-os/actions/workflows/ci.yml/badge.svg)
![Release](https://img.shields.io/github/v/release/kostyk348/sint-os)
![Tests](https://img.shields.io/badge/tests-219_passing-3fb950)
![Rust](https://img.shields.io/badge/Rust-stable-orange)
![License](https://img.shields.io/github/license/kostyk348/sint-os)

**[🇷🇺 Русский](#-русский) · [🇺🇸 English](#-english)**

</div>

---

# 🇷🇺 Русский

SINT-OS — агентский харнесс уровня Pi/Hermes **с полной экосистемой**: агентный
цикл с tool-calling и сессиями, живой чат в GUI на бесконечном холсте, API v1
с ключами и тарифами, пакеты расширений, самосовершенствующаяся система
навыков и SXP — свой протокол внешних инструментов вместо MCP (0 токенов
в idle) — поверх иммутабельного `.eml`-хранилища (mime-os).

**Чем отличается от «ещё одного агента»:**

- **Навыки без токенов в idle** — детерминированный роутер подбирает навык до
  запроса к модели; SkillFactory превращает успешные задачи в новые навыки.
- **SXP вместо MCP** — fingerprint-кеш и ленивые схемы: пока инструменты не
  нужны, они не стоят ни одного токена.
- **Подписки как бэкенды** — платите Claude Pro/Max или ChatGPT Plus и
  подключайте учётку в один клик, без ручных API-ключей (v1.4.0).
- **Детерминизм** — Oracle Sieve, BREV-clause, гомеостаз L/D/T и BLAKE3-цепочка
  провенанса каждого действия.

## 📑 Оглавление

- [Скриншоты](#-скриншоты--gui-v44)
- [Матрица фич vs Pi / Hermes](#-матрица-фич-vs-pi--hermes)
- [Подключения подписок](#-подключения-подписок--v140)
- [Быстрый старт](#-быстрый-старт)
- [Скачать](#-скачать-v140)
- [Архитектура](#-архитектура-15-крейтов)
- [Документация](#-документация)
- [Лицензия](#-лицензия)

## 🖼 Скриншоты — GUI v4.5

<table>
<tr>
<td width="50%"><img src="docs/screenshots/v11-canvas-many.png" alt="Бесконечный холст"/><br><sub>Бесконечный холст: 8 окон, мини-карта, зум-кластер</sub></td>
<td width="50%"><img src="docs/screenshots/v10-desktop.png" alt="Рабочий стол GUI"/><br><sub>Рабочий стол: мозаика окон — сессии, чат с ботом, боты</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/screenshots/v10-multichat.png" alt="Мульти-чат каскадом"/><br><sub>Мульти-чат: каждое окно — свой бот и своя сессия</sub></td>
<td width="50%"><img src="docs/screenshots/v10-chat-bot.png" alt="Чат с ботом"/><br><sub>Навык авто-создан SkillFactory из успешной задачи</sub></td>
</tr>
</table>

<details>
<summary><b>Ещё 10 скриншотов</b> — холст в зуме, форма бота, JSONL-сессии, BREV, CLI, API</summary>

![Холст в зуме](docs/screenshots/v11-canvas-zoomin.png)
![Чат на холсте](docs/screenshots/v11-canvas-chat.png)
![Вписать всё](docs/screenshots/v11-canvas-fit.png)
![Форма бота](docs/screenshots/v10-bot-form.png)
![Сессии](docs/screenshots/v10-sessions.png)
![Шесть окон](docs/screenshots/v10-six-windows.png)
![JSONL-сессия](docs/screenshots/v10-session-view.png)
![BREV-clause](docs/screenshots/07-brev-clause.png)
![CLI-агент](docs/screenshots/08-cli-agent.png)
![Экосистема](docs/screenshots/09-ecosystem.png)

</details>

Страница GUI — один самодостаточный HTML (~71 КБ), ванильный JS без
фреймворков: ~1.1 МБ JS-кучи после полного диалога, кольцевой буфер лога на
500 узлов, drag/pan на pointer-events с rAF-батчингом, мини-карта — один
`<canvas>`, ни одного polling-цикла. Холст: `screen = world·z + (x, y)`,
координаты клампятся к ±2^53 (i64-диапазон).

## ⚔️ Матрица фич vs Pi / Hermes

| Возможность | SINT-OS v1.4 | Pi | Hermes |
|---|---|---|---|
| Мультипровайдерный LLM API | ✅ OpenAI/Anthropic/local/mock + keystore (`sint login`) | ✅ | ✅ |
| **Подписки как бэкенды** | ✅ **уникально**: Claude Pro/Max, ChatGPT Plus (Codex), Gemini, OpenCode — импорт учёток в один клик | ❌ | ❌ |
| Tool-calling + стриминг | ✅ (терминал, GUI, API, RPC) | ✅ | ✅ |
| REPL / headless | ✅ `chat` / `exec` (+ /undo /retry /compress /skills) | ✅ | ✅ |
| Сессии с resume | ✅ JSONL + транзакции истории (undo/compress) | ✅ | ✅ |
| **API + подписки** | ✅ `/api/v1`: Bearer-ключи, планы free/pro/team, квоты, ledger | — | частично (Portal) |
| **GUI с живым чатом** | ✅ веб-инспектор: холст, чат со стримингом, навыки, SXP, расход | ✅ TUI | ✅ TUI+desktop |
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

✅ готово · ❌ отсутствует · — нет данных

## 🔗 Подключения подписок — v1.4.0

Вы платите за подписку — и используете её как бэкенд модели. SINT-OS импортирует
учётку из CLI-инструмента, которым вы уже пользуетесь, или принимает вставленный
токен. Окно **«🔗 Подключения»** (Alt+L) или API `/api/v1/connections`.

| Сервис | Источник учётки | Спека провайдера |
|---|---|---|
| **Claude Pro/Max** | `~/.claude/.credentials.json` (`claudeAiOauth`) или токен `sk-ant-oat01-…` | `claude://claude-sonnet-4-5` |
| **ChatGPT Plus/Pro** | `~/.codex/auth.json` (`tokens.access_token/refresh_token/account_id`) | `codex://gpt-5-codex` |
| **Gemini** | ключ AI Studio (`GEMINI_API_KEY` / вставка) | `gemini://gemini-2.5-pro` |
| **OpenCode** | `~/.local/share/opencode/auth.json` | перенос ключей anthropic/openai/google + openai-совместимых (openrouter, groq, mistral, deepseek, xai, together) — по записи на провайдера |

- Claude: `Authorization: Bearer` + обязательный для OAuth beta-флаг
  `oauth-2025-04-20`; на macOS Claude Code держит токен в Keychain — файл не
  остаётся, поэтому доступна вставка токена (`claude setup-token`).
- ChatGPT: Responses API против `https://chatgpt.com/backend-api/codex`
  (заголовок `ChatGPT-Account-Id`), tool-calling и стриминг поддержаны;
  **авто-обновление** access-токена по refresh_token с перезаписью в keys.env —
  сессия не умирает с истёкшим токеном.
- Gemini: официальный OpenAI-совместимый эндпоинт; Google-аккаунт (OAuth
  gemini-cli) честно помечен как неподдерживаемый — нужен ключ AI Studio.
- Секреты — в `.sint/keys.env` (права 600); `connections.json` — только
  метаданные. «Отключить» вычищает ключи импорта; повторный импорт заменяет
  учётку, а не плодит дубликаты.
- Спека задаётся у бота / в чате / в «⚙ Настройках» — или не задаётся вовсе:
  сервер сам возьмёт первую доступную учётку.

## 🚀 Быстрый старт

```bash
cargo build --release -p sint-cli -p sint-sxp
cargo test --workspace          # 219 тестов: E2E бинарником, API, BREV-программы, память, план/субагент, кэш-контракт, авто-компакция, GUI-сервер

# Логин и статус провайдеров (ключи в .sint/keys.env, права 600)
sint login --provider openai --key sk-...
sint providers

# Мастер настройки: импорт учёток подписок (Claude/ChatGPT/OpenCode) +
# модель по умолчанию (.sint/provider.txt); --yes — подключить всё найденное
sint setup

# Агент: mock — детерминированный E2E без сети; реальная модель — замените спеку
sint exec --mock --workspace ws "создай и исполни hello.py"
sint exec --provider openai://gpt-4o-mini "напиши pytest-тесты для solve.py и прогони"
sint chat --provider local://qwen@http://127.0.0.1:8080/v1 --approve
# REPL: /providers — доступные модели и подписки · /model <спека> — смена
#       на лету (история сессии сохраняется) · /help /tools /undo /retry /compress /quit

# Сервер: инспектор + GUI-чат + API v1 + подписки
sint serve --vault demo-vault --workspace ws \
           --provider mock://demo --keys .sint/api-keys.json --addr 127.0.0.1:8787
#   workspace по умолчанию = текущий каталог: боты/чат/навыки/SXP работают
#   из коробки; чистый инспектор — sint serve --no-workspace
#   desktop-режим: GUI сам открывается в браузере; --no-open — выключить
#   GET  /api/v1/status|sessions|skills|sxp|usage|keys|provider|connections
#   POST /api/v1/chat {"task":...,"session":...,"bot":...} — NDJSON-стриминг
#   POST /api/v1/bots {"name","system","provider","max_turns","color"}
#   POST /api/v1/provider {"spec","set_keys":{NAME:value}} — модель и ключи
#        провайдера из GUI, применяются без перезапуска (.sint/keys.env, 600)
#   POST /api/v1/keys {"plan":free|pro|team} · DELETE /api/v1/keys?key=…
#   POST /api/v1/connections {service, token, account_id} — подписка вручную
#   любая openai-совместимая платформа: openai://модель@base?env=ИМЯ_КЛЮЧА
#   автомодели: GET /api/v1/models?spec=… — живые списки (кеш 5 мин),
#   GUI чат-селектор и настройки подтягивают их сами
#   POST /api/v1/connections/import {service} — импорт учётки из CLI
#   POST /api/v1/connections/refresh {id} · DELETE /api/v1/connections?id=…

# RPC для IDE/скриптов: NDJSON over stdio
echo '{"op":"chat","task":"создай hello.py"}' | sint rpc --mock --workspace ws

# Навыки: авто-поиск + авто-создание + самоулучшение
sint skills list|enable|disable|doctor|prune

# Пакеты экосистемы (навыки + контракты + SXP-серверы)
sint pkg add ./my-pack          # или git-URL

# GUI v4.5: бесконечный холст — окна/сессии/боты (панорама фоном,
# Ctrl+колесо — зум к курсору 0.15–4x, мини-карта, ⤢ показать всё)
# Ctrl+K — переключатель окон, F1 — справка по хоткеям, Enter — отправка,
# ■ — прервать стриминг, ⧉ — скопировать ответ
# ⚙ Настройки (Alt+P): провайдер, ключи, тарифы
# 🔗 Подключения (Alt+L): Claude/ChatGPT/Gemini/OpenCode — импорт/вставка/refresh
sint serve --vault demo-vault --workspace ./ws --provider mock://demo
#  → http://127.0.0.1:8787

# BREV-clause: детерминированные проверки без LLM (референс kostyk348/brev)
sint brev run examples/factorial.brev          # 6! = 720
sint brev run examples/pipeline.brev --fuel 100000

# Spec2Artifact-конвейер (без LLM): demo/run/verify/dump
sint demo --vault demo-vault
```

## ⬇ Скачать v1.5.0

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
внутри тот же локальный сервер `sint-webui` + GUI v4.4, без внешнего браузера:

| Платформа | Артефакт |
|---|---|
| **Windows** x64 | `SINT-OS_*_x64-setup.exe` (NSIS) / `SINT-OS_*_x64_en-US.msi` |
| **macOS** Apple Silicon | `SINT-OS_*_aarch64.dmg` |
| **Linux** x64 | `SINT-OS_*_amd64.deb` / `sint-os_*_amd64.AppImage` |

Desktop-бинарник принимает те же флаги, что `sint serve`:
`SINT-OS --workspace ./ws --provider mock://demo` (порт по умолчанию — первый
свободный; адрес виден в логе запуска). Браузерный вариант остаётся:
`sint serve --workspace ./ws` сам открывает GUI в браузере.

## 🏗 Архитектура (15 крейтов)

| Крейт | Слой | Содержимое |
|---|---|---|
| `sint-brev` | L4 | **два профиля**: BREV-clause (язык клауз из [kostyk348/brev](https://github.com/kostyk348/brev): арностные аргументы, пайпы, макросы, caps, fuel/depth) + BREV-data (S-выражения) + язык патчей |
| `sint-eml` | L1/L2 | .eml-ваулт, BLAKE3-цепочка, шина событий |
| `sint-contracts` | L4 | модель контрактов UGS/ACP |
| `sint-homeo` | L3 | L_t/D_t/T_t, Tabu, лестница реакций |
| `sint-slicer` | L4 | DSO-Slicer минимального контекста |
| `sint-actors` | роли | ScriptedMutator, LLM-воркер (на sint-llm), Historian |
| `sint-oracles` | проверка | Oracle Sieve: 7 ступеней в песочнице |
| `sint-engine` | L3 | EAFAR: FSM Spec2Artifact |
| `sint-llm` | агент | единый LLM API: openai/anthropic/**claude/codex/gemini**/local/mock + KeyStore |
| `sint-tools` | агент | bash/read/write/edit/glob/grep/ls/oracle/done |
| `sint-agent` | агент | цикл, сессии-транзакции, task-субагенты, approval, SXP-мост |
| **`sint-skills`** | уникально | навыки: роутер (0 ток. в idle), Factory, stats, doctor/prune |
| **`sint-sxp`** | уникально | SXP: клиент, fingerprint-кеш, ленивые схемы, реестр (+ демо-серверы) |
| `sint-webui` | L5/API | инспектор + GUI-чат + /api/v1: ключи, планы, квоты, ledger, **connections** |
| `sint-cli` | L5 | chat/exec/sessions/skills/pkg/login/providers/rpc/serve/run/demo/verify… |

## 📚 Документация

- [HARNESS.md](HARNESS.md) — цикл агента и безопасность
- [SKILLS.md](SKILLS.md) — навыки и экономика инъекций
- [SXP.md](SXP.md) — протокол внешних инструментов vs MCP
- [BREV.md](BREV.md) — сверка семантики BREV с референсом и два профиля языка
- [CHANGELOG.md](CHANGELOG.md) — вся история версий

## 📄 Лицензия

MIT. Референсы: [pi](https://github.com/earendil-works/pi) (минимализм),
[Hermes](https://github.com/NousResearch/hermes-agent) (память/сессии).

---

# 🇺🇸 English

SINT-OS is a Pi/Hermes-class agent harness **with a full ecosystem**: an agent
loop with tool-calling and sessions, a live GUI chat on an infinite canvas,
API v1 with keys and plans, extension packages, a self-improving skill system,
and SXP — its own external-tool protocol instead of MCP (zero tokens while
idle) — on top of an immutable `.eml` store (mime-os).

**What makes it different from "yet another agent":**

- **Skills with zero idle tokens** — a deterministic router picks a skill
  *before* the model call; SkillFactory turns successful tasks into new skills.
- **SXP instead of MCP** — fingerprint cache and lazy schemas: while you don't
  need a tool, it costs nothing.
- **Subscriptions as model backends** — pay for Claude Pro/Max or ChatGPT Plus
  and connect your account in one click, no manual API keys (v1.4.0).
- **Determinism** — Oracle Sieve, BREV-clause, L/D/T homeostasis and a BLAKE3
  provenance chain for every action.

## 📑 Table of contents

- [Screenshots](#-screenshots--gui-v44)
- [Feature matrix vs Pi / Hermes](#-feature-matrix-vs-pi--hermes)
- [Subscription connections](#-subscription-connections--v140)
- [Quick start](#-quick-start)
- [Download](#-download-v140)
- [Architecture](#-architecture-15-crates)
- [Docs](#-docs)
- [License](#-license)

## 🖼 Screenshots — GUI v4.5

<table>
<tr>
<td width="50%"><img src="docs/screenshots/v11-canvas-many.png" alt="Infinite canvas"/><br><sub>Infinite canvas: 8 windows, mini-map, zoom cluster</sub></td>
<td width="50%"><img src="docs/screenshots/v10-desktop.png" alt="GUI desktop"/><br><sub>Desktop: window mosaic — sessions, bot chat, bots</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/screenshots/v10-multichat.png" alt="Multi-chat cascade"/><br><sub>Multi-chat: every window has its own bot and session</sub></td>
<td width="50%"><img src="docs/screenshots/v10-chat-bot.png" alt="Bot chat"/><br><sub>Skill auto-created by SkillFactory from a successful task</sub></td>
</tr>
</table>

<details>
<summary><b>10 more screenshots</b> — zoomed canvas, bot form, JSONL sessions, BREV, CLI, API</summary>

![Canvas zoom](docs/screenshots/v11-canvas-zoomin.png)
![Canvas chat](docs/screenshots/v11-canvas-chat.png)
![Fit all](docs/screenshots/v11-canvas-fit.png)
![Bot form](docs/screenshots/v10-bot-form.png)
![Sessions](docs/screenshots/v10-sessions.png)
![Six windows](docs/screenshots/v10-six-windows.png)
![JSONL session](docs/screenshots/v10-session-view.png)
![BREV-clause](docs/screenshots/07-brev-clause.png)
![CLI agent](docs/screenshots/08-cli-agent.png)
![Ecosystem](docs/screenshots/09-ecosystem.png)

</details>

The GUI page is a single self-contained HTML (~71 KB), vanilla JS, no
frameworks: ~1.1 MB JS heap after a full dialog, a 500-node ring log buffer,
drag/pan on pointer-events with rAF batching, mini-map as one `<canvas>`, and
not a single polling loop. Canvas math: `screen = world·z + (x, y)`, coordinates
clamped to ±2^53 (i64 range).

## ⚔️ Feature matrix vs Pi / Hermes

| Capability | SINT-OS v1.4 | Pi | Hermes |
|---|---|---|---|
| Multi-provider LLM API | ✅ OpenAI/Anthropic/local/mock + keystore (`sint login`) | ✅ | ✅ |
| **Subscriptions as backends** | ✅ **unique**: Claude Pro/Max, ChatGPT Plus (Codex), Gemini, OpenCode — one-click account import | ❌ | ❌ |
| Tool-calling + streaming | ✅ (terminal, GUI, API, RPC) | ✅ | ✅ |
| REPL / headless | ✅ `chat` / `exec` (+ /undo /retry /compress /skills) | ✅ | ✅ |
| Resumable sessions | ✅ JSONL + history transactions (undo/compress) | ✅ | ✅ |
| **API + plans** | ✅ `/api/v1`: Bearer keys, free/pro/team plans, quotas, ledger | — | partial (Portal) |
| **GUI with live chat** | ✅ web inspector: canvas, streaming chat, skills, SXP, usage | ✅ TUI | ✅ TUI+desktop |
| **Extension packages** | ✅ `sint pkg add` (skills+contracts+SXP servers; local path/git) | ✅ npm/git | ✅ Skills Hub |
| **RPC / print mode** | ✅ `sint rpc` NDJSON over stdio | ✅ | ✅ gateway |
| Approval layer | ✅ `--approve` + callback/API | ✅ | ✅ |
| Subagents | ✅ `task` tool (isolated session, depth 1) | ❌ by design | ✅ |
| Memory | ✅ Historian (BM25+decay) + self-improving skills | ❌ | ✅ |
| **Skill system (auto-route + auto-create)** | ✅ **unique**: deterministic router, Factory, doctor/prune | ❌ | Skills (agentskills.io) |
| **Own protocol instead of MCP** | ✅ **unique**: SXP — fingerprint cache, lazy schemas, idle = 0 tokens | ❌ | ✅ MCP |
| Deterministic contract oracles | ✅ **unique** (Oracle Sieve) | ❌ | ❌ |
| Homeostasis (L/D/T, Tabu, escalation) | ✅ **unique** | ❌ | partial |
| BLAKE3 provenance chain | ✅ **unique** (.eml) | sessions | FTS5 |

✅ done · ❌ missing · — unknown

## 🔗 Subscription connections — v1.4.0

You pay for a subscription — and use it as a model backend. SINT-OS imports the
account from a CLI tool you already use, or accepts a pasted token. Window
**"🔗 Connections"** (Alt+L) or API `/api/v1/connections`.

| Service | Credential source | Provider spec |
|---|---|---|
| **Claude Pro/Max** | `~/.claude/.credentials.json` (`claudeAiOauth`) or a `sk-ant-oat01-…` token | `claude://claude-sonnet-4-5` |
| **ChatGPT Plus/Pro** | `~/.codex/auth.json` (`tokens.access_token/refresh_token/account_id`) | `codex://gpt-5-codex` |
| **Gemini** | AI Studio key (`GEMINI_API_KEY` / paste) | `gemini://gemini-2.5-pro` |
| **OpenCode** | `~/.local/share/opencode/auth.json` | imports anthropic/openai/google keys + OpenAI-compatible ones (openrouter, groq, mistral, deepseek, xai, together) — one record per provider |

- Claude: `Authorization: Bearer` plus the OAuth-mandatory beta flag
  `oauth-2025-04-20`; on macOS Claude Code keeps tokens in the Keychain (no
  file left behind), so pasting a token (`claude setup-token`) is the way there.
- ChatGPT: Responses API against `https://chatgpt.com/backend-api/codex`
  (with the `ChatGPT-Account-Id` header), tool-calling and streaming included;
  the access token **auto-refreshes** via refresh_token and is written back to
  keys.env — sessions don't die with an expired token.
- Gemini: the official OpenAI-compatible endpoint; a Google account (gemini-cli
  OAuth) is honestly marked unsupported — use an AI Studio key.
- Secrets live in `.sint/keys.env` (mode 600); `connections.json` holds
  metadata only. "Disconnect" removes the keys the import wrote; re-importing
  replaces the account instead of creating duplicates.
- Set the spec on a bot / in chat / in "⚙ Settings" — or set nothing: the
  server picks the first available account.

## 🚀 Quick start

```bash
cargo build --release -p sint-cli -p sint-sxp
cargo test --workspace          # 219 tests: binary E2E, API, BREV programs, memory, plan/subagent, cache contract, auto-compaction, GUI server

sint login --provider openai --key sk-...
sint providers

# Setup wizard: import subscription accounts (Claude/ChatGPT/OpenCode) +
# default model (.sint/provider.txt); --yes connects everything found
sint setup

# Agent: mock is a deterministic E2E with no network; real model — change the spec
sint exec --mock --workspace ws "create and run hello.py"
sint exec --provider openai://gpt-4o-mini "write pytest tests for solve.py and run them"
sint chat --provider local://qwen@http://127.0.0.1:8080/v1 --approve
# REPL: /providers — available models and subscriptions · /model <spec> — hot
#       switch (session history preserved) · /help /tools /undo /retry /compress /quit

# Server: inspector + GUI chat + API v1 + subscriptions
sint serve --vault demo-vault --workspace ws \
           --provider mock://demo --keys .sint/api-keys.json --addr 127.0.0.1:8787
#   workspace defaults to the current dir: bots/chat/skills/SXP work out of
#   the box; pure inspector — sint serve --no-workspace
#   desktop mode: the GUI opens in your browser automatically; --no-open opts out
#   GET  /api/v1/status|sessions|skills|sxp|usage|keys|provider|connections
#   POST /api/v1/chat {"task":...,"session":...,"bot":...} — NDJSON streaming
#   POST /api/v1/bots {"name","system","provider","max_turns","color"}
#   POST /api/v1/provider {"spec","set_keys":{NAME:value}} — model and keys
#        from the GUI, applied without a restart (.sint/keys.env, mode 600)
#   POST /api/v1/keys {"plan":free|pro|team} · DELETE /api/v1/keys?key=…
#   POST /api/v1/connections {service, token, account_id} — manual subscription
#   any OpenAI-compatible platform: openai://model@base?env=KEY_ENV_NAME
#   auto-models: GET /api/v1/models?spec=… — live lists (5 min cache),
#   GUI chat selector and settings pull them automatically
#   POST /api/v1/connections/import {service} — import from a CLI account
#   POST /api/v1/connections/refresh {id} · DELETE /api/v1/connections?id=…

# RPC for IDEs/scripts: NDJSON over stdio
echo '{"op":"chat","task":"create hello.py"}' | sint rpc --mock --workspace ws

# Skills: auto-routing + auto-creation + self-improvement
sint skills list|enable|disable|doctor|prune

# Ecosystem packages (skills + contracts + SXP servers)
sint pkg add ./my-pack          # or a git URL

# GUI v4.5: infinite canvas — windows/sessions/bots (panorama behind,
# Ctrl+wheel — zoom to cursor 0.15–4x, mini-map, ⤢ fit all)
# Ctrl+K — window switcher, F1 — hotkey help, Enter — send,
# ■ — stop streaming, ⧉ — copy reply
# ⚙ Settings (Alt+P): provider, keys, plans
# 🔗 Connections (Alt+L): Claude/ChatGPT/Gemini/OpenCode — import/paste/refresh
sint serve --vault demo-vault --workspace ./ws --provider mock://demo
#  → http://127.0.0.1:8787

# BREV-clause: deterministic checks without an LLM (reference kostyk348/brev)
sint brev run examples/factorial.brev          # 6! = 720
sint brev run examples/pipeline.brev --fuel 100000

# Spec2Artifact pipeline (no LLM): demo/run/verify/dump
sint demo --vault demo-vault
```

## ⬇ Download v1.5.0

Ready-made binaries are in [**Releases**](https://github.com/kostyk348/sint-os/releases/latest):
every `v*` tag is built by GitHub Actions (release profile, thin LTO) on four runners.

| Platform | Archive |
|---|---|
| **Windows** x64 | `sint-v*-x86_64-pc-windows-msvc.zip` |
| **Linux** x64 | `sint-v*-x86_64-unknown-linux-gnu.tar.gz` |
| **Linux** arm64 | `sint-v*-aarch64-unknown-linux-gnu.tar.gz` |
| **macOS** Apple Silicon | `sint-v*-aarch64-apple-darwin.zip` (Intel — build from source) |

The archive contains: `sint` (CLI + GUI server), `sxp-demo` (demo SXP
servers), a README; a `.sha256` file sits next to it. Cross-platform builds
are verified by CI (`build-smoke`: Windows/Linux/macOS) on every push.

### 🖥 Desktop app (Tauri)

The same tag ships native apps with an icon and a window — the same local
`sint-webui` server + GUI v4.4 inside, no external browser:

| Platform | Artifact |
|---|---|
| **Windows** x64 | `SINT-OS_*_x64-setup.exe` (NSIS) / `SINT-OS_*_x64_en-US.msi` |
| **macOS** Apple Silicon | `SINT-OS_*_aarch64.dmg` |
| **Linux** x64 | `SINT-OS_*_amd64.deb` / `sint-os_*_amd64.AppImage` |

The desktop binary takes the same flags as `sint serve`:
`SINT-OS --workspace ./ws --provider mock://demo` (the default port is the
first free one; the address is printed at startup). The browser variant
remains: `sint serve --workspace ./ws` opens the GUI in a browser itself.

## 🏗 Architecture (15 crates)

| Crate | Layer | Contents |
|---|---|---|
| `sint-brev` | L4 | **two profiles**: BREV-clause (clause language from [kostyk348/brev](https://github.com/kostyk348/brev): arnostic args, pipes, macros, caps, fuel/depth) + BREV-data (S-expressions) + patch language |
| `sint-eml` | L1/L2 | .eml vault, BLAKE3 chain, event bus |
| `sint-contracts` | L4 | UGS/ACP contract model |
| `sint-homeo` | L3 | L_t/D_t/T_t, Tabu, reaction ladder |
| `sint-slicer` | L4 | DSO-Slicer of minimal context |
| `sint-actors` | roles | ScriptedMutator, LLM worker (on sint-llm), Historian |
| `sint-oracles` | checking | Oracle Sieve: 7 stages in a sandbox |
| `sint-engine` | L3 | EAFAR: Spec2Artifact FSM |
| `sint-llm` | agent | unified LLM API: openai/anthropic/**claude/codex/gemini**/local/mock + KeyStore |
| `sint-tools` | agent | bash/read/write/edit/glob/grep/ls/oracle/done |
| `sint-agent` | agent | loop, session transactions, task subagents, approval, SXP bridge |
| **`sint-skills`** | unique | skills: router (0 tokens idle), Factory, stats, doctor/prune |
| **`sint-sxp`** | unique | SXP: client, fingerprint cache, lazy schemas, registry (+ demo servers) |
| `sint-webui` | L5/API | inspector + GUI chat + /api/v1: keys, plans, quotas, ledger, **connections** |
| `sint-cli` | L5 | chat/exec/sessions/skills/pkg/login/providers/rpc/serve/run/demo/verify… |

## 📚 Docs

- [HARNESS.md](HARNESS.md) — the agent loop and safety
- [SKILLS.md](SKILLS.md) — skills and injection economics
- [SXP.md](SXP.md) — external-tool protocol vs MCP
- [BREV.md](BREV.md) — BREV semantics vs the reference, two language profiles
- [CHANGELOG.md](CHANGELOG.md) — the full version history

## 📄 License

MIT. References: [pi](https://github.com/earendil-works/pi) (minimalism),
[Hermes](https://github.com/NousResearch/hermes-agent) (memory/sessions).
