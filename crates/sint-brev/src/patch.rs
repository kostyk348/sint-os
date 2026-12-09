//! Язык патчей BREV: детерминированные правки артефактов.
//!
//! Формы:
//! ```text
//! (patch (target "out/solve.py")
//!   (replace (find "СТАРЫЙ ФРАГМЕНТ") (with "НОВЫЙ ФРАГМЕНТ"))
//!   (insert-before (marker "МЕТКА") (text "ВСТАВКА"))
//!   (insert-after (marker "МЕТКА") (text "ВСТАВКА"))
//!   (delete (find "ФРАГМЕНТ"))
//!   (append (text "ХВОСТ")))
//! (new-file (path "out/lib.py") (content "…"))
//! ```
//! `replace`/`delete` требуют ровно одно вхождение: детерминизм важнее
//! удобства — «многократное вхождение» это ошибка, а не угадывание.

use crate::{Brev, ParseError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchErrorKind {
    NotFound,
    MultipleMatches,
    InvalidOp,
    Parse,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PatchError {
    pub kind: PatchErrorKind,
    pub msg: String,
}

impl PatchError {
    pub fn new(kind: PatchErrorKind, msg: impl Into<String>) -> Self {
        Self {
            kind,
            msg: msg.into(),
        }
    }
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ошибка патча [{:?}]: {}", self.kind, self.msg)
    }
}
impl std::error::Error for PatchError {}

/// Одна правка содержимого файла.
#[derive(Clone, Debug, PartialEq)]
pub enum PatchOp {
    Replace { find: String, with: String },
    InsertBefore { marker: String, text: String },
    InsertAfter { marker: String, text: String },
    Delete { find: String },
    Append { text: String },
}

/// План правок конкретного файла.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchPlan {
    pub target: String,
    pub ops: Vec<PatchOp>,
}

/// Разобранный узел патч-уровня.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Patch(PatchPlan),
    NewFile { path: String, content: String },
}

/// Распознать `(patch …)` / `(new-file …)` из списка BREV-узлов.
pub fn parse_nodes(items: &[Brev]) -> Result<Vec<Node>, PatchError> {
    let mut out = Vec::new();
    for v in items {
        let l = v
            .list()
            .ok_or_else(|| PatchError::new(PatchErrorKind::Parse, "узел не список"))?;
        match l.first().and_then(|b| b.atom()) {
            Some("patch") => {
                let target = crate::section_str(&l[1..], "target").ok_or_else(|| {
                    PatchError::new(PatchErrorKind::Parse, "patch: нет (target \"…\")")
                })?;
                let mut ops = Vec::new();
                for op in &l[1..] {
                    let ol = match op.list() {
                        Some(ol) => ol,
                        None => continue,
                    };
                    match ol.first().and_then(|b| b.atom()) {
                        Some("replace") => {
                            let find = crate::section_str(ol, "find").ok_or_else(|| {
                                PatchError::new(PatchErrorKind::Parse, "replace: нет find")
                            })?;
                            let with = crate::section_str(ol, "with").ok_or_else(|| {
                                PatchError::new(PatchErrorKind::Parse, "replace: нет with")
                            })?;
                            if find.is_empty() {
                                return Err(PatchError::new(
                                    PatchErrorKind::InvalidOp,
                                    "replace: пустой find",
                                ));
                            }
                            ops.push(PatchOp::Replace { find, with });
                        }
                        Some("insert-before") => {
                            let marker = crate::section_str(ol, "marker").ok_or_else(|| {
                                PatchError::new(PatchErrorKind::Parse, "insert-before: нет marker")
                            })?;
                            let text = crate::section_str(ol, "text").unwrap_or_default();
                            ops.push(PatchOp::InsertBefore { marker, text });
                        }
                        Some("insert-after") => {
                            let marker = crate::section_str(ol, "marker").ok_or_else(|| {
                                PatchError::new(PatchErrorKind::Parse, "insert-after: нет marker")
                            })?;
                            let text = crate::section_str(ol, "text").unwrap_or_default();
                            ops.push(PatchOp::InsertAfter { marker, text });
                        }
                        Some("delete") => {
                            let find = crate::section_str(ol, "find").ok_or_else(|| {
                                PatchError::new(PatchErrorKind::Parse, "delete: нет find")
                            })?;
                            if find.is_empty() {
                                return Err(PatchError::new(
                                    PatchErrorKind::InvalidOp,
                                    "delete: пустой find",
                                ));
                            }
                            ops.push(PatchOp::Delete { find });
                        }
                        Some("append") => {
                            let text = crate::section_str(ol, "text").unwrap_or_default();
                            ops.push(PatchOp::Append { text });
                        }
                        _ => {} // (target …) и прочие служебные — пропускаем
                    }
                }
                out.push(Node::Patch(PatchPlan { target, ops }));
            }
            Some("new-file") => {
                let path = crate::section_str(l, "path").ok_or_else(|| {
                    PatchError::new(PatchErrorKind::Parse, "new-file: нет (path \"…\")")
                })?;
                let content = crate::section_str(l, "content").unwrap_or_default();
                out.push(Node::NewFile { path, content });
            }
            Some(other) => {
                return Err(PatchError::new(
                    PatchErrorKind::Parse,
                    format!("неизвестный узел патч-уровня: {other}"),
                ))
            }
            None => {
                return Err(PatchError::new(
                    PatchErrorKind::Parse,
                    "узел верхнего уровня — не список с головой-атомом",
                ))
            }
        }
    }
    Ok(out)
}

/// Применить правки к содержимому файла (последовательно, детерминированно).
pub fn apply(content: &str, ops: &[PatchOp]) -> Result<String, PatchError> {
    let mut buf = content.to_string();
    for op in ops {
        buf = match op {
            PatchOp::Replace { find, with } => {
                if find.is_empty() {
                    return Err(PatchError::new(
                        PatchErrorKind::InvalidOp,
                        "replace: пустой find",
                    ));
                }
                let n = buf.matches(find.as_str()).count();
                match n {
                    0 => {
                        return Err(PatchError::new(
                            PatchErrorKind::NotFound,
                            format!("replace: фрагмент не найден: {:?}", short(find)),
                        ))
                    }
                    1 => buf.replacen(find.as_str(), with, 1),
                    _ => {
                        return Err(PatchError::new(
                            PatchErrorKind::MultipleMatches,
                            format!("replace: {} вхождений вместо одного", n),
                        ))
                    }
                }
            }
            PatchOp::Delete { find } => {
                if find.is_empty() {
                    return Err(PatchError::new(
                        PatchErrorKind::InvalidOp,
                        "delete: пустой find",
                    ));
                }
                let n = buf.matches(find.as_str()).count();
                match n {
                    0 => {
                        return Err(PatchError::new(
                            PatchErrorKind::NotFound,
                            format!("delete: фрагмент не найден: {:?}", short(find)),
                        ))
                    }
                    1 => buf.replacen(find.as_str(), "", 1),
                    _ => {
                        return Err(PatchError::new(
                            PatchErrorKind::MultipleMatches,
                            format!("delete: {} вхождений вместо одного", n),
                        ))
                    }
                }
            }
            PatchOp::InsertBefore { marker, text } => {
                let i = buf.find(marker.as_str()).ok_or_else(|| {
                    PatchError::new(
                        PatchErrorKind::NotFound,
                        format!("insert-before: метка не найдена: {:?}", short(marker)),
                    )
                })?;
                let mut s = String::with_capacity(buf.len() + text.len());
                s.push_str(&buf[..i]);
                s.push_str(text);
                s.push_str(&buf[i..]);
                s
            }
            PatchOp::InsertAfter { marker, text } => {
                let start = buf.find(marker.as_str()).ok_or_else(|| {
                    PatchError::new(
                        PatchErrorKind::NotFound,
                        format!("insert-after: метка не найдена: {:?}", short(marker)),
                    )
                })?;
                let end = start + marker.len();
                let mut s = String::with_capacity(buf.len() + text.len());
                s.push_str(&buf[..end]);
                s.push_str(text);
                s.push_str(&buf[end..]);
                s
            }
            PatchOp::Append { text } => {
                let mut s = buf;
                s.push_str(text);
                s
            }
        };
    }
    Ok(buf)
}

fn short(s: &str) -> String {
    let mut t: String = s.chars().take(40).collect();
    if s.chars().count() > 40 {
        t.push('…');
    }
    t
}

/// Обратная печать: узел патч-уровня → BREV-текст (для журнала и Tabu-хэша).
pub fn print_nodes(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|n| match n {
            Node::Patch(p) => {
                let mut s = format!("(patch (target \"{}\")", esc(&p.target));
                for op in &p.ops {
                    s.push(' ');
                    s.push_str(&match op {
                        PatchOp::Replace { find, with } => format!(
                            "(replace (find \"{}\") (with \"{}\"))",
                            esc(find),
                            esc(with)
                        ),
                        PatchOp::InsertBefore { marker, text } => format!(
                            "(insert-before (marker \"{}\") (text \"{}\"))",
                            esc(marker),
                            esc(text)
                        ),
                        PatchOp::InsertAfter { marker, text } => format!(
                            "(insert-after (marker \"{}\") (text \"{}\"))",
                            esc(marker),
                            esc(text)
                        ),
                        PatchOp::Delete { find } => format!("(delete (find \"{}\"))", esc(find)),
                        PatchOp::Append { text } => format!("(append (text \"{}\"))", esc(text)),
                    });
                }
                s.push(')');
                s
            }
            Node::NewFile { path, content } => {
                format!(
                    "(new-file (path \"{}\") (content \"{}\"))",
                    esc(path),
                    esc(content)
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

/// Удобная обёртка: разобрать BREV-исходник и вернуть патч-узлы.
pub fn parse_nodes_from_src(src: &str) -> Result<Vec<Node>, PatchError> {
    let items = crate::parse(src)
        .map_err(|e: ParseError| PatchError::new(PatchErrorKind::Parse, format!("{e}")))?;
    parse_nodes(&items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    #[test]
    fn new_file_and_patch_parse() {
        let src = concat!(
            "(new-file (path \"a.py\") (content \"x=1\"))\n",
            "(patch (target \"a.py\") (replace (find \"x=1\") (with \"x=2\")))"
        );
        let nodes = parse_nodes_from_src(src).expect("узлы");
        assert_eq!(nodes.len(), 2);
        match &nodes[0] {
            Node::NewFile { path, content } => {
                assert_eq!(path, "a.py");
                assert_eq!(content, "x=1");
            }
            _ => panic!("ожидался NewFile"),
        }
        match &nodes[1] {
            Node::Patch(p) => {
                assert_eq!(p.target, "a.py");
                assert_eq!(p.ops.len(), 1);
            }
            _ => panic!("ожидался Patch"),
        }
    }

    #[test]
    fn apply_replace_insert_delete_append() {
        let content = "def solve(n):\n    return []\n";
        let ops = vec![
            PatchOp::Replace {
                find: "return []".into(),
                with: "return factors".into(),
            },
            PatchOp::InsertBefore {
                marker: "def solve".into(),
                text: "\"\"\"doc\"\"\"\n".into(),
            },
            PatchOp::InsertAfter {
                marker: "factors".into(),
                text: " # tail".into(),
            },
            PatchOp::Append {
                text: "\n# end\n".into(),
            },
        ];
        let out = apply(content, &ops).unwrap();
        assert!(out.starts_with("\"\"\"doc\"\"\"\ndef solve(n):"));
        assert!(out.contains("return factors # tail"));
        assert!(out.ends_with("# end\n"));
    }

    #[test]
    fn apply_errors() {
        let e = apply(
            "abc",
            &[PatchOp::Replace {
                find: "zz".into(),
                with: "x".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, PatchErrorKind::NotFound);
        let e = apply("abab", &[PatchOp::Delete { find: "ab".into() }]).unwrap_err();
        assert_eq!(e.kind, PatchErrorKind::MultipleMatches);
        let e = apply(
            "abc",
            &[PatchOp::Replace {
                find: String::new(),
                with: "x".into(),
            }],
        )
        .unwrap_err();
        assert_eq!(e.kind, PatchErrorKind::InvalidOp);
    }

    #[test]
    fn print_nodes_roundtrip() {
        let nodes = vec![Node::Patch(PatchPlan {
            target: "a.py".into(),
            ops: vec![PatchOp::Replace {
                find: "x\ny".into(),
                with: "z".into(),
            }],
        })];
        let printed = print_nodes(&nodes);
        let reparsed = parse_nodes_from_src(&printed).unwrap();
        assert_eq!(reparsed, nodes, "печать → разбор без потерь");
    }

    #[test]
    fn patch_brev_roundtrip() {
        // Патч должен проходить через parse → parse_nodes без потерь.
        let src = r#"(patch (target "f.py")
  (replace (find "a\nb") (with "c"))
  (insert-after (marker "def x") (text "\n    pass\n")))"#;
        let items = parse(src).unwrap();
        let nodes = parse_nodes(&items).unwrap();
        if let Node::Patch(p) = &nodes[0] {
            let op = &p.ops[0];
            match op {
                PatchOp::Replace { find, with } => {
                    assert_eq!(find, "a\nb");
                    assert_eq!(with, "c");
                }
                _ => panic!("не Replace"),
            }
        } else {
            panic!("не Patch");
        }
    }

    #[test]
    fn cyrillic_content() {
        let out = apply(
            "def solve(n):\n    pass\n",
            &[PatchOp::Replace {
                find: "pass".into(),
                with: "\"\"\"Разложение на множители\"\"\"".into(),
            }],
        )
        .unwrap();
        assert!(out.contains("Разложение на множители"));
    }
}
