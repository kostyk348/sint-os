# Changelog

Все заметные изменения SINT-OS документируются в этом файле.
Формат — Keep a Changelog, версии — semver.

## [1.0.0] — 2026-12-08

### Добавлено — GUI v4: оконный рабочий стол (уровень Hermes)
- **Оконная система**: плавающие окна с перетаскиванием, изменением размера с
  6 сторон, максимизацией (двойной клик по заголовку), сворачиванием в док,
  z-порядком; **док снизу** со списком окон; раскладка сохраняется в
  localStorage (debounce 400 мс); «▦ каскад» и «▦▦ мозаика» одним кликом.
- **Мульти-чат**: сколько угодно окон чата, каждое привязано к своему боту
  и/или сессии; NDJSON-стриминг, события ходов/инструментов/навыков,
  счётчики токенов в футере окна.
- **Сессии**: таблица (id, ходы, сообщения, токены, провайдер, статус),
  «Продолжить» (resume в новом окне чата), «Смотреть» (read-only события),
  «Удалить»; path-traversal-защита.
- **Боты**: карточки профилей (роль/провайдер/навыки/лимиты/цвет), CRUD-форма
  со свотчами цвета и чек-листом навыков; «Чат» открывает окно с ботом;
  засев трёх дефолтов (Разработчик/Ревизор/Исследователь) при первом запуске.
- **Дизайн-система**: токены CSS-переменных, тёмная/светлая темы через
  `prefers-color-scheme`, системные шрифты, моноширинные логи, тосты,
  «сниженная анимация» через `prefers-reduced-motion`.
- **Память**: ванильный JS без фреймворков (страница ~62 КБ), лог чата —
  кольцевой буфер на 500 узлов (O(1) на стрим), drag на pointer-events с
  rAF-батчингом, ни одного polling-цикла; данные обновляются по действию.

### Добавлено — API v1 (v1.0.0)
- `GET/POST/DELETE /api/v1/bots` — CRUD профилей в `.sint/bots.json`;
  `POST /api/v1/chat` принимает `bot` (системный промпт, провайдер-override,
  allowlist навыков, max_turns, бюджет) — несуществующий бот → 404;
  в финальном событии — `bot` и `budget_hit`.
- `DELETE /api/v1/sessions?id=…` (с защитой от traversal),
  `GET /api/v1/sessions/get?id=…`; percent-decode query-параметров.
- `GET /api/v1/status` — `version` и число ботов.
- CLI: `sint bots list/add/rm`.

### Изменено
- версии всех крейтов → 1.0.0; serve приветствует «GUI v4: окна/сессии/боты».

## [0.3.0] — 2026-12-08

### Добавлено — экосистема
- **Пакеты**: `sint pkg add <путь|git-url>` / `sint pkg list` — установливаемые
  наборы навыков + контрактов + SXP-серверов (манифест `manifest.brev`).
- **API v1**: `/api/v1/{status,chat,sessions,skills,skills/router,sxp,usage,keys}`;
  чат — NDJSON-стриминг событий; Bearer-ключи с тарифами free/pro/team
  (лимиты токенов), журнал расхода `usage.jsonl`; ключи создаются
  `ApiKeys::create` (CLI: `.sint/api-keys.json`).
- **GUI v3**: живой чат со стримингом в веб-инспекторе, панели навыков
  (с проверкой роутера «фраза → сколько токенов инъекции»), SXP-серверов
  и расхода.
- **RPC**: `sint rpc` — NDJSON over stdio (ops: chat/sessions/skills) для
  IDE/скриптов.
- **Логин провайдеров**: `sint login --provider openai|anthropic|local`,
  ключи в `.sint/keys.env` (chmod 600); `sint providers` — статус.
- **CLI-команды навыков**: `sint skills list|enable|disable|doctor|prune`.

### Добавлено — агентный слой
- **Навыки** (`sint-skills`): детерминированный роутер (0 токенов в idle),
  инъекция компактного рецепта при совпадении триггеров, whitelist
  инструментов (`done` всегда разрешён), SkillFactory — **авто-создание**
  навыка из успешной задачи, статистика/самоулучшение (Лапласова оценка,
  версия растёт от успехов), `doctor`/`prune`.
- **SXP** (`sint-sxp`): свой протокол внешних инструментов вместо MCP —
  NDJSON over stdio, fingerprint-кеш манифестов (blake3), ленивые схемы
  (только задействованные), реестр `servers.json`; демо-серверы `sxp-demo`
  и `sxp-mini`. Idle = 0 токенов.
- **Субагенты**: tool `task` — изолированная сессия, глубина 1, без
  вложенных task.
- **Approval-слой**: `sint chat --approve` — подтверждение изменяющих
  инструментов (bash/write/edit/sxp_*); в API — событие `approval`.
- **Транзакции истории**: checkpoint перед задачей, `/undo` (откат),
  `/retry` (повтор последней задачи), `/compress` (LLM-сводка с
  детерминированным фолбэком) — всё фиксируется в JSONL и применяется на
  resume.
- **KeyStore** в `sint-llm`: ключи провайдеров из окружения и
  `.sint/keys.env`.

### Исправлено
- whitelist навыка не блокировал `done`;
- `checkpoint == 0` на пустой истории считался «нет checkpoint» — переведён
  на `Option<usize>`;
- resume применяет `undo`/`compress` события в порядке следования;
- событие `compress` использует `to: 0` (полная замена истории сводкой);
- NDJSON-стриминг чата: убран chunked-заголовок без фрейминга.

### BREV — сверка семантики (breaking по описанию, не по данным)
- В v0.2 «BREV» ошибочно описывался как S-выражения. По референсу
  [kostyk348/brev](https://github.com/kostyk348/brev) BREV — язык клауз.
  В v0.3 реализован **BREV-clause**: грамматика SYNTAX.md, правила R1–R8,
  budgets (`--fuel`/`--max-depth` → E-FUEL/E-DEPTH), caps (`caps(:fs :proc)`
  → E-CAP, не ловится try/attempt), пайпы (значение последним), `_`-плейсхолдер,
  макросы (формы, невзятая ветка не вычисляется), записи, словари,
  `try/attempt`. CLI: `sint brev run/check`. S-формат переименован в
  **BREV-data** (манифесты). См. BREV.md.

### Тесты
- 150 тестов в 35 сборках по всему воркспейсу: парсеры, оракулы, гомеостаз,
  EAFAR, агент (навыки/task/approval/undo/compress/SXP-мост), API
  (auth/квоты/ledger/чат по HTTP), BREV-clause E2E, примеры из `examples/`.

## [0.2.0] — 2026-12-08

### Добавлено — агентный слой
- `sint-llm`: единый LLM API (OpenAI/Anthropic/local/mock), tool-calling,
  стриминг, `MockProvider` (сценарные E2E без сети).
- `sint-tools`: 10 инструментов в песочнице workspace (bash/read/write/edit/
  glob/grep/ls/oracle/done), тайм-ауты, усечение вывода.
- `sint-agent`: цикл, JSONL-сессии с resume, зеркало в .eml, финальный Oracle
  по контракту; CLI `chat` (REPL) и `exec` (headless); `sint serve` —
  read-only инспектор.
- интеграция контрактов: oracle-вызовы, Sieve-проверка, .eml-зеркало.

## [0.1.0] — 2026-12-08

### Добавлено — Spec2Artifact-ядро
- `sint-brev`: парсер/принтер BREV-data + язык патчей (7 операций, rollback).
- `sint-contracts`: модель UGS/ACP-контрактов.
- `sint-homeo`: гомеостаз L_t/D_t/T_t, Tabu-страж, лестница реакций.
- `sint-oracles`: Oracle Sieve — 7 детерминированных ступеней в песочнице.
- `sint-slicer`: DSO-Slicer минимального контекста.
- `sint-actors`: роли (ScriptedMutator, LLM-воркер, Historian BM25+decay).
- `sint-engine`: FSM Spec2Artifact (EAFAR-цикл).
- `sint-eml`: .eml-ваулт с BLAKE3-цепочкой провенанса.
- `sint-cli`: `demo/run/verify/dump/status`, `sint-webui`: инспектор.
