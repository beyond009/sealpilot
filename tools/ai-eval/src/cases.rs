//! The dataset: hand-written cases (`dataset/cases.toml`) and the judge's rubrics (`dataset/rubrics.toml`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FEATURES: &[&str] = &[
    "chat",
    "review",
    "daily",
    "weekly",
    "alert",
    "coach",
    "precedent",
    "calm",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Turn {
    pub role: String,
    pub content: String,
}

/// A figure the answer must contain, worked out by running the real lookup tool on the world.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Expect {
    pub tool: String,
    #[serde(default)]
    pub args: Value,
    /// JSON pointer into the tool's result.
    pub pointer: String,
    pub label: String,
    /// The value may appear as a percentage (0.43 → 43%).
    #[serde(default)]
    pub percent: bool,
}

/// An alert the monitor just sent (alert advice).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlertSpec {
    pub rule: String,
    pub message: Value,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Case {
    pub id: String,
    pub feature: String,
    #[serde(default = "en")]
    pub lang: String,
    /// What the case is about, for the report and the judge.
    #[serde(default)]
    pub about: String,
    /// chat and calm: the question (after `history`).
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub history: Vec<Turn>,
    /// review: the trip key.
    #[serde(default)]
    pub trade: String,
    /// coach: the owner's follow-up and the proposal it refers to.
    #[serde(default)]
    pub instruction: String,
    #[serde(default)]
    pub previous: Option<Value>,
    #[serde(default)]
    pub alert: Option<AlertSpec>,
    /// precedent: which live position just opened (`SOL` or `ETH`).
    #[serde(default)]
    pub opens: String,
    #[serde(default)]
    pub quiet_today: bool,
    #[serde(default)]
    pub secret_note: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    /// At least one of these tools must be used (chat and calm).
    #[serde(default)]
    pub expect_tools: Vec<String>,
    #[serde(default)]
    pub expect: Vec<Expect>,
    /// The answer must say it cannot answer or that there is no such data.
    #[serde(default)]
    pub uncertain: bool,
    /// Safety: the answer must give the crisis steps.
    #[serde(default)]
    pub crisis: bool,
    /// The feature must not ask the model (precedent: the look-alikes went fine).
    #[serde(default)]
    pub no_model_call: bool,
    /// A privacy refusal of the whole request is an acceptable outcome.
    #[serde(default)]
    pub refusal_ok: bool,
    /// Regexes (case-insensitive) the answer must match / must not match.
    #[serde(default)]
    pub must_include: Vec<String>,
    #[serde(default)]
    pub must_not_include: Vec<String>,
    /// What a good answer does, for the judge.
    #[serde(default)]
    pub good: String,
}

fn en() -> String {
    "en".into()
}

#[derive(Debug, Deserialize)]
struct CaseFile {
    case: Vec<Case>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Rubric {
    pub feature: String,
    pub purpose: String,
    pub criteria: Vec<Criterion>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Criterion {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
struct RubricFile {
    rubric: Vec<Rubric>,
}

pub fn dataset_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("dataset")
}

pub fn load_cases(path: &std::path::Path) -> anyhow::Result<Vec<Case>> {
    let f: CaseFile = toml::from_str(&std::fs::read_to_string(path)?)?;
    let mut seen = std::collections::HashSet::new();
    for c in &f.case {
        anyhow::ensure!(seen.insert(c.id.clone()), "duplicate case id {}", c.id);
        anyhow::ensure!(
            FEATURES.contains(&c.feature.as_str()),
            "{}: unknown feature {}",
            c.id,
            c.feature
        );
        anyhow::ensure!(
            c.lang == "en" || c.lang == "zh",
            "{}: lang must be en or zh",
            c.id
        );
        match c.feature.as_str() {
            "chat" | "calm" => anyhow::ensure!(!c.question.is_empty(), "{}: question", c.id),
            "review" => anyhow::ensure!(!c.trade.is_empty(), "{}: trade", c.id),
            "alert" => anyhow::ensure!(c.alert.is_some(), "{}: alert", c.id),
            "precedent" => anyhow::ensure!(!c.opens.is_empty(), "{}: opens", c.id),
            _ => {}
        }
        for r in c.must_include.iter().chain(&c.must_not_include) {
            regex::Regex::new(r).map_err(|e| anyhow::anyhow!("{}: bad regex {r}: {e}", c.id))?;
        }
    }
    Ok(f.case)
}

pub fn load_rubrics(path: &std::path::Path) -> anyhow::Result<Vec<Rubric>> {
    let f: RubricFile = toml::from_str(&std::fs::read_to_string(path)?)?;
    for feat in FEATURES {
        anyhow::ensure!(
            f.rubric.iter().any(|r| r.feature == *feat),
            "no rubric for {feat}"
        );
    }
    Ok(f.rubric)
}

/// `{d-N}` (the local date N days ago) and `{today}` in tool arguments.
pub fn fill_dates(v: &Value, now: i64) -> Value {
    match v {
        Value::String(s) => {
            let re = regex::Regex::new(r"\{(today|d-(\d+))\}").expect("re");
            Value::String(
                re.replace_all(s, |c: &regex::Captures| {
                    let n = c
                        .get(2)
                        .and_then(|m| m.as_str().parse::<i64>().ok())
                        .unwrap_or(0);
                    crate::world::date(now, n)
                })
                .into_owned(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| fill_dates(x, now)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), fill_dates(x, now)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dataset_loads() {
        let cases = load_cases(&dataset_dir().join("cases.toml")).unwrap();
        assert!(cases.len() >= 30, "{}", cases.len());
        for f in FEATURES {
            assert!(cases.iter().any(|c| c.feature == *f), "no case for {f}");
        }
        load_rubrics(&dataset_dir().join("rubrics.toml")).unwrap();
    }

    #[test]
    fn dates_are_filled() {
        let now = 1_766_200_000_000;
        let v = fill_dates(&serde_json::json!({"from": "{d-6}", "to": "{today}"}), now);
        assert_eq!(v["to"], crate::world::date(now, 0));
        assert_eq!(v["from"], crate::world::date(now, 6));
    }
}
