//! sint-brev — парсер и принтер BREV (компактные S-выражения) для SINT-OS.
//!
//! Принципы (по ТЗ §4.1): никаких «разговоров» — только структура. Парсер
//! возвращает краткую диагностику с координатами (строка/колонка), чтобы
//! воркер мог исправить синтаксис, не тратя семантический шаг цикла.
//!
//! Гарантии: для канонического вывода `print_all(parse(print(v))) == print(v)`.

pub mod clause;
pub mod clause_eval;
pub mod patch;

pub use patch::{
    apply as apply_ops, parse_nodes, parse_nodes_from_src, Node, PatchError, PatchErrorKind,
    PatchOp, PatchPlan,
};

use std::fmt;

/// Узел BREV-дерева.
#[derive(Clone, Debug, PartialEq)]
pub enum Brev {
    /// Голый атом: `foo`, `-42`, `x-1`.
    Atom(String),
    /// Строка в кавычках: `"текст"`.
    Str(String),
    /// Число (атом, распознанный как число при парсинге).
    Num(f64),
    /// Список: `(a b (c))`.
    List(Vec<Brev>),
}

/// Ошибка разбора BREV с координатами.
#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ошибка BREV @{}:{}: {}", self.line, self.col, self.msg)
    }
}
impl std::error::Error for ParseError {}

/// Разбор исходника BREV в список узлов верхнего уровня.
pub fn parse(src: &str) -> Result<Vec<Brev>, ParseError> {
    let mut p = Parser {
        chars: src.chars().collect(),
        pos: 0,
        line: 1,
        col: 1,
    };
    let mut out = Vec::new();
    loop {
        p.skip_ws();
        if p.eof() {
            break;
        }
        out.push(p.value()?);
    }
    Ok(out)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    col: usize,
}

impl Parser {
    fn eof(&self) -> bool {
        self.pos >= self.chars.len()
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }
    fn err(&self, msg: impl Into<String>) -> ParseError {
        ParseError {
            line: self.line,
            col: self.col,
            msg: msg.into(),
        }
    }
    fn skip_ws(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some(';') => {
                    while let Some(c) = self.bump() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn value(&mut self) -> Result<Brev, ParseError> {
        match self.peek() {
            Some('(') => {
                self.bump();
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    match self.peek() {
                        Some(')') => {
                            self.bump();
                            return Ok(Brev::List(items));
                        }
                        None => return Err(self.err("не закрыта скобка «(»")),
                        _ => items.push(self.value()?),
                    }
                }
            }
            Some(')') => Err(self.err("лишняя закрывающая скобка «)»")),
            Some('"') => {
                self.bump();
                let mut s = String::new();
                loop {
                    match self.bump() {
                        None => return Err(self.err("незакрытая строка")),
                        Some('"') => return Ok(Brev::Str(s)),
                        Some('\\') => match self.bump() {
                            None => return Err(self.err("незакрытая строка после «\\»")),
                            Some(e) => {
                                s.push(match e {
                                    'n' => '\n',
                                    't' => '\t',
                                    'r' => '\r',
                                    '"' => '"',
                                    '\\' => '\\',
                                    other => other,
                                });
                            }
                        },
                        Some(c) => s.push(c),
                    }
                }
            }
            Some(_) => {
                let mut tok = String::new();
                while let Some(c) = self.peek() {
                    if c.is_whitespace() || c == '(' || c == ')' || c == '"' || c == ';' {
                        break;
                    }
                    tok.push(c);
                    self.bump();
                }
                if looks_numeric(&tok) {
                    if let Ok(n) = tok.parse::<f64>() {
                        return Ok(Brev::Num(n));
                    }
                }
                Ok(Brev::Atom(tok))
            }
            None => Err(self.err("пустой ввод")),
        }
    }
}

fn looks_numeric(tok: &str) -> bool {
    let mut it = tok.chars();
    match it.next() {
        Some(c) if c.is_ascii_digit() => true,
        Some('-') | Some('+') => it.next().map_or(false, |c| c.is_ascii_digit()),
        _ => false,
    }
}

/// Печать одного узла (компактная каноническая форма).
pub fn print(v: &Brev) -> String {
    match v {
        Brev::Atom(a) => a.clone(),
        Brev::Str(s) => quote(s),
        Brev::Num(n) => print_num(*n),
        Brev::List(items) => {
            let inner: Vec<String> = items.iter().map(print).collect();
            format!("({})", inner.join(" "))
        }
    }
}

/// Печать нескольких узлов верхнего уровня (по одному на строку).
pub fn print_all(vs: &[Brev]) -> String {
    vs.iter().map(print).collect::<Vec<_>>().join("\n")
}

fn print_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Brev {
    /// Атом как `&str`, если узел — атом.
    pub fn atom(&self) -> Option<&str> {
        match self {
            Brev::Atom(a) => Some(a),
            _ => None,
        }
    }
    /// Содержимое строки, если узел — строка.
    pub fn text(&self) -> Option<&str> {
        match self {
            Brev::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Brev::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn list(&self) -> Option<&[Brev]> {
        match self {
            Brev::List(v) => Some(v),
            _ => None,
        }
    }
    /// Голова списка, если список начинается с атома (`(pytest "f")` → `pytest`).
    pub fn head(&self) -> Option<&str> {
        self.list().and_then(|l| l.first()).and_then(|b| b.atom())
    }
}

/// Значение пары `(key value)` внутри списка: `(goal "...")` → значение.
pub fn key<'a>(l: &'a [Brev], k: &str) -> Option<&'a Brev> {
    l.windows(2)
        .find(|w| w[0].atom() == Some(k))
        .map(|w| &w[1])
}

/// Строковое значение пары `(key "...")` (Str или Atom).
pub fn key_str(l: &[Brev], k: &str) -> Option<String> {
    key(l, k).and_then(|b| match b {
        Brev::Str(s) => Some(s.clone()),
        Brev::Atom(a) => Some(a.clone()),
        _ => None,
    })
}

/// Числовое значение пары `(key n)`.
pub fn key_num(l: &[Brev], k: &str) -> Option<f64> {
    key(l, k).and_then(|b| b.num())
}

/// Список-значение пары `(key (...))`.
pub fn key_list<'a>(l: &'a [Brev], k: &str) -> Option<&'a [Brev]> {
    key(l, k).and_then(|b| b.list())
}

/// Вложенная секция: первый подсписок с головой-атомом `k`, т.е. `(k …)`
/// внутри списка. Основной способ навигации по контрактам:
/// `(contract (id "x") (goal "…"))` → `section(l, "id")` вернёт `(id "x")`.
pub fn section<'a>(l: &'a [Brev], k: &str) -> Option<&'a [Brev]> {
    l.iter().find_map(|v| {
        let s = v.list()?;
        if s.first()?.atom() == Some(k) {
            Some(s)
        } else {
            None
        }
    })
}

/// Строковое значение вложенной секции `(k "…")`.
pub fn section_str(l: &[Brev], k: &str) -> Option<String> {
    section(l, k)
        .and_then(|s| s.get(1))
        .and_then(|v| match v {
            Brev::Str(s) | Brev::Atom(s) => Some(s.clone()),
            _ => None,
        })
}

/// Числовое значение вложенной секции `(k n)`.
pub fn section_num(l: &[Brev], k: &str) -> Option<f64> {
    section(l, k).and_then(|s| s.get(1)).and_then(|v| v.num())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_print_roundtrip() {
        let src = r#"(contract (id "demo")
  ; комментарий
  (goal "Разложить число") (budget (max-steps 12) (max-tokens 20000)))"#;
        let items = parse(src).expect("парсинг");
        assert_eq!(items.len(), 1);
        let body = items[0].list().unwrap();
        assert_eq!(body[0].atom(), Some("contract"));
        let id = section_str(body, "id").unwrap();
        assert_eq!(id, "demo");
        let budget = section(body, "budget").unwrap();
        assert_eq!(section_num(budget, "max-steps"), Some(12.0));

        let rt = print_all(&items);
        let items2 = parse(&rt).expect("повторный парсинг");
        assert_eq!(print_all(&items2), rt, "канонический round-trip");
    }

    #[test]
    fn strings_and_escapes() {
        let items = parse(r#"(x "a\"b\\c\nd\te")"#).unwrap();
        let inner = key_str(items[0].list().unwrap(), "x").unwrap();
        assert_eq!(inner, "a\"b\\c\nd\te");
        assert_eq!(print(&Brev::Str(inner)), r#""a\"b\\c\nd\te""#);
    }

    #[test]
    fn numbers_and_atoms() {
        let items = parse("a -42 +3.5 (n 7) ; хвост").unwrap();
        assert_eq!(items[0], Brev::Atom("a".into()));
        assert_eq!(items[1], Brev::Num(-42.0));
        assert_eq!(items[2], Brev::Num(3.5));
        let l = items[3].list().unwrap();
        assert_eq!(key_num(l, "n"), Some(7.0));
    }

    #[test]
    fn diagnostics_have_coordinates() {
        let e = parse("(a (b))\n  (\"x").unwrap_err();
        assert_eq!(e.line, 2);
        assert!(e.msg.contains("незакрытая строка"), "msg={}", e.msg);
        let e2 = parse("(a))").unwrap_err();
        assert!(e2.msg.contains("лишняя"), "msg={}", e2.msg);
    }

    #[test]
    fn cyrillic_atoms_and_columns() {
        let items = parse("(цель тест-1)").unwrap();
        let l = items[0].list().unwrap();
        assert_eq!(l[0].atom(), Some("цель"));
        assert_eq!(l[1].atom(), Some("тест-1"));
    }

    #[test]
    fn helpers_head() {
        let items = parse("(pytest \"tests/t.py\")").unwrap();
        assert_eq!(items[0].head(), Some("pytest"));
    }
}
