//! LLM-воркер конвейера Spec2Artifact поверх единого sint-llm API.
//!
//! Один и тот же слой провайдеров обслуживает и агентный цикл (sint-agent),
//! и ролевых воркеров пайплайна — как в Pi, где agent-core и CLI живут на
//! одном LLM API. Роль задаёт системный промпт; ответ должен быть одним
//! BREV-узлом (patch/new-file/verdict) — дисциплина Spec2Artifact.

use super::{ActorError, ActorOutput, GenRequest, Role, Worker};

/// Конфигурация LLM-воркера (как в v0.1, но транспорт — sint-llm).
#[derive(Clone, Debug)]
pub struct LlmConfig {
    /// База OpenAI-совместимого API, например `http://127.0.0.1:8080/v1`.
    /// Пустая строка = облачный провайдер (openai:// / anthropic://).
    pub base_url: String,
    pub model: String,
    /// Имя переменной окружения с ключом.
    pub api_key_env: String,
    pub timeout_s: u64,
    pub temperature: f64,
}

impl LlmConfig {
    pub fn from_env() -> Self {
        Self {
            base_url: std::env::var("SINT_LLM_BASE").unwrap_or_default(),
            model: std::env::var("SINT_LLM_MODEL").unwrap_or_else(|_| "local".into()),
            api_key_env: "OPENAI_API_KEY".into(),
            timeout_s: 120,
            temperature: 0.7,
        }
    }
}

/// Роль → системный промпт (BREV-дисциплина, никакой болтовни).
pub fn system_prompt(role: Role) -> String {
    let mission = match role {
        Role::Mutator => "Ты Мутатор: генерируешь кандидат-изменение артефакта.",
        Role::Adversary => {
            "Ты Адверсарий: ищешь контрпримеры, граничные случаи и нарушения инвариантов."
        }
        Role::Refiner => {
            "Ты Рефайнер: улучшаешь метрики (скорость/память/компактность) без потери корректности."
        }
        Role::Architect => "Ты Архитектор: формализуешь задачу в контракт.",
        Role::Historian => "Ты Историан: извлекаешь знания из журнала.",
    };
    format!(
        "{mission}\n\
ФОРМАТ ОТВЕТА — ровно один узел BREV (S-выражение), без markdown, без пояснений:\n\
(patch (target \"файл\") (replace (find \"…\") (with \"…\")) (insert-after (marker \"…\") (text \"…\")))\n\
или (new-file (path \"файл\") (content \"полное содержимое\"))\n\
или (verdict (ok true) (note \"…\"))\n\
Правила: replace/delete требуют РОВНО ОДНО вхождение; строки экранируй \\n и \\\";\n\
не ослабляй инварианты и тесты; не выходи за границы контракта. Комментарии — в (note \"…\")."
    )
}

/// LLM-воркер одной роли на базе sint_llm::Provider.
pub struct LlmWorker {
    role: Role,
    model: String,
    temperature: f64,
    provider: Box<dyn sint_llm::Provider>,
}

impl LlmWorker {
    /// Собрать воркера: спека провайдера выводится из LlmConfig.
    pub fn new(role: Role, cfg: LlmConfig) -> Result<Self, String> {
        let spec = if cfg.base_url.contains("anthropic") {
            format!("anthropic://{}", cfg.model)
        } else if cfg.base_url.is_empty() {
            format!("openai://{}", cfg.model)
        } else {
            format!("local://{}@{}", cfg.model, cfg.base_url)
        };
        let mut provider = sint_llm::provider_from_spec(&spec).map_err(|e| e.to_string())?;
        // Нестандартное имя переменной окружения с ключом.
        if cfg.api_key_env != "OPENAI_API_KEY" && cfg.api_key_env != "ANTHROPIC_API_KEY" {
            if let Ok(key) = std::env::var(&cfg.api_key_env) {
                provider.set_api_key(key);
            }
        }
        Ok(Self {
            role,
            model: cfg.model,
            temperature: cfg.temperature,
            provider,
        })
    }

    /// Разобрать ответ модели: один патч-узел, verdict или note.
    pub fn parse_reply(content: &str) -> Result<ActorOutput, ActorError> {
        let trimmed = content.trim();
        if trimmed.starts_with("```") {
            // Модели любят markdown-заборы: снимаем, но дисциплину не прощаем.
            let inner = trimmed
                .trim_start_matches("```brev")
                .trim_start_matches("```")
                .trim_end_matches("```");
            return Self::parse_reply(inner);
        }
        let items = sint_brev::parse(trimmed).map_err(|e| ActorError::Syntax(format!("{e}")))?;
        if items.is_empty() {
            return Err(ActorError::Refused("пустой ответ".into()));
        }
        let first = &items[0];
        match first.head() {
            Some("patch") | Some("new-file") => {
                let nodes = sint_brev::patch::parse_nodes(&items)
                    .map_err(|e| ActorError::Syntax(format!("{e}")))?;
                Ok(ActorOutput::Nodes(nodes))
            }
            Some("verdict") | Some("note") => {
                let note = sint_brev::key_str(first.list().unwrap_or(&[]), "note")
                    .unwrap_or_else(|| trimmed.to_string());
                Ok(ActorOutput::Notes(note))
            }
            _ => Err(ActorError::Syntax(format!(
                "ожидался patch/new-file/verdict, получено: {}",
                sint_brev::print(first)
            ))),
        }
    }
}

impl Worker for LlmWorker {
    fn name(&self) -> &str {
        "api"
    }

    fn tier(&self) -> u32 {
        1
    }

    fn act(&mut self, req: &GenRequest) -> Result<ActorOutput, ActorError> {
        let history: Vec<String> = req
            .history
            .iter()
            .rev()
            .take(5)
            .rev()
            .map(|h| {
                format!(
                    "Попытка {}: провал на {}:\n{}",
                    h.attempt, h.stage, h.summary
                )
            })
            .collect();

        let prompt = format!(
            "КОНТЕКСТ (срез):\n{}\n\nИСТОРИЯ ПРОВАЛОВ:\n{}\n\nВерни ровно один узел BREV.",
            req.context,
            if history.is_empty() {
                "(пока пусто)".into()
            } else {
                history.join("\n---\n")
            }
        );
        let chat = sint_llm::ChatRequest {
            model: self.model.clone(),
            system: Some(system_prompt(self.role)),
            messages: vec![sint_llm::Message::user(prompt)],
            tools: vec![],
            temperature: self.temperature,
            max_tokens: None,
            stream: false, // ролевым воркерам стрим не нужен; retry встроен
            cache_key: None,
            cache_retention: None,
        };
        let resp = self.provider.chat(&chat).map_err(|e| match e {
            sint_llm::LlmError::Transport(m) => ActorError::Transport(m),
            sint_llm::LlmError::Http { status, body } => {
                ActorError::Transport(format!("HTTP {status}: {body}"))
            }
            other => ActorError::Transport(other.to_string()),
        })?;
        Self::parse_reply(&resp.content)
    }

    fn tokens(&self) -> u64 {
        self.provider.tokens()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_patch_reply() {
        let out =
            LlmWorker::parse_reply("(patch (target \"a.py\") (replace (find \"x\") (with \"y\")))")
                .unwrap();
        match out {
            ActorOutput::Nodes(n) => assert_eq!(n.len(), 1),
            _ => panic!("не Nodes"),
        }
    }

    #[test]
    fn strips_markdown_fence() {
        let out =
            LlmWorker::parse_reply("```brev\n(new-file (path \"a.py\") (content \"x\"))\n```")
                .unwrap();
        assert!(matches!(out, ActorOutput::Nodes(_)));
    }

    #[test]
    fn parses_verdict_note() {
        let out =
            LlmWorker::parse_reply("(verdict (ok false) (note \"нет идемпотентности\"))").unwrap();
        match out {
            ActorOutput::Notes(n) => assert!(n.contains("идемпотентности")),
            _ => panic!("не Notes"),
        }
    }

    #[test]
    fn rejects_chatty_reply() {
        assert!(matches!(
            LlmWorker::parse_reply("Конечно! Вот ваш код: (patch (target \"a\"))"),
            Err(ActorError::Syntax(_) | ActorError::Refused(_))
        ));
    }

    #[test]
    fn system_prompt_encodes_discipline() {
        let p = system_prompt(Role::Mutator);
        assert!(p.contains("BREV"));
        assert!(p.contains("РОВНО ОДНО"));
    }

    #[test]
    fn worker_refuses_without_key() {
        // Нет ключа и нет base → провайдер не собирается, ошибка понятная.
        let err = LlmWorker::new(
            Role::Mutator,
            LlmConfig {
                base_url: String::new(),
                model: "gpt-4o-mini".into(),
                api_key_env: "OPENAI_API_KEY".into(),
                timeout_s: 10,
                temperature: 0.7,
            },
        );
        assert!(
            err.is_err(),
            "без OPENAI_API_KEY сборка должна падать с NoKey"
        );
    }
}
