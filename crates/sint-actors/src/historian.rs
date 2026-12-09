//! Historian — резонансная память по .eml-ваулту (ТЗ §4.2, этап 4).
//!
//! * BM25-lite по текстовым частям сообщений;
//! * temporal decay: старые документы теряют вес (`exp(-возраст_дней/30)`);
//! * кристаллизация: повторяющиеся патчи с одинаковой сигнатурой
//!   превращаются в подсказку «вынеси в детерминированный скрипт/оракул».

use std::collections::HashMap;
use std::path::Path;

use sint_eml::{SintState, Vault, VaultError};

struct Doc {
    id: String,
    text: String,
    time_unix: u64,
    state: SintState,
}

/// Индекс Historian'а.
pub struct Historian {
    docs: Vec<Doc>,
}

const HALF_LIFE_DAYS: f64 = 30.0;

impl Historian {
    pub fn new() -> Self {
        Self { docs: Vec::new() }
    }

    pub fn add(
        &mut self,
        id: impl Into<String>,
        text: impl Into<String>,
        time_unix: u64,
        state: SintState,
    ) {
        self.docs.push(Doc {
            id: id.into(),
            text: text.into(),
            time_unix,
            state,
        });
    }

    /// Проиндексировать все прогоны ваулта (текстовые части).
    pub fn index_vault(base: &Path) -> Result<Self, VaultError> {
        let mut h = Historian::new();
        for entry in std::fs::read_dir(base)?.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let run_id = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Ok(v) = Vault::open(base, &run_id) {
                for m in v.messages() {
                    let text: String = m
                        .parts
                        .iter()
                        .filter_map(|p| p.text_body())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.trim().is_empty() {
                        h.add(
                            format!("{}#{}", run_id, m.message_id),
                            text,
                            m.unix_time,
                            m.state,
                        );
                    }
                }
            }
        }
        Ok(h)
    }

    fn tokenize(s: &str) -> Vec<String> {
        s.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| w.len() > 1)
            .map(|w| w.to_lowercase())
            .collect()
    }

    /// Запрос: топ-k документов по BM25-lite с decay.
    pub fn query(&self, q: &str, k: usize) -> Vec<(String, f64, String)> {
        if self.docs.is_empty() {
            return Vec::new();
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        // df по терминам запроса.
        let q_terms = Self::tokenize(q);
        let mut df: HashMap<&str, usize> = HashMap::new();
        for d in &self.docs {
            let tokens: Vec<String> = Self::tokenize(&d.text);
            let uniq: std::collections::HashSet<&String> = tokens.iter().collect();
            for t in q_terms.iter() {
                if uniq.iter().any(|u| **u == *t) {
                    *df.entry(t.as_str()).or_default() += 1;
                }
            }
        }
        let n = self.docs.len() as f64;
        let avg_len = self.docs.iter().map(|d| d.text.len()).sum::<usize>() as f64 / n.max(1.0);

        let mut scored: Vec<(String, f64, String)> = self
            .docs
            .iter()
            .map(|d| {
                let tokens = Self::tokenize(&d.text);
                let len = tokens.len() as f64;
                let mut tf: HashMap<&str, u32> = HashMap::new();
                for t in &tokens {
                    if let Some(qt) = q_terms.iter().find(|qt| qt == &t) {
                        *tf.entry(qt.as_str()).or_default() += 1;
                    }
                }
                let mut score = 0.0;
                for (t, f) in tf {
                    let idf = ((n - df.get(t).copied().unwrap_or(0) as f64 + 0.5)
                        / (df.get(t).copied().unwrap_or(0) as f64 + 0.5)
                        + 1.0)
                        .ln();
                    let tf_norm =
                        (f as f64 * 2.2) / (f as f64 + 1.2 * (0.25 + 0.75 * len / avg_len));
                    score += idf * tf_norm;
                }
                // Temporal decay по полу-периоду 30 дней.
                let age_days = now.saturating_sub(d.time_unix) as f64 / 86_400.0;
                score *= 0.5f64.powf(age_days / HALF_LIFE_DAYS);
                let snippet: String = d.text.chars().take(180).collect();
                (d.id.clone(), score, snippet)
            })
            .filter(|(_, s, _)| *s > 0.0)
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);
        scored
    }

    /// Кристаллизация: сигнатура патча = цель + набор видов операций.
    /// Если одна сигнатура встречается ≥ `min_count` раз в принятых шагах —
    /// это кандидат на детерминированный скрипт/оракул.
    pub fn crystallize(&self, min_count: usize) -> Vec<String> {
        let mut sig_count: HashMap<String, usize> = HashMap::new();
        for d in &self.docs {
            if d.state != SintState::Accepted && d.state != SintState::Draft {
                continue;
            }
            if let Some(sig) = patch_signature(&d.text) {
                *sig_count.entry(sig).or_default() += 1;
            }
        }
        let mut out: Vec<String> = sig_count
            .into_iter()
            .filter(|(_, c)| *c >= min_count)
            .map(|(sig, c)| {
                format!("кристаллизация: сигнатура «{sig}» повторилась {c} раз — вынесите её в детерминированный скрипт/оракул")
            })
            .collect();
        out.sort();
        out
    }
}

/// Сигнатура патча: `target + op1,op2,…` из BREV-текста.
fn patch_signature(brev_text: &str) -> Option<String> {
    let items = sint_brev::parse(brev_text).ok()?;
    let nodes = sint_brev::patch::parse_nodes(&items).ok()?;
    let node = nodes.first()?;
    match node {
        sint_brev::Node::Patch(p) => {
            let mut kinds: Vec<&'static str> = p
                .ops
                .iter()
                .map(|op| match op {
                    sint_brev::PatchOp::Replace { .. } => "replace",
                    sint_brev::PatchOp::InsertBefore { .. } => "insert-before",
                    sint_brev::PatchOp::InsertAfter { .. } => "insert-after",
                    sint_brev::PatchOp::Delete { .. } => "delete",
                    sint_brev::PatchOp::Append { .. } => "append",
                })
                .collect();
            kinds.sort();
            Some(format!("{}:{}", p.target, kinds.join(",")))
        }
        sint_brev::Node::NewFile { path, .. } => Some(format!("{path}:new-file")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sint_eml::{Body, Part, SintMessage};

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn query_ranks_relevant_first() {
        let mut h = Historian::new();
        h.add(
            "d1",
            "разложение на простые множители solve",
            now(),
            SintState::Accepted,
        );
        h.add(
            "d2",
            "конфигурация протокола Modbus RTU",
            now(),
            SintState::Draft,
        );
        h.add(
            "d3",
            "solve: разложение числа на множители тест",
            now(),
            SintState::Accepted,
        );
        let hits = h.query("разложение множители", 2);
        assert_eq!(hits.len(), 2);
        assert_ne!(hits[0].0, "d2", "нерелевантный документ отфильтрован");
    }

    #[test]
    fn temporal_decay_lowers_old_docs() {
        let mut h = Historian::new();
        let t = now();
        h.add("новый", "solve множители", t, SintState::Accepted);
        // 120 дней назад (~4 полупериода → вес ~1/16).
        h.add(
            "старый",
            "solve множители",
            t - 120 * 86_400,
            SintState::Accepted,
        );
        let hits = h.query("solve множители", 10);
        assert_eq!(hits.len(), 2);
        let get = |id: &str| hits.iter().find(|h| h.0 == id).unwrap().1;
        assert!(
            get("новый") > get("старый"),
            "свежий документ должен весить больше"
        );
    }

    #[test]
    fn crystallize_finds_repeated_signatures() {
        let mut h = Historian::new();
        let t = now();
        for i in 0..3 {
            h.add(
                format!("p{i}"),
                "(patch (target \"out/solve.py\") (replace (find \"a\") (with \"b\")))",
                t,
                SintState::Accepted,
            );
        }
        let out = h.crystallize(3);
        assert_eq!(out.len(), 1, "сигнатура повторилась 3 раза");
        assert!(out[0].contains("out/solve.py:replace"));
    }

    #[test]
    fn index_vault_reads_messages() {
        let base = std::env::temp_dir().join(format!("sint-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        {
            let mut v = Vault::create(&base, "r-h").unwrap();
            let mut m = SintMessage::new(
                "c-x",
                SintState::Accepted,
                None,
                vec![Part::text("text/x-brev", "принято: solve множители ок")],
            );
            v.append(&mut m).unwrap();
        }
        let h = Historian::index_vault(&base).unwrap();
        let hits = h.query("solve", 3);
        assert!(!hits.is_empty(), "документ проиндексирован из ваулта");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn body_text_parts_only() {
        // Binary parts must not pollute the index.
        let m = SintMessage::new(
            "c",
            SintState::Draft,
            None,
            vec![Part::bytes("application/octet-stream", vec![1, 2, 3])],
        );
        assert_eq!(m.parts.iter().filter_map(|p| p.text_body()).count(), 0);
        let _ = Body::Text("x".to_string()); // silence unused if needed
    }
}
