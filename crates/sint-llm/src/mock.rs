//! MockProvider — детерминированный провайдер-сценарий: играет заранее
//! записанные ходы (включая tool-вызовы). Это «тесты без сети и ключей»
//! и E2E всего цикла агента: инструменты исполняются по-настоящему.

use super::{ChatRequest, ChatResponse, Provider, StreamDelta, ToolCall, Usage};
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub struct MockTurn {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
}

impl MockTurn {
    pub fn reply(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            tool_calls: vec![],
            usage: None,
        }
    }
    pub fn calls(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            content: content.into(),
            tool_calls,
            usage: None,
        }
    }
    /// Ход с явной кэш-телеметрией: для E2E префикс-кэша (§P3).
    pub fn calls_cached(
        content: impl Into<String>,
        tool_calls: Vec<ToolCall>,
        cache_read: u64,
        cache_write: u64,
    ) -> Self {
        Self {
            content: content.into(),
            tool_calls,
            usage: Some(Usage {
                input_tokens: 320,
                output_tokens: 48,
                cache_read,
                cache_write,
            }),
        }
    }
}

pub struct MockProvider {
    script: VecDeque<MockTurn>,
    tokens: u64,
}

thread_local! {
    static DEMO_CALL_ID: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn demo_call(name: &str, arguments: &str) -> ToolCall {
    let n = DEMO_CALL_ID.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    ToolCall {
        id: format!("mock-{n}"),
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

impl MockProvider {
    pub fn script(turns: impl IntoIterator<Item = MockTurn>) -> Self {
        Self {
            script: turns.into_iter().collect(),
            tokens: 0,
        }
    }

    /// Демонстрационный сценарий: пишет hello.py, исполняет его, завершает.
    pub fn demo() -> Vec<MockTurn> {
        vec![
            MockTurn::calls(
                "Создаю hello.py и затем выполню его.",
                vec![demo_call(
                    "write_file",
                    r#"{"path": "hello.py", "content": "print('hello from sint')\n"}"#,
                )],
            ),
            MockTurn::calls(
                "Теперь исполню файл.",
                vec![demo_call("bash", r#"{"command": "python3 hello.py"}"#)],
            ),
            MockTurn::calls(
                "Файл создан и выполнен успешно.",
                vec![demo_call(
                    "done",
                    r#"{"summary": "создан hello.py (print 'hello from sint') и исполнен через bash/python3"}"#,
                )],
            ),
        ]
    }
}

impl MockProvider {
    /// Сценарий «план»: ведёт план из трёх шагов, завершает.
    pub fn plan_demo() -> Vec<MockTurn> {
        vec![
            MockTurn::calls_cached(
                "Составляю план из трёх шагов.",
                vec![demo_call(
                    "plan",
                    r#"{"steps":[
                    {"title":"Изучить задачу","status":"done"},
                    {"title":"Написать решение","status":"in_progress"},
                    {"title":"Проверить результат","status":"pending"}]}"#,
                )],
                0,
                320,
            ),
            MockTurn::calls_cached(
                "Завершаю оставшиеся шаги.",
                vec![demo_call(
                    "plan",
                    r#"{"steps":[
                    {"title":"Изучить задачу","status":"done"},
                    {"title":"Написать решение","status":"done"},
                    {"title":"Проверить результат","status":"done"}]}"#,
                )],
                320,
                0,
            ),
            MockTurn::calls_cached(
                "План выполнен полностью.",
                vec![demo_call(
                    "done",
                    r#"{"summary":"план из 3 шагов выполнен: изучение, решение, проверка"}"#,
                )],
                320,
                0,
            ),
        ]
    }

    /// Сценарий «субагент»: родитель делегирует task; потомок (та же фабрика,
    /// свой экземпляр) на первом ходу тоже попробует task — и получит отказ
    /// depth-гварда, после чего завершится. Проверяет и делегирование, и запрет
    /// рекурсии в живом цикле.
    pub fn task_demo() -> Vec<MockTurn> {
        vec![
            MockTurn::calls_cached(
                "Делегирую чтение субагенту.",
                vec![demo_call(
                    "task",
                    r#"{"prompt":"Прочитай файл note.txt в корне workspace и верни его первую строку"}"#,
                )],
                0,
                320,
            ),
            MockTurn::calls_cached(
                "Субагент всё прочитал.",
                vec![demo_call(
                    "done",
                    r#"{"summary":"субагент прочитал note.txt: первая строка получена"}"#,
                )],
                320,
                0,
            ),
        ]
    }
}

impl Provider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }
    fn model(&self) -> &str {
        "scripted"
    }
    fn tokens(&self) -> u64 {
        self.tokens
    }

    fn chat_stream(
        &mut self,
        _req: &ChatRequest,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<ChatResponse, LlmErr> {
        let Some(turn) = self.script.pop_front() else {
            return Err(LlmErr::Parse(
                "сценарий mock-провайдера исчерпан: добавьте ход или завершите раньше".into(),
            ));
        };
        if !turn.content.is_empty() {
            on_delta(StreamDelta {
                text: Some(turn.content.clone()),
            });
        }
        let usage = turn.usage.unwrap_or_else(|| Usage {
            input_tokens: 20,
            output_tokens: (turn.content.len() as u64 / 4).max(8)
                + turn
                    .tool_calls
                    .iter()
                    .map(|c| c.arguments.len() as u64 / 4)
                    .sum::<u64>(),
            ..Default::default()
        });
        self.tokens += usage.total();
        let has_calls = !turn.tool_calls.is_empty();
        Ok(ChatResponse {
            content: turn.content,
            tool_calls: turn.tool_calls,
            usage: Some(usage),
            finish_reason: Some(if has_calls {
                "tool_calls".into()
            } else {
                "stop".into()
            }),
            model: "scripted".into(),
        })
    }
}

// локальный алиас, чтобы не тащить super::LlmError в каждую сигнатуру
use super::LlmError as LlmErr;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_plays_in_order_then_errors() {
        let mut p = MockProvider::script(MockProvider::demo());
        let mut got = Vec::new();
        let r1 = p.chat_stream(&ChatRequest::default(), &mut |d| got.push(d.text.unwrap()));
        assert_eq!(
            got,
            vec!["Создаю hello.py и затем выполню его.".to_string()]
        );
        assert_eq!(r1.unwrap().tool_calls[0].name, "write_file");
        let r2 = p.chat_stream(&ChatRequest::default(), &mut |_| {});
        assert_eq!(r2.unwrap().tool_calls[0].name, "bash");
        let r3 = p.chat_stream(&ChatRequest::default(), &mut |_| {});
        assert_eq!(r3.unwrap().tool_calls[0].name, "done");
        assert!(p.chat_stream(&ChatRequest::default(), &mut |_| {}).is_err());
        assert!(p.tokens() > 0);
    }

    #[test]
    fn demo_first_call_writes_hello() {
        let turns = MockProvider::demo();
        let tc = &turns[0].tool_calls[0];
        assert_eq!(tc.name, "write_file");
        assert!(tc.arguments.contains("hello.py"));
        assert!(tc.arguments.contains("hello from sint"));
    }
}
