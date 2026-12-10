#!/usr/bin/env python3
"""v1.5.9: просмотр навыков (дизайн-мод), resume грузит историю чата, QoL-пак.

1. GET /skills/get?name= — полный навык с instructions (SKILL.md).
2. Клик по навыку в окне «Навыки» → окно просмотра: метаданные + рендер
   рецепта мини-markdown (как в чате), типографика читаемого документа.
3. «Продолжить» сессии: события JSONL восстанавливаются в чат (юзер/бот
   пузыри, тулы, итог, ходы/токены в футере).
4. QoL: двойной клик по evline — копировать строку; таймстемп у сообщений
   чата; черновик ввода сохраняется в localStorage; двойной клик по сессии
   — продолжить; справка дополнена.
"""
import sys
FAILED = []

def patch(path, old, new, label, count=1):
    s = open(path, encoding='utf-8').read()
    n = s.count(old)
    if n != count:
        FAILED.append(f"{label}: count={n}")
        return
    open(path, 'w', encoding='utf-8').write(s.replace(old, new, count))
    print(f"  ok: {label}")

API = 'crates/sint-webui/src/api.rs'

# ── 1. GET /skills/get ──────────────────────────────────────────────────
patch(API, '''                None => Some(ok(json!({"matched": false, "injected_tokens": 0}))),
            }
        }''',
'''                None => Some(ok(json!({"matched": false, "injected_tokens": 0}))),
            }
        }
        ("GET", "/skills/get") => {
            // Полный навык для просмотра в GUI: метаданные + instructions —
            // компактный рецепт (SKILL.md), инъектируемый в контекст агента.
            let name = query_param("name").unwrap_or_default();
            let dir = skills_dir(ctx);
            let _ = sint_skills::ensure_defaults(&dir);
            let (skills, _) = skills_load(&dir);
            match skills.into_iter().find(|s| s.name == name) {
                Some(s) => Some(ok(json!({
                    "name": s.name, "description": s.description,
                    "triggers": s.triggers, "tags": s.tags,
                    "tools": s.tools, "version": s.version,
                    "enabled": s.enabled,
                    "uses": s.stats.uses, "ok": s.stats.ok, "fail": s.stats.fail,
                    "instructions": s.instructions,
                }))),
                None => Some(err(404, "навык не найден")),
            }
        }''', 'api: GET /skills/get')

patch(API, '''    #[test]
    fn keys_create_list_revoke_plan() {''',
'''    #[test]
    fn skills_get_returns_full_skill() {
        let ws = tmp_ws();
        let ctx = ServeCtx {
            vault: ws.join("vault"),
            sessions: ws.join(".sint").join("sessions"),
            workspace: Some(ws.clone()),
            ..Default::default()
        };
        let (st, v) = call(&ctx, "GET", "/skills", json!({}));
        assert_eq!(st, 200, "список навыков: {}", v);
        let name = v["skills"][0]["name"].as_str().unwrap().to_string();
        let (st, v) = call(&ctx, "GET", &format!("/skills/get?name={name}"), json!({}));
        assert_eq!(st, 200, "skills/get: {}", v);
        assert_eq!(v["name"], json!(name));
        assert!(
            !v["instructions"].as_str().unwrap_or_default().is_empty(),
            "инструкции навыка не пустые"
        );
        let (st, _) = call(&ctx, "GET", "/skills/get?name=no-such-skill", json!({}));
        assert_eq!(st, 404, "несуществующий навык — 404");
    }

    #[test]
    fn keys_create_list_revoke_plan() {''', 'api: тест skills/get')

# ── 2. index.html ───────────────────────────────────────────────────────
H = 'crates/sint-webui/src/index.html'

# 2a. Просмотр навыка: функция + клик по строке.
patch(H, '''/* ═══════════════ SXP ═══════════════ */
function openSxpWindow() {''',
'''/* просмотр навыка («дизайн-мод»): метаданные + рецепт SKILL.md, рендер
   тем же мини-markdown, что и ответы агента */
async function openSkillView(name) {
  let s;
  try { s = await API.get('/api/v1/skills/get?name=' + encodeURIComponent(name)); }
  catch (e) { toast(e.message, 'err'); return; }
  createWindow({
    id: 'skill-view', title: 'Навык · ' + s.name, sub: 'SKILL.md · рецепт инъекции', w: 660, h: 560,
    html: `<div class="pane"><div class="pane-scroll"><div class="md-doc" data-region="doc"></div></div></div>`,
  });
  const doc = $('[data-region=doc]');
  if (!doc) return;
  const meta = el('div', 'skill-meta');
  meta.innerHTML = `<span class="badge ${s.enabled ? 'ok' : ''}">${s.enabled ? 'вкл' : 'выкл'}</span>
    <span class="badge">v${s.version}</span>
    <span class="badge">${s.uses || 0} запусков · ${s.ok || 0}✓ / ${s.fail || 0}✗</span>
    ${(s.tools || []).length ? '<span class="badge">инструменты: ' + esc(s.tools.join(', ')) + '</span>' : ''}
    ${(s.triggers || []).length ? '<div class="hint" style="flex-basis:100%">триггеры: ' + esc(s.triggers.join(' · ')) + '</div>' : ''}
    ${s.description ? '<div class="hint" style="flex-basis:100%">' + esc(s.description) + '</div>' : ''}`;
  const body = el('div');
  body.innerHTML = s.instructions && s.instructions.trim()
    ? mdToHtml(s.instructions)
    : '<div class="hint">Навык без рецепта (instructions пуст).</div>';
  doc.append(meta, body);
}

/* ═══════════════ SXP ═══════════════ */
function openSxpWindow() {''', 'ui: openSkillView')

patch(H, '''    skills.forEach(s => {
      const tr = el('tr');
      tr.innerHTML = `<td><b>${esc(s.name)}</b><div class="dim" style="font-size:11px">${esc(s.description || '')}</div></td>''',
'''    skills.forEach(s => {
      const tr = el('tr', 'rowbtn');
      tr.title = 'клик — просмотр навыка';
      tr.addEventListener('click', () => openSkillView(s.name));
      tr.innerHTML = `<td><b>${esc(s.name)}</b><div class="dim" style="font-size:11px">${esc(s.description || '')}</div></td>''',
'ui: клик по строке навыка')

patch(H, '''      $('input', tr).addEventListener('change', async e => {
        try {
          await API.post('/api/v1/skills', { name: s.name, enabled: e.target.checked });
          toast(s.name + (e.target.checked ? ' включён' : ' выключен'), 'ok');
        } catch (err) { toast(err.message, 'err'); }
      });''',
'''      // тумблер не должен триггерить открытие просмотра
      $('input', tr).addEventListener('click', e => e.stopPropagation());
      $('input', tr).parentElement.addEventListener('click', e => e.stopPropagation());
      $('input', tr).addEventListener('change', async e => {
        try {
          await API.post('/api/v1/skills', { name: s.name, enabled: e.target.checked });
          toast(s.name + (e.target.checked ? ' включён' : ' выключен'), 'ok');
        } catch (err) { toast(err.message, 'err'); }
      });''', 'ui: тумблер без открытия')

# 2b. Восстановление истории при resume.
patch(H, '''/* ═══════════════ Боты ═══════════════ */''',
'''/* восстановление истории сессии в чат (resume): события JSONL → лог.
   Пузыри юзера/бота рендерятся мини-markdown, тулы — компактные строки,
   итог ставит ходы/токены в футер */
async function loadHistory(w, sessionId) {
  let evs;
  try { ({ events: evs } = await API.get('/api/v1/sessions/get?id=' + encodeURIComponent(sessionId))); }
  catch (e) { return; }
  const cap = 400;
  const rest = evs.length > cap ? evs.slice(-cap) : evs;
  const log = $('.chat-log', w.el);
  log.innerHTML = '';
  let shown = 0;
  for (const v of rest) {
    if (v.t === 'msg' && v.message) {
      const role = v.message.role, c = v.message.content || '';
      if (role === 'user' && c.trim()) { chatMsg(w, 'user', c); shown++; }
      else if (role === 'assistant' && c.trim()) {
        const m = chatMsg(w, 'assistant', c);
        m.classList.add('md');
        m.innerHTML = mdToHtml(c);
        shown++;
      } else if (role === 'tool') {
        chatEvline(w, 'tool', 'tool', (v.message.name || '') + ' → ' + String(c).slice(0, 200));
      }
    } else if (v.t === 'skill') {
      chatEvline(w, 'навык', 'skill', v.name + ' (инъекция ' + (v.injected_tokens || 0) + ' ток.)');
    } else if (v.t === 'final') {
      const foot = q => $('[data-f="' + q + '"]', w.el);
      foot('turns').textContent = 'ходы: ' + (v.turns || 0);
      foot('tokens').textContent = 'токены: ' + fmtTok(v.tokens || 0) + (v.done ? '' : ' · не завершена');
      chatEvline(w, 'итог', v.done ? 'skill' : 'err',
        'восстановлено: done=' + v.done + ' · ' + (v.turns || 0) + ' ходов');
      shown++;
    }
  }
  if (shown) chatAppendLog(w, el('div', 'hint', '— история сессии восстановлена (' + shown + ' сообщ.) —'));
  else log.innerHTML = '<div class="empty">Задача агенту — внизу. Стриминг: ходы, инструменты, навыки.</div>';
  log.scrollTop = log.scrollHeight;
}

/* ═══════════════ Боты ═══════════════ */''', 'ui: loadHistory')

patch(H, '''      if (opts.session) { w.el.dataset.session = opts.session; $('.sub', w.el).textContent = 'сессия ' + opts.session; }
      if (opts.autosend) ta.value = opts.autosend;
      if (opts.autosend) sendChat(w);''',
'''      if (opts.session) { w.el.dataset.session = opts.session; $('.sub', w.el).textContent = 'сессия ' + opts.session; }
      // черновик ввода живёт между окнами и перезагрузками
      try { ta.value = localStorage.getItem('sint-draft') || ''; } catch {}
      grow();
      (async () => {
        // resume: сначала рисуем историю, потом автозапуск задачи
        if (opts.session) await loadHistory(w, opts.session);
        if (opts.autosend) sendChat(w);
      })();''', 'ui: resume + черновик')

patch(H, '''      ta.addEventListener('input', grow);''',
'''      ta.addEventListener('input', () => {
        grow();
        try { localStorage.setItem('sint-draft', ta.value); } catch {}
      });''', 'ui: черновик сохранение')

patch(H, '''  ta.value = '';
  ta.style.height = '';''',
'''  ta.value = '';
  ta.style.height = '';
  try { localStorage.setItem('sint-draft', ''); } catch {}''', 'ui: черновик очистка')

# 2c. QoL: копирование evline по двойному клику + таймстемп сообщений.
patch(H, '''function chatEvline(w, tag, cls, text) {
  const n = el('div', 'evline');
  const t = el('span', 'tag ' + (cls || ''), tag);
  const b = el('span', 'body');
  const pre = el('pre', null, text);
  b.appendChild(pre);
  n.append(t, b);
  chatAppendLog(w, n);
  return pre;
}''',
'''function chatEvline(w, tag, cls, text) {
  const n = el('div', 'evline');
  const t = el('span', 'tag ' + (cls || ''), tag);
  const b = el('span', 'body');
  const pre = el('pre', null, text);
  b.appendChild(pre);
  n.append(t, b);
  // QoL: двойной клик — вся строка в буфер (выделение текста не мешает)
  n.title = 'двойной клик — скопировать строку';
  n.addEventListener('dblclick', () => {
    const s = pre.textContent;
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(s).then(() => toast('Скопировано', 'ok')).catch(() => {});
    } else {
      const r = document.createRange();
      r.selectNodeContents(pre);
      const sel = getSelection();
      sel.removeAllRanges(); sel.addRange(r);
      document.execCommand('copy');
      sel.removeAllRanges();
      toast('Скопировано', 'ok');
    }
  });
  chatAppendLog(w, n);
  return pre;
}''', 'ui: копирование evline')

patch(H, '''function chatMsg(w, kind, text) {
  const n = el('div', 'msg ' + kind, text);
  chatAppendLog(w, n);
  return n;
}''',
'''function chatMsg(w, kind, text) {
  const n = el('div', 'msg ' + kind, text);
  n.title = new Date().toLocaleTimeString();
  chatAppendLog(w, n);
  return n;
}''', 'ui: таймстемп сообщений')

# 2d. Сессии: двойной клик — продолжить.
patch(H, '''    sessions.forEach(s => {
      const tr = el('tr');
      tr.innerHTML = `
        <td class="mono">${esc(s.id)}</td>''',
'''    sessions.forEach(s => {
      const tr = el('tr', 'rowbtn');
      tr.title = 'двойной клик — продолжить сессию';
      tr.addEventListener('dblclick', () => openChat({ session: s.id }));
      tr.innerHTML = `
        <td class="mono">${esc(s.id)}</td>''', 'ui: dblclick сессии')

# 2e. Справка: новые подсказки.
patch(H, '''  ['Enter · Shift+Enter', 'в чате: отправить · перенос строки'],
  ['■ в чате', 'прервать стриминг'],''',
'''  ['Enter · Shift+Enter', 'в чате: отправить · перенос строки'],
  ['■ в чате', 'прервать стриминг (агент останавливается на сервере)'],
  ['клик по навыку', 'просмотр SKILL.md (дизайн-мод)'],
  ['двойной клик evline', 'скопировать строку лога чата'],
  ['двойной клик сессии', 'продолжить сессию (история грузится в чат)'],''',
'ui: справка')

# 2f. CSS: md-doc типографика + skill-meta.
patch(H, '''.chip-x:hover { border-color: var(--accent); color: var(--accent); }''',
'''.chip-x:hover { border-color: var(--accent); color: var(--accent); }
/* дизайн-мод: чтение SKILL.md */
.md-doc { max-width: 74ch; margin: 0 auto; line-height: 1.55; font-size: 13px; }
.md-doc p { margin: 6px 0; }
.md-doc ul, .md-doc ol { margin: 6px 0; padding-left: 20px; }
.md-doc h2, .md-doc h3, .md-doc h4, .md-doc h5 { margin: 12px 0 4px; font-size: 14px; border-bottom: 1px solid var(--border); padding-bottom: 3px; }
.md-doc code { background: rgba(127,127,127,.18); border-radius: 4px; padding: 1px 4px; font-size: .92em; }
.md-doc .md-code { background: rgba(0,0,0,.35); border-radius: 6px; padding: 8px 10px; overflow-x: auto; font-size: 12px; margin: 8px 0; white-space: pre; }
.md-doc .md-lang { display: block; color: var(--dim); font-size: 10px; margin-bottom: 4px; }
.md-doc a { color: var(--accent); }
.skill-meta { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-bottom: 12px; }''',
'ui: CSS md-doc')

# ── 3. версия + changelog + README ─────────────────────────────────────
patch('Cargo.toml', 'version = "1.5.8"', 'version = "1.5.9"', 'Cargo.toml')
patch('src-tauri/Cargo.toml', 'version = "1.5.8"', 'version = "1.5.9"', 'tauri Cargo.toml')
patch('src-tauri/tauri.conf.json', '"version": "1.5.8"', '"version": "1.5.9"', 'tauri.conf.json')
s = open('src-tauri/Cargo.lock', encoding='utf-8').read()
old = 'name = "sint-desktop"\\nversion = "1.5.8"'
if old in s:
    open('src-tauri/Cargo.lock', 'w', encoding='utf-8').write(
        s.replace(old, 'name = "sint-desktop"\\nversion = "1.5.9"'))
    print('  ok: desktop lock')

p = 'CHANGELOG.md'
s = open(p, encoding='utf-8').read()
old = '''Формат — Keep a Changelog, версии — semver.

## [1.5.8] — 2026-12-10'''
new = '''Формат — Keep a Changelog, версии — semver.

## [1.5.9] — 2026-12-10

### Навыки — просмотр (аналог дизайн-мода)
- **GET /skills/get?name=** — полный навык: метаданные + instructions
  (SKILL.md, компактный рецепт, инъектируемый в контекст агента).
- Клик по навыку в окне «Навыки» открывает окно просмотра: бейджи
  (вкл/выкл, версия, запуски ✓/✗, инструменты), триггеры и описание,
  ниже — рецепт, отрендеренный тем же мини-markdown, что и ответы
  агента: заголовки, списки, код-блоки. Тумблер вкл/выкл не открывает
  просмотр.

### Чат — resume грузит историю
- «Продолжить» сессии больше не открывает пустой чат: события JSONL
  восстанавливаются в лог — пузыри юзера и бота (с markdown), тулы и
  навыки компактными строками, итог ставит ходы/токены в футер.
  Последние 400 событий, метка «история сессии восстановлена».

### QoL
- Двойной клик по строке лога чата (tool/ok/err) — копирование строки.
- Черновик ввода чата сохраняется в localStorage (переживает закрытие
  окна и перезагрузку), очищается при отправке.
- Двойной клик по сессии в таблице — продолжить.
- Таймстемп сообщения чата в подсказке при наведении.
- Справка (F1) дополнена новыми жестами.

## [1.5.8] — 2026-12-10'''
assert s.count(old) == 1
open(p, 'w', encoding='utf-8').write(s.replace(old, new))
print('  ok: changelog')

s = open('README.md', encoding='utf-8').read()
s = s.replace('tests-193_passing', 'tests-194_passing')
s = s.replace('# 193 теста: E2E бинарником', '# 194 теста: E2E бинарником')
s = s.replace('# 193 tests: binary E2E', '# 194 tests: binary E2E')
open('README.md', 'w', encoding='utf-8').write(s)
print('  ok: README 194')

print('FAILED:', FAILED if FAILED else 'v1.5.9 лег')
sys.exit(1 if FAILED else 0)
