//! sint-slicer — сборка минимального контекста для актора (DSO-Slicer).
//!
//! Вместо широкого поиска по проекту актор получает целевой срез: цель
//! контракта, границы (инварианты), текущий артефакт, краткую последнюю
//! ошибку и Tabu-подсказки — с жёстким лимитом байт. Приоритеты:
//! цель/границы > артефакт/ошибка > входы > подсказки.

use sint_contracts::Contract;
use sint_homeo::Tabu;

/// Одна секция среза.
#[derive(Clone, Debug)]
pub struct SliceSection {
    pub title: String,
    pub text: String,
    /// 1 — самое важное, 4 — отсекается первым.
    pub priority: u8,
}

/// Собранный срез контекста.
#[derive(Clone, Debug)]
pub struct ContextSlice {
    pub sections: Vec<SliceSection>,
    pub max_bytes: usize,
    /// Фактический размер отрисованного текста.
    pub total_bytes: usize,
}

impl ContextSlice {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            sections: Vec::new(),
            max_bytes,
            total_bytes: 0,
        }
    }

    pub fn push(&mut self, title: impl Into<String>, priority: u8, text: impl Into<String>) {
        self.sections.push(SliceSection {
            title: title.into(),
            text: text.into(),
            priority,
        });
    }

    /// Отрисовать срез в приоритетном порядке с общим лимитом байт.
    /// Обрезка — по границе символа (UTF-8 безопасна для кириллицы).
    pub fn render(&self) -> String {
        let mut order: Vec<&SliceSection> = self.sections.iter().collect();
        order.sort_by_key(|s| s.priority);
        let mut out = String::new();
        for s in order {
            let head = format!("=== {} ===\n", s.title);
            if out.len() + head.len() >= self.max_bytes {
                break;
            }
            let mut body_bytes = self
                .max_bytes
                .saturating_sub(out.len() + head.len() + 1)
                .min(s.text.len());
            while body_bytes > 0 && !s.text.is_char_boundary(body_bytes) {
                body_bytes -= 1;
            }
            out.push_str(&head);
            let truncated = body_bytes < s.text.len();
            let mut body = &s.text[..body_bytes];
            if truncated {
                body = body.trim_end();
            }
            out.push_str(body);
            if truncated {
                out.push_str("\n…[срез контекста]\n");
                break;
            }
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

/// Собрать срез для мутатора/проверяющего по контракту и текущему состоянию.
pub fn build_slice(
    contract: &Contract,
    artifact_content: Option<&str>,
    last_error: Option<&str>,
    tabu: &Tabu,
    max_bytes: usize,
) -> ContextSlice {
    let mut s = ContextSlice::new(max_bytes);
    s.push("КОНТРАКТ", 1, format!("id: {}", contract.id));
    s.push("ЦЕЛЬ", 1, contract.goal.clone());
    let bounds: Vec<String> = contract
        .invariants
        .iter()
        .map(|i| match i.kind {
            sint_contracts::InvKind::MustContain => format!("должно содержать: {:?}", i.value),
            sint_contracts::InvKind::MustNotContain => {
                format!("не должно содержать: {:?}", i.value)
            }
            sint_contracts::InvKind::Note => format!("замечание: {}", i.value),
        })
        .collect();
    s.push("ГРАНИЦЫ (ИНВАРИАНТЫ)", 1, bounds.join("\n"));
    s.push(
        "АРТЕФАКТ",
        2,
        artifact_content.unwrap_or("(ещё не создан)").to_string(),
    );
    if let Some(e) = last_error {
        s.push("ПОСЛЕДНЯЯ ОШИБКА ОРАКУЛА", 2, e.to_string());
    }
    for (name, content) in &contract.inputs {
        s.push(format!("ВХОД: {name}"), 3, content.clone());
    }
    if !tabu.hints.is_empty() {
        s.push(
            "TABU-ПОДСКАЗКИ (запрещённые повторы)",
            4,
            tabu.hints.join("\n"),
        );
    }
    s.total_bytes = s.render().len();
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use sint_contracts::parse;

    const DEMO: &str = r#"(contract (id "t")
  (goal "Реализовать solve(n) с solve(1) == []")
  (artifact (kind code) (language python) (path "out/solve.py"))
  (invariant (must-contain "def solve"))
  (invariant (must-not-contain "eval("))
  (input (path "tests/test_solve.py") (content "def test_one():\n    assert solve(1) == []\n"))
  (oracle (pytest "tests/test_solve.py")))"#;

    #[test]
    fn priorities_and_limit() {
        let c = parse(DEMO).unwrap();
        let mut tabu = Tabu::new();
        tabu.hint("патч v1 повторять нельзя");
        let slice = build_slice(
            &c,
            Some("def solve(n):\n    pass"),
            Some("pytest: 1 failed"),
            &tabu,
            4000,
        );
        let text = slice.render();
        assert!(text.contains("ЦЕЛЬ"));
        assert!(text.contains("def solve(n):"));
        assert!(text.contains("pytest: 1 failed"));
        assert!(text.contains("патч v1"));
        assert!(slice.total_bytes <= 4000);
    }

    #[test]
    fn hard_byte_limit_respected_utf8_safe() {
        let c = parse(DEMO).unwrap();
        let tabu = Tabu::new();
        // Лимит меньше входа: кириллица не должна порваться на байте.
        let slice = build_slice(&c, None, None, &tabu, 120);
        let text = slice.render();
        assert!(text.len() <= 130, "len={}", text.len());
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());
    }

    #[test]
    fn artifact_marker_when_absent() {
        let c = parse(DEMO).unwrap();
        let tabu = Tabu::new();
        let text = build_slice(&c, None, None, &tabu, 4000).render();
        assert!(text.contains("(ещё не создан)"));
    }
}
