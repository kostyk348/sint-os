//! BREV-clause — парсер языка клауз (референс: github.com/kostyk348/brev,
//! docs/SYNTAX.md, ветка master). Правила однозначного разбора R1–R8.
//! Оценщик — в clause_eval.rs; S-профиль (данные) — в lib.rs.

use std::collections::BTreeMap;

/// Коды ошибок — как в референсе.
#[derive(Clone, Debug, PartialEq)]
pub enum ErrorCode {
    EParse,
    EArity,
    EUnbound,
    EType,
    ERuntime,
    EIo,
    ECaps,
    EFuel,
    EDepth,
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ErrorCode::EParse => write!(f, "E-PARSE"),
            ErrorCode::EArity => write!(f, "E-ARITY"),
            ErrorCode::EUnbound => write!(f, "E-UNBOUND"),
            ErrorCode::EType => write!(f, "E-TYPE"),
            ErrorCode::ERuntime => write!(f, "E-RUNTIME"),
            ErrorCode::EIo => write!(f, "E-IO"),
            ErrorCode::ECaps => write!(f, "E-CAP"),
            ErrorCode::EFuel => write!(f, "E-FUEL"),
            ErrorCode::EDepth => write!(f, "E-DEPTH"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BrevError {
    pub code: ErrorCode,
    pub msg: String,
}

impl BrevError {
    pub fn new(code: ErrorCode, msg: impl Into<String>) -> Self {
        Self {
            code,
            msg: msg.into(),
        }
    }
    pub fn parse(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::EParse, msg)
    }
    pub fn arity(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::EArity, msg)
    }
    pub fn unbound(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::EUnbound, msg)
    }
    pub fn etype(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::EType, msg)
    }
    pub fn runtime(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ERuntime, msg)
    }
    /// try/attempt не ловят CAP/FUEL/DEPTH — иначе обработчиком обойти песочницу.
    pub fn is_uncatchable(&self) -> bool {
        matches!(
            self.code,
            ErrorCode::ECaps | ErrorCode::EFuel | ErrorCode::EDepth
        )
    }
}

impl std::fmt::Display for BrevError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.msg)
    }
}

// ━━━━━━━━━━━━━━━━ AST ━━━━━━━━━━━━━━━━

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f64),
    Str(String),
    Bool(bool),
    Nil,
    Kw(String),
    Var(String),
    /// `_` — плейсхолдер; аргумент стадии пайпа с `_` становится лямбдой (R6).
    Hole,
    /// `'expr` — цитата: данные, не вычисляются.
    Quote(Data),
    Lambda {
        params: Vec<String>,
        rest: Option<String>,
        body: Box<Expr>,
    },
    /// `if c then t else e` — обе ветки обязательны, ленивое вычисление.
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    /// Вызов именованной функции/builtin/рекорда-конструктора; арность на разборе.
    Call(String, Vec<Expr>),
    /// Бинарный оператор — синтаксис для функций add/sub/… (R7).
    Bin(String, Box<Expr>, Box<Expr>),
    Un(String, Box<Expr>),
    /// `x|f(a)|g` — значение подставляется последним аргументом (R5).
    Pipe(Box<Expr>, Vec<Expr>),
    /// `p:x` — чтение записи/словаря: (get :x p).
    Get(Box<Expr>, String),
}

impl Expr {
    /// Есть ли внутри `_` (для авто-лямбды аргумента стадии пайпа).
    pub fn has_hole(&self) -> bool {
        match self {
            Expr::Hole => true,
            Expr::If(c, t, e) => c.has_hole() || t.has_hole() || e.has_hole(),
            Expr::Call(_, args) => args.iter().any(|a| a.has_hole()),
            Expr::Bin(_, l, r) => l.has_hole() || r.has_hole(),
            Expr::Un(_, e) => e.has_hole(),
            Expr::Pipe(base, stages) => base.has_hole() || stages.iter().any(|s| s.has_hole()),
            Expr::Get(r, _) => r.has_hole(),
            Expr::Lambda { body, .. } => body.has_hole(),
            _ => false,
        }
    }
}

/// Данные (цитаты и шаблоны макросов): литералы, символы, операторы, списки.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Num(f64),
    Str(String),
    Sym(String),
    Op(String),
    List(Vec<Data>),
}

/// Элемент программы.
#[derive(Clone, Debug)]
pub enum Item {
    /// `f(x) = e [when g].` — клауза; у имени одна арность (R4).
    Clause {
        name: String,
        params: Vec<String>,
        rest: Option<String>,
        body: Expr,
        guard: Option<Expr>,
    },
    /// `name = expr.` — data-биндинг верхнего уровня.
    Binding(String, Expr),
    /// `record Point(x y).` — форма записи (словарь с полями).
    Record(String, Vec<String>),
    /// `macro unless(c t) = template.` — макрос; аргументы — формы.
    Macro {
        name: String,
        params: Vec<String>,
        template: Data,
    },
    /// `caps(:fs :proc).` — объявления эффектов.
    Caps(Vec<String>),
    /// Голое выражение (вычисляется, результат печатается как в eval).
    ExprItem(Expr),
}

// ━━━━━━━━━━━━━━━━ лексер ━━━━━━━━━━━━━━━━

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Name(String),
    Num(f64),
    Str(String),
    KwTok(String), // :keyword (и поле записи после `p:`)
    Op(String),    // + - * / % = < <= > >= | ' ` ...
    LParen,
    RParen,
    Dot,
    Backslash, // лямбда \( …
    Hole,      // _
}

pub fn lex(src: &str) -> Result<Vec<Tok>, BrevError> {
    let mut out = Vec::new();
    let mut it = src.chars().peekable();
    while let Some(&c) = it.peek() {
        match c {
            // R1: пробелы не несут смысла; # — комментарий. Запятая — отдельный
            // токен: в вызовах это шум (R8), в шаблонах макросов — unquote `,имя`.
            ' ' | '\t' | '\r' | '\n' => {
                it.next();
            }
            ',' => {
                out.push(Tok::Op(",".into()));
                it.next();
            }
            '#' => {
                while let Some(&c) = it.peek() {
                    if c == '\n' {
                        break;
                    }
                    it.next();
                }
            }
            '(' => {
                out.push(Tok::LParen);
                it.next();
            }
            ')' => {
                out.push(Tok::RParen);
                it.next();
            }
            '.' => {
                out.push(Tok::Dot);
                it.next();
            }
            '\\' => {
                out.push(Tok::Backslash);
                it.next();
            }
            ':' => {
                it.next();
                let mut s = String::new();
                while let Some(&c) = it.peek() {
                    if c.is_alphanumeric() || c == '_' || c == '-' || c == '?' {
                        s.push(c);
                        it.next();
                    } else {
                        break;
                    }
                }
                if s.is_empty() {
                    return Err(BrevError::parse("«:» без ключевого слова"));
                }
                out.push(Tok::KwTok(s));
            }
            '"' => {
                it.next();
                let mut s = String::new();
                loop {
                    match it.next() {
                        None => return Err(BrevError::parse("строка не закрыта")),
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some('"') => s.push('"'),
                            Some('\\') => s.push('\\'),
                            other => {
                                return Err(BrevError::parse(format!(
                                    "неизвестный escape \\{other:?}"
                                )))
                            }
                        },
                        Some(c) => s.push(c),
                    }
                }
                out.push(Tok::Str(s));
            }
            '\'' => {
                out.push(Tok::Op("'".into()));
                it.next();
            }
            '`' => {
                out.push(Tok::Op("`".into()));
                it.next();
            }
            '_' => {
                out.push(Tok::Hole);
                it.next();
            }
            '+' | '-' | '*' | '/' | '%' | '<' | '>' | '=' | '|' => {
                let mut op = String::new();
                op.push(c);
                it.next();
                if matches!(c, '<' | '>') && it.peek() == Some(&'=') {
                    op.push('=');
                    it.next();
                } else if c == '=' && it.peek() == Some(&'=') {
                    op.push('=');
                    it.next();
                } else if c == '|' && it.peek() == Some(&'|') {
                    // «||» не входит в грамматику — трактуем как два пайпа
                }
                out.push(Tok::Op(op));
            }
            c if c.is_ascii_digit() => {
                let mut s = String::new();
                let mut dots = 0;
                while let Some(&c) = it.peek() {
                    if c.is_ascii_digit() {
                        s.push(c);
                        it.next();
                    } else if c == '.' && dots == 0 {
                        // десятичная точка только если после неё цифра
                        let mut probe = it.clone();
                        probe.next();
                        if probe.peek().map_or(false, |d| d.is_ascii_digit()) {
                            s.push(c);
                            it.next();
                            dots += 1;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                let n: f64 = s
                    .parse()
                    .map_err(|_| BrevError::parse(format!("плохое число «{s}»")))?;
                out.push(Tok::Num(n));
            }
            c if c.is_alphabetic() => {
                let mut s = String::new();
                while let Some(&c) = it.peek() {
                    if c.is_alphanumeric() || c == '_' || c == '-' || c == '?' || c == '!' {
                        s.push(c);
                        it.next();
                    } else {
                        break;
                    }
                }
                out.push(Tok::Name(s));
            }
            other => {
                return Err(BrevError::parse(format!("неожиданный символ «{other}»")));
            }
        }
    }
    Ok(out)
}

// ━━━━━━━━━━━━━━━━ builtins: арности ━━━━━━━━━━━━━━━━

/// (имя, арность); -1 — минимум 1 аргумент (вариадик), -2 — минимум 2.
pub const BUILTINS: &[(&str, i32)] = &[
    // R7: операторы как функции
    ("add", 2),
    ("sub", 2),
    ("mul", 2),
    ("div", 2),
    ("mod", 2),
    ("eq", 2),
    ("lt", 2),
    ("gt", 2),
    ("le", 2),
    ("ge", 2),
    // коллекции/словари (порядок вставки — детерминизм)
    ("len", 1),
    ("get", 2),
    ("set", 3),
    ("has", 2),
    ("del", 2),
    ("keys", 1),
    ("vals", 1),
    ("dict", -2),
    ("range", 2),
    ("map", 2),
    ("filter", 2),
    ("reduce", 3),
    ("first", 1),
    ("restf", 1),
    ("cons", 2),
    // строки
    ("format", -2),
    ("prn", -1),
    ("println", -1),
    ("upper", 1),
    ("lower", 1),
    ("contains", 2),
    ("trim", 1),
    ("split", 2),
    ("join", 2),
    ("chars", 1),
    // эффекты (гейтятся caps)
    ("read", 1),
    ("write", 2),
    ("append", 2),
    ("exec", -1),
    // пути
    ("path_join", 2),
    ("dirname", 1),
    ("basename", 1),
    // JSON и служебные
    ("json_parse", 1),
    ("json_print", 1),
    ("type", 1),
    ("str", 1),
    ("num", 1),
    ("abs", 1),
    ("floor", 1),
    ("ceil", 1),
    // try/attempt (E-CAP/E-FUEL/E-DEPTH не ловят — см. eval)
    ("try", 2),
    ("attempt", 1),
];

pub fn builtin_arity(name: &str) -> Option<i32> {
    BUILTINS.iter().find(|(n, _)| *n == name).map(|(_, a)| *a)
}

// ━━━━━━━━━━━━━━━━ парсер ━━━━━━━━━━━━━━━━

pub struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    /// Арности клауз/рекордов (R2 требует их до разбора тел).
    pub arities: BTreeMap<String, usize>,
    /// Имена с rest-параметром (вариадик): арностное закрытие не применяется.
    pub variadic: std::collections::BTreeSet<String>,
    /// Поля рекордов.
    pub records: BTreeMap<String, Vec<String>>,
    /// Арности макросов.
    pub macros: BTreeMap<String, usize>,
}

/// Попытка увидеть «голову» клауза/макроса/рекорда: NAME ( params… ) —
/// только имена и «...» внутри; иначе это вызов, а не заголовок.
fn try_head(toks: &[Tok], i: usize) -> Option<(String, usize, usize, bool)> {
    if !matches!(toks.get(i), Some(Tok::Name(_))) || toks.get(i + 1) != Some(&Tok::LParen) {
        return None;
    }
    let name = match &toks[i] {
        Tok::Name(n) => n.clone(),
        _ => unreachable!(),
    };
    let mut j = i + 2;
    let mut count = 0usize;
    let mut rest = false;
    loop {
        match toks.get(j) {
            Some(Tok::RParen) => return Some((name, count, j + 1, rest)),
            Some(Tok::Name(_)) => {
                count += 1;
                j += 1;
                // rest-маркер: три точки подряд
                if matches!(toks.get(j), Some(Tok::Dot))
                    && matches!(toks.get(j + 1), Some(Tok::Dot))
                    && matches!(toks.get(j + 2), Some(Tok::Dot))
                {
                    rest = true;
                    j += 3;
                }
            }
            _ => return None,
        }
    }
}

impl Parser {
    fn new(toks: Vec<Tok>) -> Parser {
        Parser {
            toks,
            pos: 0,
            arities: Default::default(),
            variadic: Default::default(),
            records: Default::default(),
            macros: Default::default(),
        }
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn eat_op(&mut self, op: &str) -> bool {
        if self.peek() == Some(&Tok::Op(op.into())) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn eat_dot(&mut self) -> Result<(), BrevError> {
        if self.peek() == Some(&Tok::Dot) {
            self.pos += 1;
            Ok(())
        } else {
            Err(BrevError::parse(format!(
                "ожидается «.» — единственный обязательный закрывающий символ (R1), получено {:?}",
                self.peek()
            )))
        }
    }
    fn ident(&mut self) -> Result<String, BrevError> {
        match self.next() {
            Some(Tok::Name(n)) => Ok(n),
            other => Err(BrevError::parse(format!(
                "ожидается имя, получено {other:?}"
            ))),
        }
    }

    /// Первый проход: арности клауз/рекордов/макросов (R2/R4). Вызовы в телах
    /// сканируются безвредно: регистрация только когда за «)» следует «=».
    fn collect_arities(&mut self) -> Result<(), BrevError> {
        let mut i = 0usize;
        while i < self.toks.len() {
            // record Name(fields...).
            if matches!(&self.toks[i], Tok::Name(n) if n == "record")
                && matches!(self.toks.get(i + 1), Some(Tok::Name(_)))
            {
                if let Some((name, count, after, _)) = try_head(&self.toks, i + 1) {
                    let mut fields = Vec::new();
                    let mut j = i + 2;
                    while j < after - 1 {
                        if let Tok::Name(f) = &self.toks[j] {
                            fields.push(f.clone());
                        }
                        j += 1;
                    }
                    self.records.insert(name.clone(), fields.clone());
                    self.arities.insert(name, count);
                    i = after;
                    continue;
                }
            }
            // macro Name(params...) = template.
            if matches!(&self.toks[i], Tok::Name(n) if n == "macro")
                && matches!(self.toks.get(i + 1), Some(Tok::Name(_)))
            {
                if let Some((name, count, after, _)) = try_head(&self.toks, i + 1) {
                    self.macros.insert(name, count);
                    // пропустить шаблон `( … )` c учётом глубины, затем «.»
                    let mut j = after;
                    if matches!(self.toks.get(j), Some(Tok::Op(o)) if o == "`") {
                        j += 1;
                    }
                    let mut depth = 0i32;
                    while j < self.toks.len() {
                        match &self.toks[j] {
                            Tok::LParen => depth += 1,
                            Tok::RParen => {
                                depth -= 1;
                                if depth == 0 {
                                    j += 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
            // caps(...).
            if matches!(&self.toks[i], Tok::Name(n) if n == "caps")
                && self.toks.get(i + 1) == Some(&Tok::LParen)
            {
                let mut j = i + 2;
                while j < self.toks.len() && self.toks[j] != Tok::RParen {
                    j += 1;
                }
                i = j + 1;
                continue;
            }
            if let Some((name, count, after, rest)) = try_head(&self.toks, i) {
                let is_def = matches!(self.toks.get(after), Some(Tok::Op(o)) if o == "=");
                if is_def && !self.arities.contains_key(&name) {
                    if rest {
                        self.variadic.insert(name.clone());
                        self.arities.insert(name, count);
                    } else {
                        self.arities.insert(name, count);
                    }
                }
                i = after;
                continue;
            }
            i += 1;
        }
        Ok(())
    }

    pub fn parse_program(&mut self) -> Result<Vec<Item>, BrevError> {
        self.collect_arities()?;
        let mut items = Vec::new();
        loop {
            match self.peek().cloned() {
                None => break,
                Some(Tok::Name(n))
                    if n == "caps" && self.toks.get(self.pos + 1) == Some(&Tok::LParen) =>
                {
                    self.pos += 2;
                    let mut caps = Vec::new();
                    while self.peek() != Some(&Tok::RParen) && self.peek().is_some() {
                        if let Some(Tok::KwTok(k)) = self.next() {
                            caps.push(k);
                        }
                    }
                    self.next(); // ')'
                    self.eat_dot()?;
                    items.push(Item::Caps(caps));
                }
                Some(Tok::Name(n))
                    if n == "record"
                        && matches!(self.toks.get(self.pos + 1), Some(Tok::Name(_))) =>
                {
                    self.pos += 1;
                    let rname = self.ident()?;
                    if self.next() != Some(Tok::LParen) {
                        return Err(BrevError::parse("record: ожидалась «(»"));
                    }
                    let mut fields = Vec::new();
                    loop {
                        match self.peek() {
                            Some(Tok::RParen) => {
                                self.pos += 1;
                                break;
                            }
                            Some(Tok::Name(_)) => fields.push(self.ident()?),
                            other => {
                                return Err(BrevError::parse(format!(
                                    "record {rname}: неожиданный токен {other:?}"
                                )))
                            }
                        }
                    }
                    self.eat_dot()?;
                    items.push(Item::Record(rname.clone(), fields.clone()));
                }
                Some(Tok::Name(n))
                    if n == "macro"
                        && matches!(self.toks.get(self.pos + 1), Some(Tok::Name(_))) =>
                {
                    self.pos += 1;
                    let mname = self.ident()?;
                    if self.next() != Some(Tok::LParen) {
                        return Err(BrevError::parse("macro: ожидалась «(»"));
                    }
                    let mut params = Vec::new();
                    loop {
                        match self.peek() {
                            Some(Tok::RParen) => {
                                self.pos += 1;
                                break;
                            }
                            Some(Tok::Name(_)) => params.push(self.ident()?),
                            other => {
                                return Err(BrevError::parse(format!(
                                    "macro {mname}: неожиданный токен {other:?}"
                                )))
                            }
                        }
                    }
                    if self.next() != Some(Tok::Op("=".into())) {
                        return Err(BrevError::parse("macro: ожидался «=»"));
                    }
                    let template = self.parse_template()?;
                    self.eat_dot()?;
                    self.macros.insert(mname.clone(), params.len());
                    items.push(Item::Macro {
                        name: mname,
                        params,
                        template,
                    });
                }
                Some(Tok::Name(_)) => items.push(self.parse_name_item()?),
                Some(_) => {
                    let e = self.parse_expr()?;
                    self.eat_dot()?;
                    items.push(Item::ExprItem(e));
                }
            }
        }
        Ok(items)
    }

    /// NAME … — клауза, биндинг или голое выражение (различаем по «=»).
    fn parse_name_item(&mut self) -> Result<Item, BrevError> {
        let start = self.pos;
        let name = self.ident()?;
        let mut params = Vec::new();
        let mut rest = None;
        let mut is_call_head = false;
        if self.peek() == Some(&Tok::LParen) {
            // Look-ahead: заголовок определения — ТОЛЬКО имена (и «...» в конце)
            // до «)», за которым следует «=». Всё остальное (числа, строки,
            // вложенные вызовы) — это ВЫЗОВ: read("x"), grade(91),
            // attempt(\() …), println(format(…)) — разбираем как выражение.
            let mut j = self.pos + 1;
            let mut looks_like_def = true;
            loop {
                match self.toks.get(j) {
                    Some(Tok::Name(_)) => j += 1,
                    Some(Tok::Dot)
                        if matches!(self.toks.get(j + 1), Some(Tok::Dot))
                            && matches!(self.toks.get(j + 2), Some(Tok::Dot)) =>
                    {
                        j += 3;
                    }
                    Some(Tok::RParen) => {
                        j += 1;
                        break;
                    }
                    _ => {
                        looks_like_def = false;
                        break;
                    }
                }
            }
            if looks_like_def {
                let after = j;
                looks_like_def = matches!(self.toks.get(after), Some(Tok::Op(o)) if o == "=");
            }
            if !looks_like_def {
                self.pos = start;
                let e = self.parse_expr()?;
                self.eat_dot()?;
                return Ok(Item::ExprItem(e));
            }
            self.pos += 1;
            is_call_head = true;
            loop {
                match self.peek() {
                    Some(Tok::RParen) => {
                        self.pos += 1;
                        break;
                    }
                    Some(Tok::Name(p)) => {
                        let p = p.clone();
                        self.pos += 1;
                        if self.peek() == Some(&Tok::Dot)
                            && self.toks.get(self.pos + 1) == Some(&Tok::Dot)
                            && self.toks.get(self.pos + 2) == Some(&Tok::Dot)
                        {
                            self.pos += 3;
                            rest = Some(p);
                            if self.peek() != Some(&Tok::RParen) {
                                return Err(BrevError::parse(format!(
                                    "клауза {name}: «...» завершает список параметров"
                                )));
                            }
                            continue;
                        }
                        params.push(p);
                    }
                    other => {
                        return Err(BrevError::parse(format!(
                            "клауза {name}: неожиданный токен {other:?}"
                        )))
                    }
                }
            }
        }
        if self.peek() == Some(&Tok::Op("=".into())) {
            self.pos += 1;
            if !is_call_head {
                let e = self.parse_expr()?;
                self.eat_dot()?;
                return Ok(Item::Binding(name, e));
            }
            let body = self.parse_expr()?;
            let guard = if self.peek() == Some(&Tok::Name("when".into())) {
                self.pos += 1;
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.eat_dot()?;
            // R4: у имени одна арность; повторное объявление с другой — ошибка.
            let arity_here = params.len() + rest.is_some() as usize;
            if let Some(prev) = self.arities.get(&name) {
                if !self.variadic.contains(&name) && *prev != arity_here {
                    return Err(BrevError::parse(format!(
                        "R4: у имени «{name}» уже арность {prev}, объявлена {arity_here}"
                    )));
                }
            } else {
                self.arities.insert(name.clone(), arity_here);
                if rest.is_some() {
                    self.variadic.insert(name.clone());
                }
            }
            return Ok(Item::Clause {
                name,
                params,
                rest,
                body,
                guard,
            });
        }
        // не определение — откат и разбор как выражения
        self.pos = start;
        let e = self.parse_expr()?;
        self.eat_dot()?;
        Ok(Item::ExprItem(e))
    }

    /// Шаблон макроса: `(...)` со вставками `,имя` (уровень data).
    fn parse_template(&mut self) -> Result<Data, BrevError> {
        if self.next() != Some(Tok::Op("`".into())) {
            return Err(BrevError::parse("шаблон макроса начинается с «`»"));
        }
        self.parse_data_group()
    }

    fn parse_data_group(&mut self) -> Result<Data, BrevError> {
        if self.next() != Some(Tok::LParen) {
            return Err(BrevError::parse("шаблон — только скобочная форма"));
        }
        let mut items = Vec::new();
        loop {
            match self.peek().cloned() {
                Some(Tok::RParen) => {
                    self.pos += 1;
                    break;
                }
                Some(Tok::LParen) => items.push(self.parse_data_group()?),
                Some(Tok::Num(n)) => {
                    self.pos += 1;
                    items.push(Data::Num(n));
                }
                Some(Tok::Str(s)) => {
                    self.pos += 1;
                    items.push(Data::Str(s));
                }
                Some(Tok::KwTok(k)) => {
                    self.pos += 1;
                    items.push(Data::Sym(format!(":{k}")));
                }
                Some(Tok::Name(n)) => {
                    self.pos += 1;
                    items.push(Data::Sym(n));
                }
                Some(Tok::Op(o)) if o == "," => {
                    self.pos += 1;
                    // ,имя — вставка формы из вызова
                    match self.next() {
                        Some(Tok::Name(n)) => items.push(Data::Sym(format!(",{n}"))),
                        Some(Tok::LParen) => {
                            // ,(форма) — вставка группы
                            self.pos -= 1;
                            let g = self.parse_data_group()?;
                            items.push(Data::List(vec![Data::Sym(",".into()), g]));
                        }
                        other => {
                            return Err(BrevError::parse(format!(
                                "вставка «,» без имени: {other:?}"
                            )))
                        }
                    }
                }
                Some(Tok::Op(o)) => {
                    self.pos += 1;
                    items.push(Data::Op(o));
                }
                other => {
                    return Err(BrevError::parse(format!(
                        "шаблон: неожиданный токен {other:?}"
                    )))
                }
            }
        }
        Ok(Data::List(items))
    }

    // ── лестница выражений (SYNTAX.md) ──

    fn parse_expr(&mut self) -> Result<Expr, BrevError> {
        self.parse_pipe()
    }

    fn parse_pipe(&mut self) -> Result<Expr, BrevError> {
        let base = self.parse_orx()?;
        let mut stages = Vec::new();
        while self.eat_op("|") {
            stages.push(self.parse_orx()?);
        }
        if stages.is_empty() {
            Ok(base)
        } else {
            Ok(Expr::Pipe(Box::new(base), stages))
        }
    }

    fn parse_orx(&mut self) -> Result<Expr, BrevError> {
        let mut l = self.parse_andx()?;
        while self.peek() == Some(&Tok::Name("or".into())) {
            self.pos += 1;
            let r = self.parse_andx()?;
            l = Expr::Call("or2".into(), vec![l, r]);
        }
        Ok(l)
    }

    fn parse_andx(&mut self) -> Result<Expr, BrevError> {
        let mut l = self.parse_cmp()?;
        while self.peek() == Some(&Tok::Name("and".into())) {
            self.pos += 1;
            let r = self.parse_cmp()?;
            l = Expr::Call("and2".into(), vec![l, r]);
        }
        Ok(l)
    }

    fn parse_cmp(&mut self) -> Result<Expr, BrevError> {
        let l = self.parse_add()?;
        let op = match self.peek().cloned() {
            Some(Tok::Op(o))
                if o == "=" || o == "==" || o == "<" || o == "<=" || o == ">" || o == ">=" =>
            {
                self.next();
                match o.as_str() {
                    "==" | "=" => "eq",
                    "<" => "lt",
                    "<=" => "le",
                    ">" => "gt",
                    ">=" => "ge",
                    _ => unreachable!(),
                }
            }
            _ => return Ok(l),
        };
        let r = self.parse_add()?;
        Ok(Expr::Call(op.into(), vec![l, r]))
    }

    fn parse_add(&mut self) -> Result<Expr, BrevError> {
        let mut l = self.parse_mul()?;
        loop {
            let op = match self.peek().cloned() {
                Some(Tok::Op(o)) if o == "+" || o == "-" => {
                    self.next();
                    o
                }
                _ => break,
            };
            let r = self.parse_mul()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_mul(&mut self) -> Result<Expr, BrevError> {
        let mut l = self.parse_un()?;
        loop {
            let op = match self.peek().cloned() {
                Some(Tok::Op(o)) if o == "*" || o == "/" || o == "%" => {
                    self.next();
                    o
                }
                _ => break,
            };
            let r = self.parse_un()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_un(&mut self) -> Result<Expr, BrevError> {
        if self.eat_op("-") {
            let e = self.parse_un()?;
            return Ok(Expr::Un("-".into(), Box::new(e)));
        }
        if self.peek() == Some(&Tok::Name("not".into())) {
            self.pos += 1;
            let e = self.parse_un()?;
            return Ok(Expr::Call("not".into(), vec![e]));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr, BrevError> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Num(n)),
            Some(Tok::Str(s)) => Ok(Expr::Str(s)),
            Some(Tok::KwTok(k)) => Ok(Expr::Kw(k)),
            Some(Tok::Hole) => Ok(Expr::Hole),
            Some(Tok::Op(o)) if o == "'" || o == "`" => {
                let d = self.parse_data_group_or_atom()?;
                Ok(Expr::Quote(d))
            }
            Some(Tok::Backslash) => {
                if self.next() != Some(Tok::LParen) {
                    return Err(BrevError::parse("лямбда: ожидалась «(» после «\\»"));
                }
                let mut params = Vec::new();
                loop {
                    match self.peek() {
                        Some(Tok::RParen) => {
                            self.pos += 1;
                            break;
                        }
                        Some(Tok::Name(_)) => params.push(self.ident()?),
                        other => return Err(BrevError::parse(format!("лямбда: токен {other:?}"))),
                    }
                }
                let body = self.parse_expr()?;
                Ok(Expr::Lambda {
                    params,
                    rest: None,
                    body: Box::new(body),
                })
            }
            Some(Tok::LParen) => {
                let e = self.parse_expr()?;
                if self.next() != Some(Tok::RParen) {
                    return Err(BrevError::parse("группа: ожидалась «)»"));
                }
                Ok(e)
            }
            Some(Tok::Name(n)) => {
                match n.as_str() {
                    "true" => return Ok(Expr::Bool(true)),
                    "false" => return Ok(Expr::Bool(false)),
                    "nil" => return Ok(Expr::Nil),
                    "if" => {
                        let c = self.parse_expr()?;
                        if self.next() != Some(Tok::Name("then".into())) {
                            return Err(BrevError::parse("if: ожидалось «then»"));
                        }
                        let t = self.parse_expr()?;
                        if self.next() != Some(Tok::Name("else".into())) {
                            return Err(BrevError::parse("if: ожидалось «else»"));
                        }
                        let e = self.parse_expr()?;
                        return Ok(Expr::If(Box::new(c), Box::new(t), Box::new(e)));
                    }
                    "when" | "then" | "else" | "and" | "or" | "macro" | "record" | "caps" => {
                        return Err(BrevError::parse(format!(
                            "ключевое слово «{n}» не может начинать выражение"
                        )));
                    }
                    _ => {}
                }
                // вызов: f(...) с явной скобкой ИЛИ арностное закрытие (R2/R3)
                let mut args = Vec::new();
                if self.peek() == Some(&Tok::LParen) {
                    self.pos += 1;
                    let fixed_arity = self.fixed_arity(&n);
                    loop {
                        // R8: запятая между аргументами — шум
                        while self.peek() == Some(&Tok::Op(",".into())) {
                            self.pos += 1;
                        }
                        if self.peek() == Some(&Tok::RParen) {
                            self.pos += 1;
                            break;
                        }
                        if let Some(a) = fixed_arity {
                            if args.len() == a {
                                // арностное закрытие: скобка опциональна (R2)
                                if self.peek() == Some(&Tok::RParen) {
                                    self.pos += 1;
                                }
                                break;
                            }
                            if args.len() > a {
                                return Err(BrevError::arity(format!(
                                    "{n}: ожидается {a} аргументов, получено {}",
                                    args.len()
                                )));
                            }
                        } else if !self.variadic.contains(&n)
                            && builtin_arity(&n).is_none()
                            && args.len() >= 1
                        {
                            // неизвестное имя с продолжением токенов — это не вызов;
                            // арностного закрытия нет — ошибка парсинга
                            return Err(BrevError::parse(format!(
                                "неизвестная арность «{n}» — вызов не закрыт"
                            )));
                        }
                        args.push(self.parse_expr()?);
                        while self.peek() == Some(&Tok::Op(",".into())) {
                            self.pos += 1;
                        }
                        if let Some(a) = fixed_arity {
                            if args.len() == a && self.peek() == Some(&Tok::RParen) {
                                self.pos += 1;
                                break;
                            }
                        }
                        if self.peek() == Some(&Tok::RParen) {
                            self.pos += 1;
                            break;
                        }
                    }
                }
                // чтение поля: p:x (композируется: p:x + p:y)
                if let Some(Tok::KwTok(field)) = self.peek().cloned() {
                    self.pos += 1;
                    return Ok(Expr::Get(Box::new(call_of(n, args)), field));
                }
                Ok(call_of(n, args))
            }
            other => Err(BrevError::parse(format!("выражение: токен {other:?}"))),
        }
    }

    fn parse_data_group_or_atom(&mut self) -> Result<Data, BrevError> {
        if self.peek() == Some(&Tok::LParen) {
            self.parse_data_group()
        } else {
            match self.next() {
                Some(Tok::Num(n)) => Ok(Data::Num(n)),
                Some(Tok::Str(s)) => Ok(Data::Str(s)),
                Some(Tok::Name(n)) => Ok(Data::Sym(n)),
                Some(Tok::KwTok(k)) => Ok(Data::Sym(format!(":{k}"))),
                Some(Tok::Op(o)) => Ok(Data::Op(o)),
                other => Err(BrevError::parse(format!("цитата: {other:?}"))),
            }
        }
    }

    /// Фиксированная арность вызова: рекорды > макросы > клаузы > builtins.
    /// Вариадик и вариадик-builtin → None (арностное закрытие не применяется).
    fn fixed_arity(&self, name: &str) -> Option<usize> {
        if self.variadic.contains(name) {
            return None;
        }
        if let Some(fields) = self.records.get(name) {
            return Some(fields.len());
        }
        if let Some(a) = self.macros.get(name) {
            return Some(*a);
        }
        if let Some(a) = self.arities.get(name) {
            return Some(*a);
        }
        match builtin_arity(name) {
            Some(a) if a >= 0 => Some(a as usize),
            _ => None,
        }
    }
}

fn call_of(name: String, args: Vec<Expr>) -> Expr {
    if args.is_empty() {
        Expr::Var(name)
    } else {
        Expr::Call(name, args)
    }
}

/// Разобрать исходник BREV-clause.
pub fn parse_program(src: &str) -> Result<Vec<Item>, BrevError> {
    let toks = lex(src)?;
    let mut p = Parser::new(toks);
    p.parse_program()
}
