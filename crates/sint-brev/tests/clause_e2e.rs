//! E2E BREV-clause: три обещания языка (бюджеты, caps, ленивость) и правила
//! R2–R8 на реальных программах. Референс: github.com/kostyk348/brev.
//! ВАЖНО: по R1 точка — единственный закрывающий символ, каждый item
//! верхнего уровня заканчивается «.»

use std::sync::mpsc;

use sint_brev::clause::ErrorCode;
use sint_brev::clause_eval::{Effect, Machine, Value};

fn run_src(src: &str) -> Result<Vec<Value>, sint_brev::clause::BrevError> {
    let (tx, _rx) = mpsc::channel();
    Machine::new(src, 0, 0, tx)?.run()
}

fn run_src_limited(
    src: &str,
    fuel: u64,
    depth: u64,
) -> Result<Vec<Value>, sint_brev::clause::BrevError> {
    let (tx, _rx) = mpsc::channel();
    Machine::new(src, fuel, depth, tx)?.run()
}

fn last(src: &str) -> Value {
    run_src(src).unwrap().pop().unwrap()
}

#[test]
fn factorial_readme_example() {
    // Ровно пример из README референса.
    let v = last(
        r#"fact(n) = 1 when n <= 1.
fact(n) = n * fact(n - 1).
println("6! =", fact(6)).
fact(6)."#,
    );
    assert_eq!(v, Value::Num(720.0));
}

#[test]
fn r2_arity_closed_args_eval() {
    let v = last("area(w h) = w * h.\ns = area(2 3) + area(4 5).\ns.");
    assert_eq!(v, Value::Num(26.0));
}

#[test]
fn r3_greedy_argument_binding() {
    let v = last("test(a b) = a + b * 10.\nx = test(10 + 1 2).\nx.");
    assert_eq!(v, Value::Num(31.0), "аргументы: (10+1) и 2 → 11 + 20");
}

#[test]
fn r5_pipe_value_is_last_arg() {
    let v = last("sq(x) = x * x.\ntotal = range(0 5) | map(sq) | reduce(add 0).\ntotal.");
    assert_eq!(v, Value::Num(30.0), "0+1+4+9+16");
}

#[test]
fn r6_placeholder_becomes_lambda() {
    let v = last("s = range(0 4) | map(_ * 2) | reduce(add 0).\ns.");
    assert_eq!(v, Value::Num(12.0), "(0+2+4+6)");
}

#[test]
fn r7_operator_functions_as_values() {
    // операторы — синтаксис; их функции передаются как значения
    let v = last("xs = range(0 4).\nreduce(add 0 xs).");
    assert_eq!(v, Value::Num(6.0));
    // пользовательская клауза как значение — map(sq)
    let v2 = last("sq(x) = x * x.\nrange(0 3) | map(sq) | reduce(add 0).");
    assert_eq!(v2, Value::Num(5.0), "0+1+4");
}

#[test]
fn r8_commas_are_noise_at_runtime() {
    let a = last("f(a b) = a * b.\nf(3, 4).");
    let b = last("f(a b) = a * b.\nf(3 4).");
    assert_eq!(a, b);
}

#[test]
fn records_are_dicts_with_field_access() {
    let v = last("record Point(x y).\np = Point(3 4).\np:x + p:y.");
    assert_eq!(v, Value::Num(7.0));
    // арность конструктора проверяется на разборе
    let err = run_src("record Point(x y).\np = Point(3).").unwrap_err();
    assert_eq!(err.code, ErrorCode::EArity, "{err}");
}

#[test]
fn cond_style_guards_select_clause() {
    let v = last(
        r#"grade(s) = "A" when s >= 90.
grade(s) = "B" when s >= 75.
grade(s) = "F".
grade(91)."#,
    );
    assert_eq!(v, Value::Str("A".into()));
    let v2 = last(
        r#"grade(s) = "A" when s >= 90.
grade(s) = "B" when s >= 75.
grade(s) = "F".
grade(50)."#,
    );
    assert_eq!(v2, Value::Str("F".into()));
}

#[test]
fn if_is_lazy_only_taken_branch() {
    let v = last("if true then 1 else 1 / 0.");
    assert_eq!(
        v,
        Value::Num(1.0),
        "невзятая ветка с ошибкой не вычисляется"
    );
    run_src("if false then 1 / 0 else 2.").unwrap();
    let err = run_src("if true then 1 / 0 else 2.").unwrap_err();
    assert_eq!(err.code, ErrorCode::ERuntime);
}

#[test]
fn budgets_fuel() {
    let err = run_src_limited("loop(n) = loop(n + 1).\nloop(0).", 100, 0).unwrap_err();
    assert_eq!(err.code, ErrorCode::EFuel, "{err}");
}

#[test]
fn budgets_depth() {
    let err = run_src_limited("loop(n) = loop(n + 1).\nloop(0).", 0, 50).unwrap_err();
    assert_eq!(err.code, ErrorCode::EDepth, "{err}");
}

#[test]
fn budgets_not_catchable_by_attempt() {
    // тело лямбды вычисляется внутри attempt, но E-FUEL прорывается наружу
    let err =
        run_src_limited("loop(n) = loop(n + 1).\nattempt(\\() loop(0)).", 100, 0).unwrap_err();
    assert_eq!(err.code, ErrorCode::EFuel, "{err}");
}

#[test]
fn caps_gate_effects() {
    let err = run_src("read(\"/etc/hostname\").").unwrap_err();
    assert_eq!(err.code, ErrorCode::ECaps, "{err}");

    let (tx, rx) = mpsc::channel();
    let mut m = Machine::new("caps(:fs).\nread(\"/etc/hostname\").", 0, 0, tx).unwrap();
    let v = m.run().unwrap().pop().unwrap();
    assert!(matches!(v, Value::Str(_)));
    assert!(rx.try_recv().is_err(), "read не шлёт Print-эффект");
}

#[test]
fn caps_error_escapes_attempt_handler() {
    let err = run_src(r#"attempt(\() read("/etc/hostname"))."#).unwrap_err();
    assert_eq!(err.code, ErrorCode::ECaps);
}

#[test]
fn attempt_catches_runtime_error() {
    let v = last(r#"attempt(\() 1 / 0)."#);
    assert_eq!(v, Value::Nil, "attempt без обработчика → nil");
    let v2 = last(r#"try(\() 1 / 0, \(e) "boom: " + e)."#);
    assert_eq!(v2, Value::Str("boom: E-RUNTIME".into()));
}

#[test]
fn macro_arguments_are_forms() {
    // unless(true undefined_fn()) → nil: невзятая ветка не вычисляется
    let v = last("macro unless(c t) = `(if ,c nil ,t).\nv = unless(true undefined_fn()).\nv.");
    assert_eq!(v, Value::Nil);
    let v2 = last("macro unless(c t) = `(if ,c nil ,t).\nv = unless(false 42).\nv.");
    assert_eq!(v2, Value::Num(42.0));
}

#[test]
fn dicts_insertion_order_and_api() {
    let v = last(
        r#"d = dict("a" 1 "b" 2).
d2 = set("c" 3 d).
json_print(d2)."#,
    );
    let s = match &v {
        Value::Str(s) => s.clone(),
        other => panic!("ожидалась строка JSON, получено {other}"),
    };
    assert!(s.contains("\"a\":1"), "{s}");
    assert!(s.contains("\"c\":3"), "{s}");
    let n = last("d = dict(\"a\" 1 \"b\" 2).\nlen(d).");
    assert_eq!(n, Value::Num(2.0));
}

#[test]
fn format_and_strings() {
    let v = last(r#"format("{} + {}" 2 3)."#);
    assert_eq!(v, Value::Str("2 + 3".into()));
    let v2 = last(r#"println("текст")."#);
    assert_eq!(v2, Value::Nil);
}

#[test]
fn effects_printed_to_channel() {
    let (tx, rx) = mpsc::channel();
    let mut m = Machine::new(
        "fact(n) = 1 when n <= 1.\nfact(n) = n * fact(n - 1).\nprintln(\"6! =\", fact(6)).",
        0,
        0,
        tx,
    )
    .unwrap();
    m.run().unwrap();
    match rx.recv() {
        Ok(Effect::Print(line)) => assert!(line.contains("6! = 720"), "{line}"),
        other => panic!("ожидали Print, получено {other:?}"),
    }
}

#[test]
fn variadic_rest_takes_remaining() {
    let v = last("sum0(acc xs...) = acc.\nprintln(sum0(1 2 3 4)).\nsum0(9 1 2 3).");
    assert_eq!(v, Value::Num(9.0));
}

#[test]
fn unbound_and_arity_errors() {
    let err = run_src("undefined_fn(1).").unwrap_err();
    assert_eq!(err.code, ErrorCode::EUnbound);
    let err = run_src("f(a b) = a + b.\nf(1).").unwrap_err();
    assert_eq!(err.code, ErrorCode::EUnbound, "{err}");
}

#[test]
fn e2e_examples_directory_programs() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
    for name in ["factorial.brev", "caps_demo.brev", "pipeline.brev"] {
        let path = format!("{dir}/{name}");
        let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (tx, rx) = mpsc::channel();
        let mut m = Machine::new(&src, 100_000, 500, tx).unwrap_or_else(|e| panic!("{name}: {e}"));
        m.run().unwrap_or_else(|e| panic!("{name}: {e}"));
        let _ = rx.try_recv();
    }
}
