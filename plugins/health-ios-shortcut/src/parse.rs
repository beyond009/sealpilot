//! Reading what an iPhone Shortcut sends.
//!
//! Shortcuts sends values in many shapes depending on the phone's language: `7.4`, `"7 hr 23 min"`,
//! `"7小时23分钟"`, `"443 min"`, a list of sample durations, or a list joined by new lines. All are read here;
//! anything that is not a number in range is reported back and dropped.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The figures of one send, range-checked.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Figures {
    pub sleep_min: Option<f64>,
    pub hrv_ms: Option<f64>,
    pub resting_hr: Option<f64>,
    pub steps: Option<f64>,
}

impl Figures {
    pub fn any(&self) -> bool {
        self.sleep_min.is_some()
            || self.hrv_ms.is_some()
            || self.resting_hr.is_some()
            || self.steps.is_some()
    }
}

/// The pieces of a value: list items, or the lines of a text.
fn pieces(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.iter().flat_map(pieces).collect(),
        Value::String(s) if s.contains('\n') => s
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| Value::String(l.to_string()))
            .collect(),
        Value::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

/// "8,412" or "12,345,678": commas between groups of three digits.
fn thousands(s: &str) -> bool {
    let b = s.as_bytes();
    let commas: Vec<usize> = (0..b.len()).filter(|&i| b[i] == b',').collect();
    !commas.is_empty()
        && commas.iter().all(|&i| {
            i > 0
                && b[i - 1].is_ascii_digit()
                && b.len() >= i + 4
                && b[i + 1..i + 4].iter().all(u8::is_ascii_digit)
                && b.get(i + 4).is_none_or(|c| !c.is_ascii_digit())
        })
}

/// Numbers in a text with the word after each: "7 hr 23 min" → [(7, "hr"), (23, "min")]. A comma
/// is a decimal point when there is no dot ("45,2").
fn numbers(s: &str) -> Vec<(f64, String)> {
    let s = if s.contains('.') || thousands(s) {
        s.replace(',', "")
    } else {
        s.replace(',', ".")
    };
    let mut out = Vec::new();
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_ascii_digit()
            || (cs[i] == '.' && cs.get(i + 1).is_some_and(|c| c.is_ascii_digit()))
        {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                i += 1;
            }
            let n: f64 = cs[start..i]
                .iter()
                .collect::<String>()
                .parse()
                .unwrap_or(f64::NAN);
            while i < cs.len() && cs[i] == ' ' {
                i += 1;
            }
            let ustart = i;
            while i < cs.len() && !cs[i].is_ascii_digit() && cs[i] != ' ' && cs[i] != '.' {
                i += 1;
            }
            out.push((n, cs[ustart..i].iter().collect::<String>().to_lowercase()));
        } else {
            i += 1;
        }
    }
    out.retain(|(n, _)| n.is_finite());
    out
}

/// Minutes in one value. A bare number up to 24 is hours, up to 1440 minutes, above that seconds.
fn minutes_of(v: &Value) -> Option<f64> {
    let bare = |n: f64| {
        if n <= 24.0 {
            n * 60.0
        } else if n <= 1440.0 {
            n
        } else {
            n / 60.0
        }
    };
    match v {
        Value::Number(n) => n.as_f64().map(bare),
        Value::String(s) => {
            // "7:23" or "7:23:10"
            let t = s.trim();
            if let Some((h, rest)) = t.split_once(':') {
                let m = rest.split(':').next().unwrap_or("0");
                if let (Ok(h), Ok(m)) = (h.trim().parse::<f64>(), m.trim().parse::<f64>()) {
                    return Some(h * 60.0 + m);
                }
            }
            let ns = numbers(t);
            if ns.is_empty() {
                return None;
            }
            if ns.len() == 1 && ns[0].1.is_empty() {
                return Some(bare(ns[0].0));
            }
            let mut total = 0.0;
            for (n, u) in ns {
                let f = if u.starts_with('h') || u.starts_with("小时") || u.starts_with('时') {
                    60.0
                } else if u.starts_with('s') || u.starts_with('秒') {
                    1.0 / 60.0
                } else if u.starts_with('d') || u.starts_with('天') {
                    1440.0
                } else {
                    // min, m, 分钟, 分, or no unit after an hour figure
                    1.0
                };
                total += n * f;
            }
            Some(total)
        }
        _ => None,
    }
}

fn number_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => numbers(s).first().map(|x| x.0),
        _ => None,
    }
}

/// Sum (sleep, steps) or average (heart figures) of a field over its pieces.
fn read(v: &Value, f: fn(&Value) -> Option<f64>, average: bool) -> Option<f64> {
    let xs: Vec<f64> = pieces(v).iter().filter_map(f).collect();
    if xs.is_empty() {
        return None;
    }
    let sum: f64 = xs.iter().sum();
    Some(if average { sum / xs.len() as f64 } else { sum })
}

fn field<'a>(o: &'a serde_json::Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| {
        o.iter()
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(n))
            .map(|(_, v)| v)
    })
}

/// What a send carries, read and range-checked: the figures kept and the ones dropped (with why).
pub fn parse(body: &Value) -> (Figures, Option<String>, Vec<String>) {
    let mut d = Figures::default();
    let mut dropped = Vec::new();
    let Some(o) = body.as_object() else {
        return (d, None, vec!["the body must be a JSON object".into()]);
    };
    let mut keep =
        |name: &str, v: Option<f64>, lo: f64, hi: f64, slot: &mut Option<f64>, digits: i32| {
            if let Some(x) = v {
                if x.is_finite() && (lo..=hi).contains(&x) {
                    let p = 10f64.powi(digits);
                    *slot = Some((x * p).round() / p);
                } else {
                    dropped.push(format!("{name}: out of range"));
                }
            }
        };
    let sleep = field(o, &["sleep_min"])
        .and_then(|v| read(v, number_of, false))
        .or_else(|| {
            field(o, &["sleep", "sleep_hours", "睡眠"]).and_then(|v| read(v, minutes_of, false))
        });
    keep("sleep", sleep, 0.0, 1440.0, &mut d.sleep_min, 0);
    let hrv = field(o, &["hrv", "hrv_ms", "心率变异性"]).and_then(|v| read(v, number_of, true));
    keep("hrv", hrv, 5.0, 300.0, &mut d.hrv_ms, 1);
    let rhr = field(o, &["resting_hr", "rhr", "静息心率"]).and_then(|v| read(v, number_of, true));
    keep("resting_hr", rhr, 25.0, 200.0, &mut d.resting_hr, 1);
    let steps = field(o, &["steps", "步数"]).and_then(|v| read(v, number_of, false));
    keep("steps", steps, 0.0, 200_000.0, &mut d.steps, 0);
    for (k, _) in o {
        let k = k.trim().to_lowercase();
        if ![
            "sleep",
            "sleep_min",
            "sleep_hours",
            "睡眠",
            "hrv",
            "hrv_ms",
            "心率变异性",
            "resting_hr",
            "rhr",
            "静息心率",
            "steps",
            "步数",
            "date",
        ]
        .contains(&k.as_str())
        {
            dropped.push(format!("{k}: unknown field"));
        }
    }
    let date = field(o, &["date"])
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(10).collect::<String>());
    (d, date, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_shortcuts_sends() {
        let m = |v: Value| minutes_of(&v).map(|x| x.round());
        assert_eq!(m(json!(7.5)), Some(450.0));
        assert_eq!(m(json!(443)), Some(443.0));
        assert_eq!(m(json!(26580)), Some(443.0), "seconds");
        assert_eq!(m(json!("7 hr 23 min")), Some(443.0));
        assert_eq!(m(json!("7小时23分钟")), Some(443.0));
        assert_eq!(m(json!("7:23")), Some(443.0));
        assert_eq!(m(json!("443 min")), Some(443.0));
        assert_eq!(m(json!("7,5")), Some(450.0), "decimal comma");

        let (d, date, dropped) = parse(&json!({
            "Sleep": "1 hr 30 min\n2 hr\n3 hr 53 min",
            "hrv": ["41 ms", "47 ms"],
            "resting_hr": "58 count/min",
            "steps": "8,412",
            "date": "2026-12-18",
        }));
        assert_eq!(d.sleep_min, Some(443.0));
        assert_eq!(d.hrv_ms, Some(44.0));
        assert_eq!(d.resting_hr, Some(58.0));
        assert_eq!(d.steps, Some(8412.0));
        assert_eq!(date.as_deref(), Some("2026-12-18"));
        assert!(dropped.is_empty(), "{dropped:?}");

        let (d, _, dropped) =
            parse(&json!({"sleep": "30 hr", "hrv": 900, "resting_hr": "fast", "mood": 3}));
        assert_eq!(d, Figures::default());
        assert_eq!(dropped.len(), 3, "{dropped:?}");
        assert!(parse(&json!([1, 2])).2[0].contains("JSON object"));
    }
}
