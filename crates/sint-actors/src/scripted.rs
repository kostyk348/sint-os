//! Скриптовый (детерминированный) воркер для демо-контракта `demo-primes`.
//!
//! Показывает полный путь цикла без LLM и без сети:
//! 1. кандидат v1 содержит запрещённую конструкцию `eval(` → провал на
//!    ступени BOUNDARY;
//! 2. идентичный повтор v1 → мгновенный провал на TABU (без запуска pytest);
//! 3. кандидат v3 без хвоста разложения → провал на TESTS (pytest);
//! 4. кандидат v4 — корректный → ACCEPTED.
//!
//! Для произвольных задач используйте LLM-воркеры (`api://…`); этот воркер —
//! эталон для тестов и демо экономии шагов.

use super::{ActorError, ActorOutput, GenRequest, Worker};

pub struct ScriptedMutator {
    counter: u64,
    tokens: u64,
}

impl ScriptedMutator {
    pub fn new() -> Self {
        Self {
            counter: 0,
            tokens: 0,
        }
    }
}

const V1: &str = r#"def solve(n):
    """Черновик v1: разложение на простые множители (содержит запрещённую конструкцию)."""
    return eval("__import__('functools')") if False else []
"#;

const V3: &str = r#"def solve(n):
    """Разложение натурального числа n на простые множители (черновик v3: без хвоста)."""
    factors = []
    d = 2
    while d * d <= n:
        k = 0
        while n % d == 0:
            n //= d
            k += 1
        if k:
            factors.append((d, k))
        d += 1
    return factors
"#;

const V4: &str = r#"def solve(n):
    """Разложение натурального числа n на простые множители: список пар (p, k).

    solve(1) == []; порядок множителей — по возрастанию простого.
    """
    factors = []
    d = 2
    while d * d <= n:
        k = 0
        while n % d == 0:
            n //= d
            k += 1
        if k:
            factors.append((d, k))
        d += 1
    if n > 1:
        factors.append((n, 1))
    return factors
"#;

impl Worker for ScriptedMutator {
    fn name(&self) -> &str {
        "scripted://demo"
    }

    fn tier(&self) -> u32 {
        0
    }

    fn act(&mut self, req: &GenRequest) -> Result<ActorOutput, ActorError> {
        // В не-демо контрактах скриптовый воркер честно отказывается.
        if req.contract.artifact.language != "python" {
            return Err(ActorError::Refused(format!(
                "scripted://demo рассчитан на python-артефакт, получен '{}'",
                req.contract.artifact.language
            )));
        }
        let n = self.counter;
        self.counter += 1;
        let body = match n % 4 {
            0 | 1 => V1, // две одинаковые попытки подряд — демонстрация Tabu
            2 => V3,     // без хвоста разложения — pytest ловит
            _ => V4,     // корректная версия
        };
        self.tokens += body.len() as u64 / 4 + 24;
        let src = format!(
            "(new-file (path \"{}\") (content \"{}\"))",
            escape(&req.contract.artifact.path),
            escape(body)
        );
        let items = sint_brev::parse(&src)
            .map_err(|e| ActorError::Syntax(format!("{e}")))?;
        let nodes = sint_brev::patch::parse_nodes(&items)
            .map_err(|e| ActorError::Syntax(format!("{e}")))?;
        Ok(ActorOutput::Nodes(nodes))
    }

    fn tokens(&self) -> u64 {
        self.tokens
    }
}

/// Экранирование строки в BREV-литерал.
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HistoryItem, Role};
    use sint_brev::Node;
    use sint_contracts;

    fn demo_contract() -> sint_contracts::Contract {
        sint_contracts::parse(
            r#"(contract (id "demo-primes")
  (goal "Разложение на простые множители")
  (artifact (kind code) (language python) (path "out/solve.py"))
  (oracle (pytest "tests/test_solve.py")))"#,
        )
        .unwrap()
    }

    fn req<'a>(c: &'a sint_contracts::Contract, ctx: &'a str, hist: &'a [HistoryItem]) -> GenRequest<'a> {
        GenRequest {
            role: Role::Mutator,
            contract: c,
            context: ctx,
            attempt: 1,
            history: hist,
            beam: 1,
        }
    }

    #[test]
    fn sequence_v1_v1_v3_v4() {
        let c = demo_contract();
        let ctx = "контекст";
        let hist: Vec<HistoryItem> = Vec::new();
        let mut w = ScriptedMutator::new();
        let r = req(&c, ctx, &hist);

        let out1 = w.act(&r).unwrap();
        let out2 = w.act(&r).unwrap();
        assert_eq!(out1, out2, "первые две попытки идентичны (Tabu-демо)");

        let out3 = w.act(&r).unwrap();
        assert_ne!(out1, out3);

        let out4 = w.act(&r).unwrap();
        assert_ne!(out3, out4);

        // Внутри узлов: v1 содержит eval(, v3 — нет хвоста, v4 корректен.
        if let ActorOutput::Nodes(nodes) = &out1 {
            let c1 = node_content(&nodes[0]);
            assert!(c1.contains("eval("));
        } else {
            panic!("не Nodes");
        }
        let c3 = node_content(&out3_nodes(&out3));
        assert!(!c3.contains("if n > 1:"));
        let c4 = node_content(&out3_nodes(&out4));
        assert!(c4.contains("if n > 1:"));
        assert!(!c4.contains("eval("));
    }

    fn out3_nodes(o: &ActorOutput) -> &Node {
        if let ActorOutput::Nodes(n) = o {
            &n[0]
        } else {
            panic!("не Nodes")
        }
    }

    fn node_content(n: &Node) -> String {
        match n {
            Node::NewFile { content, .. } => content.clone(),
            Node::Patch(_) => String::new(),
        }
    }

    #[test]
    fn refuses_non_python() {
        let c = sint_contracts::parse(
            r#"(contract (id "t")
  (goal "g")
  (artifact (kind doc) (language md) (path "d.md"))
  (oracle (metric (max-lines 5))))"#,
        )
        .unwrap();
        let ctx = "контекст";
        let hist: Vec<HistoryItem> = Vec::new();
        let mut w = ScriptedMutator::new();
        let r = GenRequest {
            role: Role::Mutator,
            contract: &c,
            context: ctx,
            attempt: 1,
            history: &hist,
            beam: 1,
        };
        assert!(matches!(
            w.act(&r),
            Err(ActorError::Refused(_))
        ));
    }

    #[test]
    fn output_is_valid_brev_roundtrip() {
        let c = demo_contract();
        let ctx = "контекст";
        let hist: Vec<HistoryItem> = Vec::new();
        let mut w = ScriptedMutator::new();
        let out = w.act(&req(&c, ctx, &hist)).unwrap();
        if let ActorOutput::Nodes(nodes) = out {
            // Узлы должны проходить через печать и разбор без потерь.
            for n in &nodes {
                let printed = print_node(n);
                let items = sint_brev::parse(&printed).expect("напечатанный узел разбирается");
                let reparsed = sint_brev::patch::parse_nodes(&items).expect("узел распознаётся");
                assert_eq!(reparsed.len(), 1);
            }
        } else {
            panic!("не Nodes");
        }
    }

    fn print_node(n: &Node) -> String {
        match n {
            Node::NewFile { path, content } => format!(
                "(new-file (path \"{}\") (content \"{}\"))",
                escape(path),
                escape(content)
            ),
            Node::Patch(p) => format!("(patch (target \"{}\"))", escape(&p.target)),
        }
    }
}
