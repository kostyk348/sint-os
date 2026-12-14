#!/usr/bin/env python3
"""E2E SINT-OS v1.5.9: против живых серверов (serve на :8938, :8939).
Запуск: python3 scripts/e2e_full.py  → отчёт в download/e2e_report_v159.md
"""
import glob
import json, os, shutil, signal, subprocess, sys, time, urllib.request

BASE = '/tmp/sint-e2e-159'
BIN = './target/release/sint'
R = []
FAILED = []

def check(name, cond, info=''):
    R.append(('✅ PASS' if cond else '❌ FAIL', name, str(info)[:160]))
    if not cond:
        FAILED.append(name)

def req(base, method, path, body=None, timeout=60, key=None):
    data = json.dumps(body).encode() if body is not None else None
    h = {'Content-Type': 'application/json'}
    if key:
        h['Authorization'] = 'Bearer ' + key
    r = urllib.request.Request(base + path, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()

def wait_up(base, tries=60):
    for _ in range(tries):
        try:
            st, b = req(base, 'GET', '/api/v1/status', timeout=2)
            if st == 200:
                return b
        except Exception:
            pass
        time.sleep(0.5)
    return None

def start(ws, addr, provider, extra=None):
    shutil.rmtree(ws, ignore_errors=True)
    os.makedirs(ws, exist_ok=True)
    env = dict(os.environ, HOME=ws)
    p = subprocess.Popen([BIN, 'serve', '--workspace', ws, '--addr', addr,
                          '--no-open'] + (['--provider', provider] if provider else []) + (extra or []),
                         env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                         preexec_fn=os.setsid)
    return p

def stream_chat(base, body, timeout=60):
    """POST /chat — собирает NDJSON-строку целиком."""
    data = json.dumps(body).encode()
    r = urllib.request.Request(base + '/api/v1/chat', data=data, method=method_post(),
                               headers={'Content-Type': 'application/json'})
    out = []
    with urllib.request.urlopen(r, timeout=timeout) as resp:
        for line in resp:
            line = line.strip()
            if line:
                try:
                    out.append(json.loads(line))
                except Exception:
                    pass
    return out

def method_post():
    return 'POST'

# ━━ сервер A: с провайдером ━━
WSA = BASE + '/a'
pa = start(WSA, '127.0.0.1:8938', 'mock://demo')
ba = 'http://127.0.0.1:8938'
sa = wait_up(ba)
check('S1: serve поднялся, версия 1.11.0', sa is not None and '1.11.0' in sa, sa)

# ━━ сервер B: без провайдера (гейт чата) ━━
WSB = BASE + '/b'
pb = start(WSB, '127.0.0.1:8939', None)
bb = 'http://127.0.0.1:8939'
sb = wait_up(bb)
check('S2: второй сервер поднялся', sb is not None, sb)

# ━━ статика ━━
st, b = req(ba, 'GET', '/')
check('S3: GET / — GUI html', st == 200 and '<html' in b.lower(), b[:60])
st, b = req(ba, 'GET', '/api/v1/skills')
check('S4: список навыков + source', st == 200 and b.count('"name"') >= 1 and '"source"' in b, b[:120])

# ━━ навыки: пересмотр/удаление/doctor (v1.7.0) ━━
sk_dir = os.path.join(WSA, '.sint', 'skills', 'e2e-tmp')
os.makedirs(sk_dir, exist_ok=True)
open(os.path.join(sk_dir, 'skill.brev'), 'w', encoding='utf-8').write(
    '(skill (name "e2e-tmp") (desc "временный") (trigger "эхе-теге") (tools) '
    '(instructions "Когда применять: тест E2E.\\nПроцедура:\\n1. шаг первый тестовый.\\n2. шаг второй тестовый.\\nПроверка: ок.") '
    '(source "авто") (version 1) (enabled true) (stats (uses 0) (ok 0) (fail 0) (tokens 0)))\n')
st, b = req(ba, 'POST', '/api/v1/skills', {
    'name': 'e2e-tmp',
    'description': 'обновлено из E2E',
    'triggers': ['эхе-теге', 'тест-триггер'],
    'instructions': 'Когда применять: тест E2E.\nПроцедура:\n1. обновлённый шаг.\n2. ещё шаг для длины.\nПроверка: version bumped.'})
check('S4b: обновление навыка (version+1)', st == 200 and '"version":2' in b, b[:120])
st, b = req(ba, 'GET', '/api/v1/skills/doctor')
check('S4c: doctor (issues+lint)', st == 200 and '"issues"' in b and '"lint"' in b, b[:120])
st, b = req(ba, 'DELETE', '/api/v1/skills?name=e2e-tmp')
check('S4d: удаление навыка', st == 200 and '"deleted"' in b, b[:120])
st, b = req(ba, 'GET', '/api/v1/skills/get?name=e2e-tmp')
check('S4e: удалённый навык 404', st == 404, b[:80])

# ━━ память проекта (v1.8.0) ━━
st, b = req(ba, 'POST', '/api/v1/memory', {
    'title': 'БД проекта', 'kind': 'decision',
    'tags': ['бд', 'postgres', 'миграции'],
    'body': 'Решили: основная БД — PostgreSQL 16, миграции через sqlx. Альтернативы отклонены.'})
check('M1: сохранить запись', st == 200 and '"ok":true' in b, b[:120])
st, b = req(ba, 'GET', '/api/v1/memory')
check('M1b: список памяти', st == 200 and '"decision"' in b and '"kinds"' in b, b[:120])
st, b = req(ba, 'GET', '/api/v1/memory/probe?prompt=' + urllib.request.quote('postgres и миграции: что выбрали?'))
check('M2: проба припоминания', st == 200 and b.count('"title"') >= 1 and '"score"' in b, b[:140])
st, b = req(ba, 'GET', '/api/v1/memory/probe?prompt=' + urllib.request.quote('рецепт борща с пампушками'))
check('M2b: нерелевантная проба пуста', st == 200 and '"hits":[]' in b, b[:120])
st, b = req(ba, 'POST', '/api/v1/memory', {
    'title': 'БД проекта', 'kind': 'decision', 'tags': ['бд'],
    'body': 'Обновили: БД остаётся PostgreSQL 16, пул соединений — 20.'})
check('M3: дедуп по названию (обновление)', st == 200 and '"ok":true' in b, b[:120])
st2, b2 = req(ba, 'GET', '/api/v1/memory')
n_titles = b2.count('"title"')
n_entries = b2.count('"kind"')
check('M3b: запись не задублирована', st2 == 200 and n_titles == n_entries, f'{n_titles}/{n_entries}')
mid = json.loads(b).get('id', '')
st, b = req(ba, 'DELETE', '/api/v1/memory?id=' + urllib.request.quote(str(mid), safe=''))
check('M4: забыть запись', st == 200 and '"forgotten"' in b, b[:100])
st, b = req(ba, 'GET', '/api/v1/memory/probe?prompt=' + urllib.request.quote('postgres миграции'))
check('M4b: после забывания пусто', st == 200 and '"hits":[]' in b, b[:100])

# ━━ план и субагент (v1.9.0): живые серверы mock://plan и mock://task ━━
WSC = BASE + '/c'
pc = start(WSC, '127.0.0.1:8945', 'mock://plan')
cbase = 'http://127.0.0.1:8945'
check('P0: serve плана поднялся', wait_up(cbase) is not None, cbase)
WSD = BASE + '/d'
pd = start(WSD, '127.0.0.1:8946', 'mock://task')
dbase = 'http://127.0.0.1:8946'
check('P0b: serve субагента поднялся', wait_up(dbase) is not None, dbase)

ev = stream_chat(cbase, {'task': 'выполни план из трёх шагов'})
plans = [e for e in ev if e.get('t') == 'plan']
check('P1: план — 2 события в стриме', len(plans) == 2, str(len(plans)))
check('P1b: первый план 1/3', bool(plans) and plans[0].get('done') == 1 and plans[0].get('total') == 3, json.dumps(plans[0])[:110] if plans else '')
check('P1c: финальный план 3/3', bool(plans) and plans[-1].get('done') == 3, json.dumps(plans[-1])[:110] if plans else '')
check('P2: план персистится в .sint/plan/current.brev', os.path.isfile(os.path.join(WSC, '.sint', 'plan', 'current.brev')), WSC)
fin = [e for e in ev if e.get('t') == 'assistant_final']
check('P2b: задача завершена по плану', bool(fin) and 'план' in json.dumps(fin, ensure_ascii=False), json.dumps(fin)[:80])

ev = stream_chat(dbase, {'task': 'узнай содержимое note.txt через субагента'})
starts = [e for e in ev if e.get('t') == 'subagent_start']
dones = [e for e in ev if e.get('t') == 'subagent_done']
check('P3: субагент стартовал (бюджет 8)', len(starts) == 1 and starts[0].get('budget') == 8, json.dumps(starts, ensure_ascii=False)[:90])
check('P3b: субагент завершил за 2 хода', len(dones) == 1 and dones[0].get('done') is True and dones[0].get('turns') == 2 and dones[0].get('tokens', 0) > 0, json.dumps(dones)[:110])
sess = sorted(glob.glob(os.path.join(WSD, '.sint', 'sessions', '*.jsonl')))
denied = any('вложенные субагенты запрещены' in open(x, encoding='utf-8').read() for x in sess)
check('P4: потомку отказано во вложенном task (depth-гвард)', denied and len(sess) >= 2, f'{len(sess)} сессий')
fin = [e for e in ev if e.get('t') == 'assistant_final']
check('P4b: родитель получил итог потомка', bool(fin) and 'субагент' in json.dumps(fin, ensure_ascii=False), json.dumps(fin)[:90])

# ━━ кэш-контракт (v1.10.0): телеметрия и стабильность префикса ━━
# Оба чата — без навыков (автонавыки честно бастят префикс сменой тулов,
# это покрыто юнит-тестом гварда); здесь проверяем чистую стабильность.
shutil.rmtree(os.path.join(WSC, '.sint', 'skills'), ignore_errors=True)
ev = stream_chat(cbase, {'task': 'выполни план из трёх шагов ещё раз'})
caches = [e for e in ev if e.get('t') == 'cache']
check('P5: телеметрия кэша (чтение+запись в стриме)', len(caches) >= 2 and any(e.get('read', 0) > 0 for e in caches) and any(e.get('write', 0) > 0 for e in caches), json.dumps(caches)[:130])
check('P5b: доля кэша ≥ 50% на поздних ходах', any(e.get('share', 0) >= 50 for e in caches), str([e.get('share') for e in caches]))
sid = None
for e in ev:
    if e.get('t') == 'final' and e.get('session'):
        sid = e['session']
check('P5c: id сессии в финале стрима', sid is not None, str(sid))
# Автонавыки P5-чата могли бы честно бастить префикс (смена тулов — это
# покрыто юнит-тестом гварда); для чистой регрессии префикса убираем их.
shutil.rmtree(os.path.join(WSC, '.sint', 'skills'), ignore_errors=True)
ev = stream_chat(cbase, {'task': 'и ещё раз, продолжай сессию', 'session': sid})
check('P6: продолжение сессии — кэш не бастится', not any(e.get('t') == 'cache_bust' for e in ev), 'cache_bust отсутствует')
caches2 = [e for e in ev if e.get('t') == 'cache']
check('P6b: телеметрия в продолжении', len(caches2) >= 1, str(len(caches2)))
sess = sorted(glob.glob(os.path.join(WSC, '.sint', 'sessions', '*.jsonl')))
log = ''.join(open(x, encoding='utf-8').read() for x in sess)
check('P7: prefix_hash и cache-итоги персистятся', '"prefix_hash":' in log and '"cache_read":' in log, '')

# ━━ авто-компакция (v1.11.0): бюджет и порог ━━
WSE = BASE + '/e'
pe = start(WSE, '127.0.0.1:8947', 'mock://plan', extra=['--budget', '100'])
ebase = 'http://127.0.0.1:8947'
try:
    check('P8-0: serve с бюджетом поднялся', wait_up(ebase) is not None, ebase)
    ev = stream_chat(ebase, {'task': 'выполни план из трёх шагов'})
    comps = [e for e in ev if e.get('t') == 'compact']
    check('P8: авто-компакция сработала и ход завершился', len(comps) >= 1 and any(e.get('t') == 'assistant_final' for e in ev), str(comps)[:110])
    check('P8b: компакция освободила контекст', bool(comps) and all(c.get('after', 0) < c.get('before', 0) for c in comps), str([(c.get('before'), c.get('after')) for c in comps])[:80])
    check('P8c: осознанный баст — без cache_bust', not any(e.get('t') == 'cache_bust' for e in ev), '')
    cache_ev = [e for e in ev if e.get('t') == 'cache']
    check('P8d: счётчик used/бюджет в стриме', any(e.get('ctx_budget') == 100 and e.get('ctx_used', 0) > 0 for e in cache_ev), str(cache_ev[:1])[:110])
finally:
    os.killpg(os.getpgid(pe.pid), signal.SIGTERM)

# ━━ skills/get (новое в 1.5.9) ━━
st, b = req(ba, 'GET', '/api/v1/skills')
names = [s['name'] for s in json.loads(b).get('skills', [])]
nm = names[0] if names else ''
st, b = req(ba, 'GET', '/api/v1/skills/get?name=' + urllib.request.quote(nm))
d = json.loads(b) if st == 200 else {}
check('S5: /skills/get — 200 + instructions',
      st == 200 and d.get('name') == nm and len(d.get('instructions', '')) > 0, b[:140])
st, b = req(ba, 'GET', '/api/v1/skills/get?name=' + urllib.request.quote('нет-такого-навыка'))
check('S6: /skills/get неизвестный — 404', st == 404, b[:80])
st, b = req(ba, 'GET', '/api/v1/skills/router?prompt=' + urllib.request.quote('оформи коммит'))
check('S7: /skills/router — проба фразы', st == 200 and ('matched' in b), b[:100])

# ━━ боты CRUD ━━
st, b = req(ba, 'POST', '/api/v1/bots', {'name': 'e2e-bot', 'system': 'тест',
             'max_turns': 5, 'skills': [], 'budget_tokens': 0})
check('S8: бот создан', st == 200, b[:80])
st, b = req(ba, 'GET', '/api/v1/bots')
check('S9: бот в списке', 'e2e-bot' in b, b[:120])
st, b = req(bb, 'POST', '/api/v1/chat', {'task': 'x', 'bot': 'нет-такого'})
check('S10: чат с несуществующим ботом — 404', st == 404, b[:100])

# ━━ чат mock + сессии ━━
evs = stream_chat(ba, {'task': 'сделай hello.py'})
final = [e for e in evs if e.get('t') == 'final']
check('S11: NDJSON-чат — финал done=true',
      bool(final) and final[0].get('done') is True and final[0].get('tokens', 0) > 0, str(final)[:140])
sid = final[0]['session'] if final else ''
st, b = req(ba, 'GET', '/api/v1/sessions')
check('S12: сессия в списке', st == 200 and sid[:8] in b, b[:140])
st, b = req(ba, 'GET', '/api/v1/sessions/get?id=' + sid)
d = json.loads(b) if st == 200 else {'events': []}
evt = [e.get('t') for e in d.get('events', [])]
check('S13: события сессии (msg/final) — материал для resume-истории',
      st == 200 and 'msg' in evt and 'final' in evt, str(evt)[:140])
st, b = req(ba, 'DELETE', '/api/v1/sessions?id=' + sid)
check('S14: сессия удалена', st == 200, b[:80])
st, b = req(ba, 'GET', '/api/v1/sessions/get?id=' + sid)
check('S15: удалённая сессия — 404', st == 404, b[:80])

# ━━ гейты чата ━━
st, b = req(bb, 'POST', '/api/v1/chat', {'task': 'x'})
check('S16: чат без --workspace/--provider — 400', st == 400, b[:120])

# ━━ SXP / прогоны / расход ━━
st, b = req(ba, 'GET', '/api/v1/sxp')
check('S17: SXP-серверы — список', st == 200, b[:80])
st, b = req(ba, 'GET', '/api/runs')
check('S18: прогоны (.eml vault)', st == 200, b[:80])
st, b = req(ba, 'GET', '/api/v1/usage')
check('S19: расход токенов', st == 200 and 'entries' in b, b[:100])

# ━━ ключи и планы (подписки) ━━
st, b = req(bb, 'GET', '/api/v1/keys')
check('S20: ключи без файла — выключены/400', st in (400, 200), b[:100])
st, b = req(bb, 'POST', '/api/v1/keys', {'plan': 'pro'})
kid = ''
if st == 200:
    kid = json.loads(b).get('key', '')
check('S21: создание ключа pro', st == 200 and kid.startswith('sk-sint-'), b[:120])
st, b = req(bb, 'GET', '/api/v1/keys', key=kid)
check('S22: ключ замаскирован в списке', st == 200 and kid[:12] not in b, b[:120])
if kid:
    st, b = req(bb, 'GET', '/api/v1/keys', key=kid)
    ids = [k.get('id') for k in json.loads(b).get('keys', [])]
    st, b = req(bb, 'DELETE', '/api/v1/keys?key=' + (ids[0] if ids else 'x'), key=kid)
    check('S23: отзыв ключа по маске-id', st == 200, b[:100])

# ━━ отмена (1.5.8): peek-watcher не ломает соединение ━━
try:
    evs2 = stream_chat(ba, {'task': 'ещё задача'})
    final2 = [e for e in evs2 if e.get('t') == 'final']
    check('S24: чат завершается и закрывает поток (watcher дропает клон)',
          bool(final2) and final2[0].get('done') is True, str(final2)[:120])
except Exception as e:
    check('S24: чат завершается и закрывает поток', False, repr(e))

# ━━ стоп ━━
for p in (pa, pb):
    try:
        os.killpg(os.getpgid(p.pid), signal.SIGTERM)
    except Exception:
        pass

# ━━ отчёт ━━
os.makedirs('/home/z/my-project/download', exist_ok=True)
rep = '/home/z/my-project/download/e2e_report_v190.md'
with open(rep, 'w', encoding='utf-8') as f:
    f.write('# E2E-отчёт SINT-OS v1.9.0\n\n')
    for m, name, info in R:
        f.write(f'- {m} **{name}** `{info}`\n')
    f.write(f'\n**Итог: {len([x for x in R if x[0].startswith("✅")])} PASS / {len(FAILED)} FAIL**\n')
for m, name, info in R:
    print(m, name, '|', info[:70])
print(f'ИТОГ: {len([x for x in R if x[0].startswith("✅")])} PASS / {len(FAILED)} FAIL → {rep}')
sys.exit(1 if FAILED else 0)
