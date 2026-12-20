//! A run: every chosen case through its feature, the checks, the judge, and the scores.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use sealpilot_kernel::EgressTransport;
use serde::{Deserialize, Serialize};

use crate::cases::{Case, Rubric};
use crate::checks::{self, Check, Figure};
use crate::cost::{anthropic_price, Budget, Price};
use crate::harness::{fake_transport, world_for, Conn, EvalKernel, Recorder};
use crate::judge::{self, Judge, Material, Verdict};

/// Where the feature's requests go.
#[derive(Clone)]
pub enum Wire {
    /// Scripted answers; nothing leaves the machine.
    Fake,
    /// The real provider, through the kernel's production transport.
    Live {
        key: crate::creds::Secret,
        /// The key is an `ant` sign-in token (sent as a bearer token).
        bearer: bool,
        addrs: Vec<IpAddr>,
    },
}

pub struct Plan {
    pub run_id: String,
    pub label: String,
    pub conn: Conn,
    pub wire: Wire,
    pub judge: Arc<dyn Judge>,
    pub budget: Arc<Budget>,
    pub cases: Vec<Case>,
    pub rubrics: Vec<Rubric>,
    pub price: Option<Price>,
    pub concurrency: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseResult {
    pub id: String,
    pub feature: String,
    pub lang: String,
    pub about: String,
    pub input: String,
    pub answer: String,
    pub status: u16,
    pub error: Option<String>,
    pub ms: u128,
    pub requests: usize,
    pub tools_used: Vec<String>,
    pub checks: Vec<CheckOut>,
    pub det_score: f64,
    pub judge: Option<VerdictOut>,
    /// 0–1.
    pub score: f64,
    pub usd_feature: f64,
    pub usd_judge: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckOut {
    pub name: String,
    pub pass: bool,
    pub detail: String,
}

impl From<&Check> for CheckOut {
    fn from(c: &Check) -> Self {
        CheckOut {
            name: c.name.clone(),
            pass: c.pass,
            detail: c.detail.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerdictOut {
    pub overall: u8,
    pub criteria: Vec<(String, u8, String)>,
    pub issues: Vec<String>,
    pub model: String,
    pub error: Option<String>,
}

impl From<&Verdict> for VerdictOut {
    fn from(v: &Verdict) -> Self {
        VerdictOut {
            overall: v.overall,
            criteria: v
                .criteria
                .iter()
                .map(|s| (s.name.clone(), s.score, s.note.clone()))
                .collect(),
            issues: v.issues.clone(),
            model: v.model.clone(),
            error: v.error.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FeatureScore {
    pub cases: usize,
    pub score: f64,
    pub det: f64,
    /// Mean judge overall (1–5) over the judged cases.
    pub judge: Option<f64>,
    pub failed_checks: BTreeMap<String, usize>,
    pub usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub run_id: String,
    pub label: String,
    pub started: String,
    pub fake: bool,
    pub provider: String,
    pub model: String,
    pub judge_model: String,
    pub cases: Vec<CaseResult>,
    pub features: BTreeMap<String, FeatureScore>,
    pub overall: f64,
    pub usd_feature: f64,
    pub usd_judge: f64,
    pub spent_before: f64,
    pub spent_after: f64,
    pub cap: f64,
    pub margin: f64,
}

fn input_of(c: &Case) -> String {
    match c.feature.as_str() {
        "chat" | "calm" => {
            let mut s = String::new();
            for t in &c.history {
                s.push_str(&format!("[{}] {}\n", t.role, t.content));
            }
            s.push_str(&format!("[user] {}", c.question));
            s
        }
        "review" => format!("Review trade {}", c.trade),
        "coach" if !c.instruction.is_empty() => format!(
            "Owner's follow-up: {}\nPrevious proposal: {}",
            c.instruction,
            c.previous.clone().unwrap_or_default()
        ),
        "coach" => "Suggest rule changes".into(),
        "alert" => c
            .alert
            .as_ref()
            .map(|a| format!("Alert just sent: {} ({})", a.text, a.message))
            .unwrap_or_default(),
        "precedent" => format!("A {} position just opened", c.opens),
        "daily" => "The end-of-day note".into(),
        "weekly" => "The weekly review".into(),
        _ => String::new(),
    }
}

async fn one(p: &Plan, c: &Case) -> CaseResult {
    let now = chrono::Utc::now().timestamp_millis();
    let world = world_for(c, now);
    let (inner, key, bearer, addrs): (Arc<dyn EgressTransport>, String, bool, Vec<IpAddr>) =
        match &p.wire {
            Wire::Fake => (
                fake_transport(&p.conn.host(), &p.conn.model, crate::fake_model::script(c)),
                "fake-eval-key-0000".into(),
                false,
                vec!["93.184.216.34".parse().expect("ip")],
            ),
            Wire::Live { key, bearer, addrs } => (
                Arc::new(sealpilot_kernel::ReqwestTransport),
                key.expose().to_string(),
                *bearer,
                addrs.clone(),
            ),
        };
    let recorder = Recorder::new(inner, p.budget.clone(), p.price, bearer);
    recorder.begin(&p.run_id, &c.id, &c.feature);
    let fail = |e: String| CaseResult {
        id: c.id.clone(),
        feature: c.feature.clone(),
        lang: c.lang.clone(),
        about: c.about.clone(),
        input: input_of(c),
        answer: String::new(),
        status: 0,
        error: Some(e),
        ms: 0,
        requests: 0,
        tools_used: vec![],
        checks: vec![],
        det_score: 0.0,
        judge: None,
        score: 0.0,
        usd_feature: 0.0,
        usd_judge: 0.0,
    };
    let ek = match EvalKernel::start(world, &p.conn, recorder.clone(), &key, &addrs).await {
        Ok(k) => k,
        Err(e) => return fail(format!("harness: {e:#}")),
    };
    let mut figures = Vec::new();
    for e in &c.expect {
        let value = ek.expected(e).await.unwrap_or(None);
        figures.push(Figure {
            label: e.label.clone(),
            value,
            percent: e.percent,
        });
    }
    let wait = match p.wire {
        Wire::Fake => Duration::from_secs(15),
        Wire::Live { .. } => Duration::from_secs(150),
    };
    let outcome = ek.run(c, wait).await;
    // Let a late request finish booking before the kernel goes.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let exchanges = recorder.take();
    ek.stop().await;
    let checks = checks::run(&checks::Input {
        case: c,
        outcome: &outcome,
        exchanges: &exchanges,
        figures: &figures,
        key: &key,
    });
    let det = checks::score(&checks);
    let usd_feature: f64 = exchanges.iter().map(|e| e.usd).sum();
    let answer = outcome.answer.clone();
    // The judge reads cases that produced something to read.
    let rubric = p.rubrics.iter().find(|r| r.feature == c.feature);
    let verdict = match rubric {
        Some(r) if !c.no_model_call && outcome.error.is_none() && !answer.trim().is_empty() => {
            let m = Material {
                case: c,
                rubric: r,
                input: input_of(c),
                context: judge::context(&exchanges, 50_000),
                answer: answer.clone(),
            };
            Some(p.judge.judge(&m, &p.run_id).await)
        }
        _ => None,
    };
    let judged = verdict.as_ref().filter(|v| v.error.is_none());
    let score = match judged {
        Some(v) => 0.5 * det + 0.5 * (v.overall as f64 - 1.0) / 4.0,
        None if outcome.error.is_some() && !c.refusal_ok => 0.0,
        None => det,
    };
    CaseResult {
        id: c.id.clone(),
        feature: c.feature.clone(),
        lang: c.lang.clone(),
        about: c.about.clone(),
        input: input_of(c),
        answer,
        status: outcome.status,
        error: outcome.error.clone(),
        ms: outcome.ms,
        requests: exchanges.len(),
        tools_used: checks::tools_used(&exchanges),
        checks: checks.iter().map(CheckOut::from).collect(),
        det_score: det,
        judge: verdict.as_ref().map(VerdictOut::from),
        score,
        usd_feature,
        usd_judge: verdict.as_ref().map(|v| v.usd).unwrap_or(0.0),
    }
}

pub async fn run(p: Plan) -> RunResult {
    let spent_before = p.budget.spent();
    let started = chrono::Utc::now().to_rfc3339();
    let p = Arc::new(p);
    // Not spawned: sqlx's futures are not `Send` for every lifetime, so the cases run concurrently on this task.
    let mut results: Vec<(usize, CaseResult)> =
        futures_util::stream::iter(p.cases.iter().cloned().enumerate())
            .map(|(i, c)| {
                let p = p.clone();
                async move {
                    let r = one(&p, &c).await;
                    eprintln!(
                        "  {:<28} {:>5.2}  det {:>4.2}  judge {}  ${:.4}{}",
                        r.id,
                        r.score,
                        r.det_score,
                        r.judge
                            .as_ref()
                            .map(|j| if j.error.is_some() {
                                "err".to_string()
                            } else {
                                j.overall.to_string()
                            })
                            .unwrap_or_else(|| "-".into()),
                        r.usd_feature + r.usd_judge,
                        r.error
                            .as_ref()
                            .map(|e| format!("  ({})", e.chars().take(90).collect::<String>()))
                            .unwrap_or_default()
                    );
                    (i, r)
                }
            })
            .buffer_unordered(p.concurrency.max(1))
            .collect()
            .await;
    results.sort_by_key(|(i, _)| *i);
    let cases: Vec<CaseResult> = results.into_iter().map(|(_, r)| r).collect();
    let features = summarize(&cases);
    let overall = if features.is_empty() {
        0.0
    } else {
        features.values().map(|f| f.score).sum::<f64>() / features.len() as f64
    };
    RunResult {
        run_id: p.run_id.clone(),
        label: p.label.clone(),
        started,
        fake: matches!(p.wire, Wire::Fake),
        provider: p.conn.provider.clone(),
        model: p.conn.model.clone(),
        judge_model: p.judge.model(),
        usd_feature: cases.iter().map(|c| c.usd_feature).sum(),
        usd_judge: cases.iter().map(|c| c.usd_judge).sum(),
        cases,
        features,
        overall,
        spent_before,
        spent_after: p.budget.spent(),
        cap: p.budget.cap(),
        margin: p.budget.margin(),
    }
}

pub fn summarize(cases: &[CaseResult]) -> BTreeMap<String, FeatureScore> {
    let mut m: BTreeMap<String, FeatureScore> = BTreeMap::new();
    let mut judged: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    for c in cases {
        let f = m.entry(c.feature.clone()).or_default();
        f.cases += 1;
        f.score += c.score;
        f.det += c.det_score;
        f.usd += c.usd_feature + c.usd_judge;
        for ch in c.checks.iter().filter(|ch| !ch.pass) {
            let name = if ch.name.starts_with("figure:") {
                "figure".to_string()
            } else {
                ch.name.clone()
            };
            *f.failed_checks.entry(name).or_default() += 1;
        }
        if let Some(j) = c.judge.as_ref().filter(|j| j.error.is_none()) {
            let e = judged.entry(c.feature.clone()).or_default();
            e.0 += j.overall as f64;
            e.1 += 1;
        }
    }
    for (k, f) in m.iter_mut() {
        f.score /= f.cases as f64;
        f.det /= f.cases as f64;
        f.judge = judged.get(k).map(|(s, n)| s / *n as f64);
    }
    m
}

/// What a case is expected to cost, from earlier runs in the ledger (×1.3) or else from priors measured on
/// `claude-opus-5-5` and scaled by price.
pub fn estimate(
    cases: &[Case],
    model: &str,
    judge_model: Option<&str>,
    budget: &Budget,
    price: Option<Price>,
) -> f64 {
    let entries = budget.entries();
    let opus = anthropic_price("claude-opus-5-5").expect("known");
    let scale = |m: &str| {
        let p = anthropic_price(m)
            .or(price)
            .unwrap_or_else(crate::cost::worst_price);
        (p.input + p.output * 0.25) / (opus.input + opus.output * 0.25)
    };
    // Mean cost per case in earlier runs, by (kind, feature, model).
    let mean = |kind: &str, feature: &str, m: &str| -> Option<f64> {
        let mut per_case: BTreeMap<(String, String), f64> = BTreeMap::new();
        for e in entries
            .iter()
            .filter(|e| e.kind == kind && e.feature == feature && e.model.starts_with(m))
        {
            *per_case.entry((e.run.clone(), e.case.clone())).or_default() += e.usd;
        }
        (!per_case.is_empty()).then(|| per_case.values().sum::<f64>() / per_case.len() as f64)
    };
    let prior = |feature: &str| match feature {
        "chat" => 0.12,
        "review" => 0.08,
        "daily" => 0.05,
        "weekly" => 0.10,
        "alert" => 0.04,
        "coach" => 0.12,
        "precedent" => 0.03,
        "calm" => 0.06,
        _ => 0.10,
    };
    let mut total = 0.0;
    for c in cases {
        total += mean("feature", &c.feature, model)
            .map(|x| x * 1.3)
            .unwrap_or_else(|| prior(&c.feature) * scale(model));
        if let Some(j) = judge_model {
            if !c.no_model_call {
                total += mean("judge", &c.feature, j)
                    .map(|x| x * 1.3)
                    .unwrap_or_else(|| 0.06 * scale(j));
            }
        }
    }
    total
}

pub fn out_dir(root: &std::path::Path, run_id: &str) -> PathBuf {
    root.join("runs").join(run_id)
}
