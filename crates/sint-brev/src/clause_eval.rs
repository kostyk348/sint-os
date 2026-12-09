//! BREV-clause — оценщик (референс: github.com/kostyk348/brev).
//! Три обещания языка: детерминированные бюджеты (fuel/depth → E-FUEL/E-DEPTH,
//! не ловятся try/attempt), капабилити-гейт эффектов (caps(:fs :proc) → E-CAP),
//! ленивые ветвления (if/cond вычисляют только взятую ветку; макросы — формы).

use std::sync::mpsc;

use super::clause::{builtin_arity, parse_program, BrevError, Data, ErrorCode, Expr, Item};

/// Эффекты — единственные «выходы» языка; гейтятся caps(:fs)/caps(:proc).
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Print(String),
    Write { path: String, content: String },
    Append { path: String, content: String },
    Exec { cmd: String, args: Vec<String> },
}

/// Значения языка.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Str(String),
    Bool(bool),
    Nil,
    /// Ключевое слово `:fs`, `:proc` / поле записи.
    Kw(String),
    List(Vec<Value>),
    /// Словарь с порядком вставки (детерминизм, как в референсе).
    Dict(Vec<(Value, Value)>),
    /// Имя встроенной функции как значение (R7: `reduce(add 0 xs)`).
    Builtin(String),
    /// Замыкание: params + опциональный rest + тело + лексический env.
    Closure {
        params: Vec<String>,
        rest: Option<String>,
        body: Box<Expr>,
        env: Vec<(String, Value)>,
    },
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    write!(f, "{}", *n as i64)
                } else {
                    write!(f, "{n}")
                }
            }
            Value::Str(s) => write!(f, "\"{s}\""),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Nil => write!(f, "nil"),
            Value::Kw(k) => write!(f, ":{k}"),
            Value::List(vs) => {
                write!(f, "(")?;
                for (i, v) in vs.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    write!(f, "{v}")?;
                }
                write!(f, ")")
            }
            Value::Dict(pairs) => {
                write!(f, "{{")?;
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if i > 0 {
                        write!(f, " ")?;
                    }
                    write!(f, "{k} {v}")?;
                }
                write!(f, "}}")
            }
            Value::Builtin(n) => write!(f, "<builtin {n}>"),
            Value::Closure { params, .. } => write!(f, "<fn {}>", params.join(" ")),
        }
    }
}

impl Value {
    pub fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }
    fn num(&self) -> Result<f64, BrevError> {
        match self {
            Value::Num(n) => Ok(*n),
            other => Err(BrevError::etype(format!(
                "ожидалось число, получено {other}"
            ))),
        }
    }
    fn str_val(&self) -> Result<&str, BrevError> {
        match self {
            Value::Str(s) => Ok(s),
            other => Err(BrevError::etype(format!(
                "ожидалась строка, получено {other}"
            ))),
        }
    }
    fn list(&self) -> Result<&Vec<Value>, BrevError> {
        match self {
            Value::List(vs) => Ok(vs),
            other => Err(BrevError::etype(format!(
                "ожидался список, получено {other}"
            ))),
        }
    }
}

/// Машина: клаузы, макросы, рекорды, caps, бюджеты, канал эффектов.
pub struct Machine {
    items: Vec<Item>,
    pub caps: std::collections::BTreeSet<String>,
    /// Бюджет топлива: каждый вызов −1; исчерпание → E-FUEL. 0 — без лимита.
    pub fuel: u64,
    /// Предел глубины рекурсии вызовов; превышение → E-DEPTH. 0 — без лимита.
    pub max_depth: u64,
    depth: u64,
    effects: mpsc::Sender<Effect>,
    globals: Vec<(String, Value)>,
}

impl Machine {
    /// fuel=0 / max_depth=0 — без лимитов (только доверенные сценарии).
    pub fn new(
        src: &str,
        fuel: u64,
        max_depth: u64,
        effects: mpsc::Sender<Effect>,
    ) -> Result<Machine, BrevError> {
        let items = parse_program(src)?;
        let mut caps = std::collections::BTreeSet::new();
        for it in &items {
            if let Item::Caps(cs) = it {
                caps.extend(cs.iter().cloned());
            }
        }
        Ok(Machine {
            items,
            caps,
            fuel,
            max_depth,
            depth: 0,
            effects,
            globals: Vec::new(),
        })
    }

    /// Выполнить программу; возвращает значения голых выражений top-level.
    pub fn run(&mut self) -> Result<Vec<Value>, BrevError> {
        let items = self.items.clone();
        let mut out = Vec::new();
        for it in &items {
            match it {
                Item::Binding(name, e) => {
                    let mut env = self.globals.clone();
                    let v = self.eval(e, &mut env)?;
                    self.globals.retain(|(n, _)| n != name);
                    self.globals.push((name.clone(), v));
                }
                Item::ExprItem(e) => {
                    let mut env = self.globals.clone();
                    out.push(self.eval(e, &mut env)?);
                }
                Item::Clause { .. } | Item::Record(..) | Item::Macro { .. } | Item::Caps(_) => {}
            }
        }
        Ok(out)
    }

    fn clauses_for(&self, name: &str, argc: usize) -> Vec<Item> {
        self.items
            .iter()
            .filter(|it| {
                matches!(it, Item::Clause { name: n, params, rest, .. }
                    if n == name
                        && (params.len() + rest.is_some() as usize == argc
                            || (rest.is_some() && argc >= params.len())))
            })
            .cloned()
            .collect()
    }

    fn macro_for(&self, name: &str) -> Option<(Vec<String>, Data)> {
        self.items.iter().find_map(|it| match it {
            Item::Macro {
                name: n,
                params,
                template,
            } if n == name => Some((params.clone(), template.clone())),
            _ => None,
        })
    }

    fn record_fields(&self, name: &str) -> Option<Vec<String>> {
        self.items.iter().find_map(|it| match it {
            Item::Record(n, fields) if n == name => Some(fields.clone()),
            _ => None,
        })
    }

    /// Требовать капабилити: без объявления вверху файла — E-CAP.
    fn need_cap(&self, cap: &str) -> Result<(), BrevError> {
        if self.caps.contains(cap) {
            Ok(())
        } else {
            Err(BrevError::new(
                ErrorCode::ECaps,
                format!("эффект :{cap} не объявлен — добавьте caps(:{cap}). вверху файла"),
            ))
        }
    }

    // ── оценка ──

    pub fn eval(&mut self, e: &Expr, env: &mut Vec<(String, Value)>) -> Result<Value, BrevError> {
        match e {
            Expr::Num(n) => Ok(Value::Num(*n)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Nil => Ok(Value::Nil),
            Expr::Kw(k) => Ok(Value::Kw(k.clone())),
            Expr::Hole => env
                .iter()
                .rev()
                .find(|(n, _)| n == "$")
                .map(|(_, v)| v.clone())
                .ok_or_else(|| BrevError::parse("«_» вне аргумента стадии пайпа")),
            Expr::Var(name) => {
                if let Some((_, v)) = env.iter().rev().find(|(n, _)| n == name) {
                    return Ok(v.clone());
                }
                if let Some((_, v)) = self.globals.iter().rev().find(|(n, _)| n == name) {
                    return Ok(v.clone());
                }
                if matches!(
                    name.as_str(),
                    "add" | "sub" | "mul" | "div" | "mod" | "eq" | "lt" | "gt" | "le" | "ge"
                ) || builtin_arity(name).is_some()
                {
                    return Ok(Value::Builtin(name.clone()));
                }
                // пользовательская клауза как значение: map(sq), filter(even?)
                if let Some(item) = self.items.iter().find(|it| {
                    matches!(it,
                    Item::Clause { name: n, rest: None, .. } if n == name)
                }) {
                    if let Item::Clause {
                        params, rest, body, ..
                    } = item
                    {
                        return Ok(Value::Closure {
                            params: params.clone(),
                            rest: rest.clone(),
                            body: Box::new(body.clone()),
                            env: Vec::new(),
                        });
                    }
                }
                Err(BrevError::unbound(format!("имя «{name}» не связано")))
            }
            Expr::Quote(d) => Ok(data_to_value(d)),
            Expr::Lambda { params, rest, body } => Ok(Value::Closure {
                params: params.clone(),
                rest: rest.clone(),
                body: Box::new(body.as_ref().clone()),
                env: env.clone(),
            }),
            Expr::If(c, t, e2) => {
                if self.eval(c, env)?.truthy() {
                    self.eval(t, env)
                } else {
                    self.eval(e2, env)
                }
            }
            Expr::Bin(op, l, r) => {
                let name = match op.as_str() {
                    "+" => "add",
                    "-" => "sub",
                    "*" => "mul",
                    "/" => "div",
                    "%" => "mod",
                    _ => unreachable!(),
                };
                let lv = self.eval(l, env)?;
                let rv = self.eval(r, env)?;
                self.call_builtin(name, &[lv, rv])
            }
            Expr::Un(op, e) if op == "-" => {
                let v = self.eval(e.as_ref(), env)?;
                self.call_builtin("sub", &[Value::Num(0.0), v])
            }
            Expr::Un(_, _) => Err(BrevError::etype(
                "унарный оператор поддержан только для «-»",
            )),
            Expr::Get(rec, field) => {
                let rv = self.eval(rec, env)?;
                self.call_builtin("get", &[Value::Kw(field.clone()), rv])
            }
            Expr::Call(name, args) => self.eval_call(name, args, env),
            Expr::Pipe(base, stages) => {
                let mut v = self.eval(base, env)?;
                for stage in stages {
                    v = self.pipe_stage(stage, v, env)?;
                }
                Ok(v)
            }
        }
    }

    /// Стадия пайпа: `xs|f(a)` → f(a, xs) — значение последним (R5);
    /// аргумент с `_` становится лямбдой с лексическим env (R6).
    fn pipe_stage(
        &mut self,
        stage: &Expr,
        prev: Value,
        env: &mut Vec<(String, Value)>,
    ) -> Result<Value, BrevError> {
        match stage {
            Expr::Var(name) => self.eval_call_vals(name, vec![prev]),
            Expr::Call(name, args) => {
                let mut vals = Vec::with_capacity(args.len() + 1);
                for a in args {
                    if a.has_hole() {
                        vals.push(Value::Closure {
                            params: vec!["$".into()],
                            rest: None,
                            body: Box::new(a.clone()),
                            env: env.clone(),
                        });
                    } else {
                        vals.push(self.eval(a, env)?);
                    }
                }
                vals.push(prev);
                self.eval_call_vals(name, vals)
            }
            _ => Err(BrevError::etype("стадия пайпа — вызов или имя функции")),
        }
    }

    /// Вызов через выражения: вычисление аргументов + бюджет + диспатч.
    fn eval_call(
        &mut self,
        name: &str,
        args: &[Expr],
        env: &mut Vec<(String, Value)>,
    ) -> Result<Value, BrevError> {
        if args.is_empty() {
            return self.eval(&Expr::Var(name.to_string()), env);
        }
        // макрос: аргументы — ФОРМЫ, не значения
        if let Some((mparams, template)) = self.macro_for(name) {
            if mparams.len() != args.len() {
                return Err(BrevError::arity(format!(
                    "макрос {name}: ожидается {} форм, получено {}",
                    mparams.len(),
                    args.len()
                )));
            }
            let mut expanded = template;
            for (p, form) in mparams.iter().zip(args.iter()) {
                expanded = substitute(&expanded, p, form);
            }
            let expr = data_to_expr(&expanded)?;
            return self.eval(&expr, env);
        }
        // ленивые or/and: вычисляем операнды по требованию
        if name == "or2" || name == "and2" {
            return self.eval_lazy_logic(name, args, env);
        }
        // try/attempt до вычисления аргументов: обработчик получает ошибку
        if name == "attempt" || name == "try" {
            return self.eval_try(name, args, env);
        }
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            if a.has_hole() {
                return Err(BrevError::parse(
                    "«_» допустим только в аргументах стадии пайпа",
                ));
            }
            vals.push(self.eval(a, env)?);
        }
        self.dispatch(name, vals)
    }

    /// Вызов с уже вычисленными значениями (пайпы, map/reduce, apply).
    fn eval_call_vals(&mut self, name: &str, vals: Vec<Value>) -> Result<Value, BrevError> {
        if vals.is_empty() {
            return self.eval(&Expr::Var(name.to_string()), &mut Vec::new());
        }
        if name == "attempt" || name == "try" {
            return Err(BrevError::etype(
                "try/attempt: аргумент — форма, не значение",
            ));
        }
        self.dispatch(name, vals)
    }

    /// Бюджеты (fuel/depth) + диспатч клаузы/рекорда/builtin.
    fn dispatch(&mut self, name: &str, vals: Vec<Value>) -> Result<Value, BrevError> {
        if self.fuel > 0 {
            self.fuel -= 1;
            if self.fuel == 0 {
                return Err(BrevError::new(
                    ErrorCode::EFuel,
                    format!("вызов {name}: бюджет топлива исчерпан (--fuel)"),
                ));
            }
        }
        if self.max_depth > 0 {
            self.depth += 1;
            if self.depth > self.max_depth {
                self.depth -= 1;
                return Err(BrevError::new(
                    ErrorCode::EDepth,
                    format!(
                        "вызов {name}: глубина рекурсии превысила max_depth={}",
                        self.max_depth
                    ),
                ));
            }
        }
        let r = self.dispatch_inner(name, vals);
        if self.max_depth > 0 {
            self.depth -= 1;
        }
        r
    }

    fn dispatch_inner(&mut self, name: &str, vals: Vec<Value>) -> Result<Value, BrevError> {
        // эффектные builtins — гейт caps (в сетевом образе отвергаются до запуска)
        if matches!(name, "read" | "write" | "append") {
            self.need_cap("fs")?;
        }
        if name == "exec" {
            self.need_cap("proc")?;
        }
        // пользовательские клаузы: по порядку, guard решает
        let clauses = self.clauses_for(name, vals.len());
        if !clauses.is_empty() {
            for c in &clauses {
                let Item::Clause {
                    params,
                    rest,
                    body,
                    guard,
                    ..
                } = c
                else {
                    continue;
                };
                let mut frame: Vec<(String, Value)> = Vec::with_capacity(vals.len());
                for (p, v) in params.iter().zip(vals.iter()) {
                    frame.push((p.clone(), v.clone()));
                }
                if let Some(r) = rest {
                    let rest_vals = vals
                        .get(params.len())
                        .cloned()
                        .unwrap_or(Value::List(vec![]));
                    frame.push((r.clone(), rest_vals));
                }
                if let Some(g) = guard {
                    if !self.eval(g, &mut frame)?.truthy() {
                        continue;
                    }
                }
                return self.eval(body, &mut frame);
            }
            return Err(BrevError::unbound(format!(
                "{name}/{}: ни одна клауза не подошла (guard)",
                vals.len()
            )));
        }
        // рекорд-конструктор: запись — словарь с порядком вставки
        if let Some(fields) = self.record_fields(name) {
            if fields.len() != vals.len() {
                return Err(BrevError::arity(format!(
                    "{name}: ожидается {} полей, получено {}",
                    fields.len(),
                    vals.len()
                )));
            }
            return Ok(Value::Dict(
                fields
                    .into_iter()
                    .zip(vals)
                    .map(|(f, v)| (Value::Kw(f), v))
                    .collect(),
            ));
        }
        self.call_builtin(name, &vals)
    }

    fn eval_try(
        &mut self,
        name: &str,
        args: &[Expr],
        env: &mut Vec<(String, Value)>,
    ) -> Result<Value, BrevError> {
        let arity = builtin_arity(name).unwrap_or(1) as usize;
        if args.len() != arity {
            return Err(BrevError::arity(format!(
                "{name}: ожидается {arity} аргументов"
            )));
        }
        let attempt_result = match self.eval(&args[0], env) {
            Ok(Value::Closure {
                params: p,
                rest: r,
                body: b,
                env: e,
            }) if p.is_empty() && r.is_none() => self.eval(&b, &mut e.clone()),
            Ok(v) => Ok(v),
            Err(e) => Err(e),
        };
        match attempt_result {
            Ok(v) => Ok(v),
            Err(e) if e.is_uncatchable() => Err(e),
            Err(e) => {
                if name == "attempt" {
                    Ok(Value::Nil)
                } else {
                    let err_val = Value::Str(e.code.to_string());
                    match &args[1] {
                        Expr::Lambda { params, rest, body } => {
                            let mut frame = vec![(
                                params.first().cloned().unwrap_or_else(|| "e".into()),
                                err_val.clone(),
                            )];
                            if rest.is_some() {
                                frame.push(("rest".into(), Value::List(vec![err_val])));
                            }
                            self.eval(body, &mut frame)
                        }
                        _ => Err(BrevError::etype("try: обработчик — лямбда \\(e) …")),
                    }
                }
            }
        }
    }

    /// Ленивые or/and/not: вычисляем операнды по требованию.
    fn eval_lazy_logic(
        &mut self,
        name: &str,
        args: &[Expr],
        env: &mut Vec<(String, Value)>,
    ) -> Result<Value, BrevError> {
        if name == "or2" {
            let l = self.eval(&args[0], env)?;
            if l.truthy() {
                return Ok(l);
            }
            return self.eval(&args[1], env);
        }
        if name == "and2" {
            let l = self.eval(&args[0], env)?;
            if !l.truthy() {
                return Ok(Value::Bool(false));
            }
            return self.eval(&args[1], env);
        }
        unreachable!()
    }

    fn call_builtin(&mut self, name: &str, vals: &[Value]) -> Result<Value, BrevError> {
        let min = match builtin_arity(name) {
            Some(a) if a >= 0 => a as usize,
            Some(a) => (-a) as usize,
            None => return Err(BrevError::unbound(format!("функция «{name}» не найдена"))),
        };
        if vals.len() < min {
            return Err(BrevError::arity(format!(
                "{name}: ожидается ≥{min} аргументов, получено {}",
                vals.len()
            )));
        }
        match name {
            "add" => match (&vals[0], &vals[1]) {
                (Value::Str(a), Value::Str(b)) => Ok(Value::Str(format!("{a}{b}"))),
                _ => num_bin(vals, |a, b| a + b),
            },
            "sub" => num_bin(vals, |a, b| a - b),
            "mul" => num_bin(vals, |a, b| a * b),
            "div" => {
                let b = vals[1].num()?;
                if b == 0.0 {
                    return Err(BrevError::runtime("деление на ноль"));
                }
                num_bin(vals, |a, _| a / b)
            }
            "mod" => {
                let b = vals[1].num()?;
                if b == 0.0 {
                    return Err(BrevError::runtime("остаток по нулевому модулю"));
                }
                num_bin(vals, |a, _| a.rem_euclid(b))
            }
            "eq" => Ok(Value::Bool(vals[0] == vals[1])),
            "lt" => num_cmp(vals, |o| o == std::cmp::Ordering::Less),
            "gt" => num_cmp(vals, |o| o == std::cmp::Ordering::Greater),
            "le" => num_cmp(vals, |o| o != std::cmp::Ordering::Greater),
            "ge" => num_cmp(vals, |o| o != std::cmp::Ordering::Less),
            "not" => Ok(Value::Bool(!vals[0].truthy())),
            "len" => match &vals[0] {
                Value::Str(s) => Ok(Value::Num(s.chars().count() as f64)),
                Value::List(vs) => Ok(Value::Num(vs.len() as f64)),
                Value::Dict(pairs) => Ok(Value::Num(pairs.len() as f64)),
                other => Err(BrevError::etype(format!("len: нет длины у {other}"))),
            },
            "get" => match &vals[1] {
                Value::Dict(pairs) => Ok(pairs
                    .iter()
                    .find(|(pk, _)| pk == &vals[0])
                    .map(|(_, v)| v.clone())
                    .unwrap_or(Value::Nil)),
                Value::List(vs) => {
                    let i = vals[0].num()? as usize;
                    vs.get(i)
                        .cloned()
                        .ok_or_else(|| BrevError::runtime("индекс вне списка"))
                }
                other => Err(BrevError::etype(format!("get: не коллекция — {other}"))),
            },
            "set" => match &vals[2] {
                Value::Dict(pairs) => {
                    let mut out = pairs.clone();
                    if let Some(slot) = out.iter_mut().find(|(pk, _)| pk == &vals[0]) {
                        slot.1 = vals[1].clone();
                    } else {
                        out.push((vals[0].clone(), vals[1].clone()));
                    }
                    Ok(Value::Dict(out))
                }
                _ => Err(BrevError::etype("set: ожидается словарь")),
            },
            "has" => match &vals[1] {
                Value::Dict(pairs) => Ok(Value::Bool(pairs.iter().any(|(pk, _)| pk == &vals[0]))),
                _ => Err(BrevError::etype("has: ожидается словарь")),
            },
            "del" => match &vals[1] {
                Value::Dict(pairs) => Ok(Value::Dict(
                    pairs
                        .iter()
                        .filter(|(pk, _)| pk != &vals[0])
                        .cloned()
                        .collect(),
                )),
                _ => Err(BrevError::etype("del: ожидается словарь")),
            },
            "keys" => match &vals[0] {
                Value::Dict(pairs) => {
                    Ok(Value::List(pairs.iter().map(|(k, _)| k.clone()).collect()))
                }
                _ => Err(BrevError::etype("keys: ожидается словарь")),
            },
            "vals" => match &vals[0] {
                Value::Dict(pairs) => {
                    Ok(Value::List(pairs.iter().map(|(_, v)| v.clone()).collect()))
                }
                _ => Err(BrevError::etype("vals: ожидается словарь")),
            },
            "dict" => {
                if vals.len() % 2 != 0 {
                    return Err(BrevError::arity(
                        "dict: чётное число аргументов (ключ значение …)",
                    ));
                }
                Ok(Value::Dict(
                    vals.chunks(2)
                        .map(|p| (p[0].clone(), p[1].clone()))
                        .collect(),
                ))
            }
            "range" => {
                let a = vals[0].num()? as i64;
                let b = vals[1].num()? as i64;
                Ok(Value::List((a..b).map(|i| Value::Num(i as f64)).collect()))
            }
            "map" => {
                let f = callable(&vals[0])?;
                let xs = vals[1].list()?.clone();
                let mut out = Vec::with_capacity(xs.len());
                for x in xs {
                    out.push(self.apply(&f, vec![x])?);
                }
                Ok(Value::List(out))
            }
            "filter" => {
                let f = callable(&vals[0])?;
                let xs = vals[1].list()?.clone();
                let mut out = Vec::new();
                for x in xs {
                    if self.apply(&f, vec![x.clone()])?.truthy() {
                        out.push(x);
                    }
                }
                Ok(Value::List(out))
            }
            "reduce" => {
                let f = callable(&vals[0])?;
                let mut acc = vals[1].clone();
                for x in vals[2].list()?.clone() {
                    acc = self.apply(&f, vec![acc, x])?;
                }
                Ok(acc)
            }
            "first" => Ok(vals[0].list()?.first().cloned().unwrap_or(Value::Nil)),
            "restf" => {
                let vs = vals[0].list()?;
                Ok(Value::List(if vs.len() <= 1 {
                    vec![]
                } else {
                    vs[1..].to_vec()
                }))
            }
            "cons" => {
                let mut out = vec![vals[0].clone()];
                out.extend(vals[1].list()?.iter().cloned());
                Ok(Value::List(out))
            }
            "format" => {
                let tmpl = vals[0].str_val()?;
                let mut out = String::new();
                let mut idx = 1usize;
                let mut chars = tmpl.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '{' && chars.peek() == Some(&'}') {
                        chars.next();
                        if idx < vals.len() {
                            out.push_str(&display_plain(&vals[idx]));
                        } else {
                            out.push_str("{}");
                        }
                        idx += 1;
                    } else {
                        out.push(c);
                    }
                }
                Ok(Value::Str(out))
            }
            "prn" | "println" => {
                let mut parts = String::new();
                for (i, v) in vals.iter().enumerate() {
                    if i > 0 {
                        parts.push(' ');
                    }
                    match v {
                        Value::Str(s) if name == "println" => parts.push_str(s),
                        Value::Str(s) => parts.push_str(&format!("\"{s}\"")),
                        other => parts.push_str(&other.to_string()),
                    }
                }
                let _ = self.effects.send(Effect::Print(parts));
                Ok(Value::Nil)
            }
            "upper" => Ok(Value::Str(vals[0].str_val()?.to_uppercase())),
            "lower" => Ok(Value::Str(vals[0].str_val()?.to_lowercase())),
            "trim" => Ok(Value::Str(vals[0].str_val()?.trim().to_string())),
            "contains" => Ok(Value::Bool(vals[0].str_val()?.contains(vals[1].str_val()?))),
            "split" => Ok(Value::List(
                vals[0]
                    .str_val()?
                    .split(vals[1].str_val()?)
                    .map(|s| Value::Str(s.to_string()))
                    .collect(),
            )),
            "join" => {
                let sep = vals[0].str_val()?;
                let parts: Vec<String> = vals[1]
                    .list()?
                    .iter()
                    .map(|v| match v {
                        Value::Str(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                Ok(Value::Str(parts.join(sep)))
            }
            "chars" => Ok(Value::List(
                vals[0]
                    .str_val()?
                    .chars()
                    .map(|c| Value::Str(c.to_string()))
                    .collect(),
            )),
            "read" => {
                let path = vals[0].str_val()?;
                std::fs::read_to_string(path)
                    .map(Value::Str)
                    .map_err(|e| BrevError::new(ErrorCode::EIo, format!("read {path}: {e}")))
            }
            "write" | "append" => {
                let path = vals[0].str_val()?;
                let content = vals[1].str_val()?.to_string();
                let r = if name == "write" {
                    std::fs::write(path, &content)
                } else {
                    use std::io::Write as _;
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .and_then(|mut f| f.write_all(content.as_bytes()))
                };
                r.map_err(|e| BrevError::new(ErrorCode::EIo, format!("{name} {path}: {e}")))?;
                let _ = self.effects.send(if name == "write" {
                    Effect::Write {
                        path: path.into(),
                        content,
                    }
                } else {
                    Effect::Append {
                        path: path.into(),
                        content,
                    }
                });
                Ok(Value::Nil)
            }
            "exec" => {
                let cmd = vals[0].str_val()?.to_string();
                let mut argv = vec![cmd.clone()];
                for v in &vals[1..] {
                    argv.push(v.str_val()?.to_string());
                }
                match std::process::Command::new(&cmd).args(&argv[1..]).output() {
                    Ok(o) => Ok(Value::Dict(vec![
                        (
                            Value::Kw("code".into()),
                            Value::Num(o.status.code().unwrap_or(-1) as f64),
                        ),
                        (
                            Value::Kw("out".into()),
                            Value::Str(String::from_utf8_lossy(&o.stdout).into_owned()),
                        ),
                        (
                            Value::Kw("err".into()),
                            Value::Str(String::from_utf8_lossy(&o.stderr).into_owned()),
                        ),
                    ])),
                    Err(e) => Err(BrevError::new(ErrorCode::EIo, format!("exec {cmd}: {e}"))),
                }
            }
            "path_join" => Ok(Value::Str(format!(
                "{}/{}",
                vals[0].str_val()?.trim_end_matches('/'),
                vals[1].str_val()?.trim_start_matches('/')
            ))),
            "dirname" => Ok(Value::Str(
                vals[0]
                    .str_val()?
                    .rsplit_once('/')
                    .map(|(d, _)| d.to_string())
                    .unwrap_or_default(),
            )),
            "basename" => Ok(Value::Str(
                vals[0]
                    .str_val()?
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            )),
            "json_parse" => serde_json::from_str::<serde_json::Value>(vals[0].str_val()?)
                .map(|v| json_to_value(&v))
                .map_err(|e| BrevError::etype(format!("json_parse: {e}"))),
            "json_print" => Ok(Value::Str(value_to_json(&vals[0]).to_string())),
            "type" => Ok(Value::Str(
                match &vals[0] {
                    Value::Num(_) => "num",
                    Value::Str(_) => "str",
                    Value::Bool(_) => "bool",
                    Value::Nil => "nil",
                    Value::Kw(_) => "kw",
                    Value::List(_) => "list",
                    Value::Dict(_) => "dict",
                    Value::Builtin(_) => "builtin",
                    Value::Closure { .. } => "fn",
                }
                .into(),
            )),
            "str" => Ok(Value::Str(match &vals[0] {
                Value::Str(s) => s.clone(),
                other => other.to_string(),
            })),
            "num" => vals[0]
                .str_val()?
                .parse::<f64>()
                .map(Value::Num)
                .map_err(|_| BrevError::etype(format!("num: «{}» не число", vals[0]))),
            "abs" => num_un(vals, f64::abs),
            "floor" => num_un(vals, f64::floor),
            "ceil" => num_un(vals, f64::ceil),
            _ => Err(BrevError::unbound(format!("функция «{name}» не найдена"))),
        }
    }

    fn apply(&mut self, f: &Value, args: Vec<Value>) -> Result<Value, BrevError> {
        match f {
            Value::Builtin(n) => self.call_builtin(n, &args),
            Value::Closure {
                params,
                rest,
                body,
                env: closure_env,
            } => {
                if args.len() < params.len() {
                    return Err(BrevError::arity(format!(
                        "функция: ожидается ≥{} аргументов, получено {}",
                        params.len(),
                        args.len()
                    )));
                }
                let mut frame = closure_env.clone();
                for (p, v) in params.iter().zip(args.iter()) {
                    frame.push((p.clone(), v.clone()));
                }
                if let Some(r) = rest {
                    frame.push((r.clone(), Value::List(args[params.len()..].to_vec())));
                }
                self.eval(body, &mut frame)
            }
            other => Err(BrevError::etype(format!("не функция: {other}"))),
        }
    }
}

fn display_plain(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => other.to_string(),
    }
}

fn callable(v: &Value) -> Result<Value, BrevError> {
    match v {
        Value::Builtin(_) | Value::Closure { .. } => Ok(v.clone()),
        other => Err(BrevError::etype(format!(
            "ожидается функция, получено {other}"
        ))),
    }
}

fn num_bin(vals: &[Value], f: impl Fn(f64, f64) -> f64) -> Result<Value, BrevError> {
    Ok(Value::Num(f(vals[0].num()?, vals[1].num()?)))
}
fn num_un(vals: &[Value], f: impl Fn(f64) -> f64) -> Result<Value, BrevError> {
    Ok(Value::Num(f(vals[0].num()?)))
}
fn num_cmp(vals: &[Value], ok: impl Fn(std::cmp::Ordering) -> bool) -> Result<Value, BrevError> {
    let a = vals[0].num()?;
    let b = vals[1].num()?;
    Ok(Value::Bool(ok(a
        .partial_cmp(&b)
        .unwrap_or(std::cmp::Ordering::Equal))))
}

// ━━━━━━━━━━ data ↔ value / expr (цитаты, макросы) ━━━━━━━━━━

pub fn data_to_value(d: &Data) -> Value {
    match d {
        Data::Num(n) => Value::Num(*n),
        Data::Str(s) => Value::Str(s.clone()),
        Data::Sym(s) => match s.strip_prefix(':') {
            Some(k) => Value::Kw(k.to_string()),
            None => Value::Str(s.clone()),
        },
        Data::Op(o) => Value::Builtin(op_to_fn(o)),
        Data::List(items) => Value::List(items.iter().map(data_to_value).collect()),
    }
}

fn op_to_fn(o: &str) -> String {
    match o {
        "+" => "add".into(),
        "-" => "sub".into(),
        "*" => "mul".into(),
        "/" => "div".into(),
        "%" => "mod".into(),
        "=" | "==" => "eq".into(),
        "<" => "lt".into(),
        ">" => "gt".into(),
        "<=" => "le".into(),
        ">=" => "ge".into(),
        _ => o.to_string(),
    }
}

/// Раскрыть шаблон макроса: `,имя` → форма аргумента (без вычисления).
fn substitute(t: &Data, param: &str, form: &Expr) -> Data {
    match t {
        Data::Sym(s) if s == &format!(",{param}") => expr_to_data(form),
        Data::List(items) => {
            Data::List(items.iter().map(|it| substitute(it, param, form)).collect())
        }
        other => other.clone(),
    }
}

pub fn expr_to_data(e: &Expr) -> Data {
    match e {
        Expr::Num(n) => Data::Num(*n),
        Expr::Str(s) => Data::Str(s.clone()),
        Expr::Bool(b) => Data::Sym(b.to_string()),
        Expr::Nil => Data::Sym("nil".into()),
        Expr::Kw(k) => Data::Sym(format!(":{k}")),
        Expr::Var(n) => Data::Sym(n.clone()),
        Expr::Hole => Data::Sym("_".into()),
        Expr::Quote(d) => d.clone(),
        Expr::Call(n, args) => {
            let mut items = vec![Data::Sym(n.clone())];
            items.extend(args.iter().map(expr_to_data));
            Data::List(items)
        }
        Expr::Bin(op, l, r) => {
            Data::List(vec![Data::Op(op.clone()), expr_to_data(l), expr_to_data(r)])
        }
        Expr::Un(op, e) => Data::List(vec![Data::Op(op.clone()), expr_to_data(e)]),
        Expr::If(c, t, e2) => Data::List(vec![
            Data::Sym("if".into()),
            expr_to_data(c),
            Data::Sym("then".into()),
            expr_to_data(t),
            Data::Sym("else".into()),
            expr_to_data(e2),
        ]),
        Expr::Get(r, f) => Data::List(vec![
            Data::Sym("get".into()),
            Data::Sym(format!(":{f}")),
            expr_to_data(r),
        ]),
        Expr::Pipe(base, stages) => {
            let mut items = vec![expr_to_data(base)];
            items.extend(stages.iter().map(expr_to_data));
            Data::List(items)
        }
        Expr::Lambda {
            params,
            rest: _,
            body,
        } => {
            let mut items = vec![Data::Sym("\\".into())];
            items.push(Data::List(
                params.iter().map(|p| Data::Sym(p.clone())).collect(),
            ));
            items.push(expr_to_data(body));
            Data::List(items)
        }
    }
}

/// Данные шаблона → выражение (после подстановки).
pub fn data_to_expr(d: &Data) -> Result<Expr, BrevError> {
    match d {
        Data::Num(n) => Ok(Expr::Num(*n)),
        Data::Str(s) => Ok(Expr::Str(s.clone())),
        Data::Sym(s) => match s.as_str() {
            "true" => Ok(Expr::Bool(true)),
            "false" => Ok(Expr::Bool(false)),
            "nil" => Ok(Expr::Nil),
            _ => match s.strip_prefix(':') {
                Some(k) => Ok(Expr::Kw(k.to_string())),
                None => Ok(Expr::Var(s.clone())),
            },
        },
        Data::Op(o) => Ok(Expr::Var(op_to_fn(o))),
        Data::List(items) => {
            // специальная форма (if c a b) в шаблоне — Lisp-стиль, без маркеров
            if let [Data::Sym(h), c, a, b] = items.as_slice() {
                if h == "if" {
                    return Ok(Expr::If(
                        Box::new(data_to_expr(c)?),
                        Box::new(data_to_expr(a)?),
                        Box::new(data_to_expr(b)?),
                    ));
                }
            }
            // маркерная форма (if c then t else e) — тоже допускается
            if let [Data::Sym(h), c, Data::Sym(th), t, Data::Sym(el), e] = items.as_slice() {
                if h == "if" && th == "then" && el == "else" {
                    return Ok(Expr::If(
                        Box::new(data_to_expr(c)?),
                        Box::new(data_to_expr(t)?),
                        Box::new(data_to_expr(e)?),
                    ));
                }
            }
            // пайп в шаблоне: (base | stage…) — стадии через Sym("|")
            if let Some(pos) = items
                .iter()
                .position(|i| matches!(i, Data::Op(o) if o == "|"))
            {
                let base = data_to_expr(&Data::List(items[..pos].to_vec()))?;
                let mut stages = Vec::new();
                for seg in items[pos + 1..].split(|i| matches!(i, Data::Op(o) if o == "|")) {
                    stages.push(data_to_expr(&Data::List(seg.to_vec()))?);
                }
                return Ok(Expr::Pipe(Box::new(base), stages));
            }
            if items.is_empty() {
                return Ok(Expr::Nil);
            }
            let head = match &items[0] {
                Data::Sym(s) if !s.starts_with(',') => s.clone(),
                Data::Op(o) => op_to_fn(o),
                _ => return Err(BrevError::etype("шаблон: голова формы — имя или оператор")),
            };
            // инфиксная форма (op l r) → Bin
            if let [Data::Op(op), l, r] = items.as_slice() {
                if matches!(
                    op.as_str(),
                    "+" | "-" | "*" | "/" | "%" | "<" | ">" | "<=" | ">=" | "=" | "=="
                ) {
                    return Ok(Expr::Bin(
                        op.clone(),
                        Box::new(data_to_expr(l)?),
                        Box::new(data_to_expr(r)?),
                    ));
                }
            }
            let args = items[1..]
                .iter()
                .map(data_to_expr)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Expr::Call(head, args))
        }
    }
}

// ━━━━━━━━━━ JSON ↔ value ━━━━━━━━━━

pub fn json_to_value(v: &serde_json::Value) -> Value {
    match v {
        serde_json::Value::Null => Value::Nil,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => Value::Num(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(xs) => Value::List(xs.iter().map(json_to_value).collect()),
        serde_json::Value::Object(m) => Value::Dict(
            m.iter()
                .map(|(k, v)| (Value::Kw(k.clone()), json_to_value(v)))
                .collect(),
        ),
    }
}

pub fn value_to_json(v: &Value) -> serde_json::Value {
    match v {
        Value::Num(n) => serde_json::json!(n),
        Value::Str(s) => serde_json::json!(s),
        Value::Bool(b) => serde_json::json!(b),
        Value::Nil => serde_json::Value::Null,
        Value::Kw(k) => serde_json::json!(format!(":{k}")),
        Value::List(vs) => serde_json::Value::Array(vs.iter().map(value_to_json).collect()),
        Value::Dict(pairs) => {
            let mut m = serde_json::Map::new();
            for (k, v) in pairs {
                let key = match k {
                    Value::Kw(s) => s.clone(),
                    Value::Str(s) => s.clone(),
                    other => other.to_string(),
                };
                m.insert(key, value_to_json(v));
            }
            serde_json::Value::Object(m)
        }
        Value::Builtin(n) => serde_json::json!(format!("<builtin {n}>")),
        Value::Closure { .. } => serde_json::json!("<fn>"),
    }
}
