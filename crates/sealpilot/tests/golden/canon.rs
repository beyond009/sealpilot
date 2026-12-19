//! Canonical JSON for the snapshots, and a readable diff between two of them.
//!
//! Canonical form: object keys sorted, floats rounded to 12 significant digits (so a refactor that sums the same
//! numbers in another order still matches; anything bigger than float noise does not), `-0` written as `0`,
//! integers kept exact, two-space indentation and a final newline.

use serde_json::{Map, Number, Value};

pub const SIGNIFICANT: i32 = 12;

fn round(x: f64) -> Value {
    if !x.is_finite() {
        return Value::String(format!("{x}"));
    }
    if x == 0.0 {
        return Value::from(0);
    }
    let r: f64 = format!("{:.*e}", (SIGNIFICANT - 1) as usize, x)
        .parse()
        .unwrap();
    if r.fract() == 0.0 && r.abs() < 1e15 {
        return Value::from(r as i64);
    }
    Number::from_f64(r)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

pub fn canon(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), canon(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(canon).collect()),
        Value::Number(n) if n.is_f64() => round(n.as_f64().unwrap()),
        other => other.clone(),
    }
}

pub fn to_text(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(&canon(v)).unwrap();
    s.push('\n');
    s
}

/// Every differing leaf as `path: expected -> actual`, at most `max` of them.
pub fn diff(expected: &Value, actual: &Value, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    walk("$", expected, actual, &mut out, max);
    out
}

fn short(v: Option<&Value>) -> String {
    match v {
        None => "(missing)".into(),
        Some(v) => {
            let s = v.to_string();
            if s.chars().count() > 160 {
                format!("{}…", s.chars().take(160).collect::<String>())
            } else {
                s
            }
        }
    }
}

fn walk(path: &str, e: &Value, a: &Value, out: &mut Vec<String>, max: usize) {
    if out.len() >= max {
        return;
    }
    match (e, a) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let p = format!("{path}.{k}");
                match (x.get(k), y.get(k)) {
                    (Some(ev), Some(av)) => walk(&p, ev, av, out, max),
                    (ev, av) => out.push(format!("{p}: {} -> {}", short(ev), short(av))),
                }
                if out.len() >= max {
                    return;
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                out.push(format!("{path}: length {} -> {}", x.len(), y.len()));
            }
            for (n, (ev, av)) in x.iter().zip(y).enumerate() {
                walk(&format!("{path}[{n}]"), ev, av, out, max);
                if out.len() >= max {
                    return;
                }
            }
            for (n, extra) in y.iter().enumerate().skip(x.len()) {
                out.push(format!("{path}[{n}]: (missing) -> {}", short(Some(extra))));
            }
            for (n, gone) in x.iter().enumerate().skip(y.len()) {
                out.push(format!("{path}[{n}]: {} -> (missing)", short(Some(gone))));
            }
        }
        _ if e != a => out.push(format!("{path}: {} -> {}", short(Some(e)), short(Some(a)))),
        _ => {}
    }
}

#[test]
fn rounding_hides_summation_order_only() {
    let a = canon(&serde_json::json!({"b": 0.1 + 0.2, "a": -0.0, "c": 1.5}));
    assert_eq!(a.to_string(), r#"{"a":0,"b":0.3,"c":1.5}"#);
    assert_ne!(
        canon(&serde_json::json!(0.3)),
        canon(&serde_json::json!(0.3000001))
    );
}
