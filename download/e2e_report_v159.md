# E2E-отчёт SINT-OS v1.5.9

- ✅ PASS **S1: serve поднялся, версия 1.5.9** `{"auth":false,"bots":3,"features":{"bots":true,"chat":true,"skills":true,"sxp":true},"keys_file":null,"proto":"sint-api/v1","provider":"mock://demo","version":"`
- ✅ PASS **S2: второй сервер поднялся** `{"auth":false,"bots":3,"features":{"bots":true,"chat":true,"skills":true,"sxp":true},"keys_file":null,"proto":"sint-api/v1","provider":null,"version":"1.5.9","w`
- ✅ PASS **S3: GET / — GUI html** `<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8`
- ✅ PASS **S4: список навыков** `{"issues":[],"skills":[{"description":"Оформить чистый коммит с осмысленным сообщением","enabled":true,"fail":0,"name":"`
- ✅ PASS **S5: /skills/get — 200 + instructions** `{"description":"Оформить чистый коммит с осмысленным сообщением","enabled":true,"fail":0,"instructions":"1) Посмотри: git status и git diff `
- ✅ PASS **S6: /skills/get неизвестный — 404** `{"error":"навык не найден"}`
- ✅ PASS **S7: /skills/router — проба фразы** `{"hits":1,"injected_tokens":112,"matched":true,"name":"git-коммит","score":0.5}`
- ✅ PASS **S8: бот создан** `{"bot":{"budget_tokens":0,"color":"#58a6ff","created":1796902534,"max_turns":5,"`
- ✅ PASS **S9: бот в списке** `{"bots":[{"budget_tokens":0,"color":"#58a6ff","created":1796902534,"max_turns":24,"name":"Разработчик","provider":null,"`
- ✅ PASS **S10: чат с несуществующим ботом — 404** `{"error":"бот не найден — создайте его в панели «Боты»"}`
- ✅ PASS **S11: NDJSON-чат — финал done=true** `[{'bot': None, 'budget_hit': False, 'done': True, 'final': "создан hello.py (print 'hello from sint') и исполнен через bash/python3", 'oracl`
- ✅ PASS **S12: сессия в списке** `{"sessions":[{"created":1796902534579837214,"done":true,"id":"s-18efe155b5a1591e","messages":7,"model":"scripted","provider":"mock","tokens"`
- ✅ PASS **S13: события сессии (msg/final) — материал для resume-истории** `['meta', 'checkpoint', 'msg', 'msg', 'tool', 'msg', 'msg', 'tool', 'msg', 'msg', 'tool', 'msg', 'final', 'skill_created']`
- ✅ PASS **S14: сессия удалена** `{"deleted":"s-18efe155b5a1591e","ok":true}`
- ✅ PASS **S15: удалённая сессия — 404** `{"error":"сессия не найдена"}`
- ✅ PASS **S16: чат без --workspace/--provider — 400** `{"error":"нет провайдера: подключите подписку в окне «Подключения» GUI или задайте модель и ключ в «Настройках»"}`
- ✅ PASS **S17: SXP-серверы — список** `{"enabled":[],"servers":[]}`
- ✅ PASS **S18: прогоны (.eml vault)** `{"runs":[]}`
- ✅ PASS **S19: расход токенов** `{"entries":[{"key":"local","requests":1,"tokens":145}]}`
- ✅ PASS **S20: ключи без файла — выключены/400** `{"error":"подписки выключены: ни одного ключа не создано (Настройки → «Создать первый ключ»)"}`
- ✅ PASS **S21: создание ключа pro** `{"key":"sk-sint-18efe155c821cbc5","note":"полный ключ показан один раз; с этим запросом подписки включены","ok":true,"pl`
- ✅ PASS **S22: ключ замаскирован в списке** `{"auth":true,"file":"/tmp/sint-e2e-159/b/.sint/api-keys.json","keys":[{"id":"aba7ea70385e","key":"sk-sin…****","plan":"p`
- ✅ PASS **S23: отзыв ключа по маске-id** `{"ok":true,"revoked":"aba7ea…****"}`
- ✅ PASS **S24: чат завершается и закрывает поток (watcher дропает клон)** `[{'bot': None, 'budget_hit': False, 'done': True, 'final': "создан hello.py (print 'hello from sint') и исполнен через b`

**Итог: 24 PASS / 0 FAIL**
