//! Read-only tools the model may call while answering a question about the user's own history.
//! They return figures only: account labels and anything secret never appear in their results.

use crate::{sync, AppState};
use sealpilot_ai::{Call, Tool};
use sealpilot_core::history::{dir_name, tag_rules, HISTORY_RULES};
use sealpilot_core::query::{group, local_time, streaks, TradeFilter, GROUP_BY};
use sealpilot_core::stats::summary;
use sealpilot_core::trips::Dir;
use sealpilot_core::{RuleSettings, Trip};
use serde::Deserialize;
use serde_json::{json, Value};

/// What the user wrote on a trade: a note, their own tags, and whether it went to plan.
#[derive(Clone, Debug, Default)]
pub struct Note {
    pub text: String,
    pub tags: Vec<String>,
    pub plan: Option<bool>,
    /// The stop price the user planned.
    pub stop: Option<f64>,
    /// No stop in the note: the first loss-side stop the monitor saw stands in, as on the trades page.
    pub stop_seen: Option<f64>,
    /// Where `stop_seen` came from: the plan written while the position was open, or the monitor.
    pub stop_seen_from: &'static str,
}

impl Note {
    /// Whether the user wrote anything (a monitor-seen stop alone does not count).
    pub fn written(&self) -> bool {
        !self.text.is_empty() || !self.tags.is_empty() || self.plan.is_some() || self.stop.is_some()
    }
}

/// All closed trades with their rule tags and the user's notes, loaded once per question.
pub struct Data {
    pub trips: Vec<(i64, Trip)>,
    pub tags: Vec<Vec<&'static str>>,
    pub notes: Vec<Option<Note>>,
    pub tz: i32,
}

impl Data {
    pub async fn load(s: &AppState, rules: RuleSettings) -> anyhow::Result<Data> {
        let trips = sync::load_all_trips(s).await?;
        let refs: Vec<&Trip> = trips.iter().map(|(_, t)| t).collect();
        let tz = rules.tz_offset_min;
        let tags = tag_rules(&refs, &rules, tz);
        let notes = load_notes(s, &trips).await?;
        Ok(Data {
            trips,
            tags,
            notes,
            tz,
        })
    }

    fn select(&self, f: &TradeFilter) -> Vec<usize> {
        (0..self.trips.len())
            .filter(|&i| {
                let (a, t) = &self.trips[i];
                f.matches(*a, t, &self.tags[i], self.tz)
            })
            .collect()
    }

    fn select_with(&self, f: &TradeFilter, n: &NoteFilter) -> Result<Vec<usize>, String> {
        n.check()?;
        Ok(self
            .select(f)
            .into_iter()
            .filter(|&i| n.matches(self.notes[i].as_ref()))
            .collect())
    }

    pub fn row(&self, i: usize) -> Value {
        let (a, t) = &self.trips[i];
        let mut v = trade_json(*a, t, &self.tags[i], self.tz);
        if let Some(n) = &self.notes[i] {
            note_into(&mut v, n);
            match (n.stop, n.stop_seen) {
                (Some(_), _) => planned_risk_into(&mut v, t, n.stop),
                (None, Some(seen)) => {
                    planned_risk_into(&mut v, t, Some(seen));
                    if v.get("planned_stop").is_some() {
                        v["planned_stop_source"] = json!(n.stop_seen_from);
                    }
                }
                _ => {}
            }
        }
        v
    }

    /// The user's own tags with how many trades carry each, most used first.
    pub fn tag_counts(&self) -> Vec<(String, usize)> {
        let mut m: std::collections::BTreeMap<&str, usize> = Default::default();
        for n in self.notes.iter().flatten() {
            for t in &n.tags {
                *m.entry(t.as_str()).or_default() += 1;
            }
        }
        let mut v: Vec<(String, usize)> = m.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
        v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        v
    }

    pub fn noted(&self) -> usize {
        self.notes.iter().flatten().filter(|n| n.written()).count()
    }
}

/// Adds the user's note fields to a trade row.
pub fn note_into(v: &mut Value, n: &Note) {
    if !n.text.is_empty() {
        v["my_note"] = json!(n.text);
    }
    if !n.tags.is_empty() {
        v["my_tags"] = json!(n.tags);
    }
    if let Some(p) = n.plan {
        v["went_to_plan"] = json!(p);
    }
}

/// The planned stop, what it risked and the result in R, the same way the trades page works them out:
/// risk = largest size held × distance from the average entry to the stop.
pub fn planned_risk_into(v: &mut Value, t: &Trip, stop: Option<f64>) {
    let Some(stop) = stop.filter(|s| *s > 0.0) else {
        return;
    };
    if t.entry_px <= 0.0 {
        return;
    }
    v["planned_stop"] = json!(stop);
    let wrong_side = match t.dir {
        Dir::Long => stop >= t.entry_px,
        Dir::Short => stop <= t.entry_px,
    };
    if wrong_side {
        v["planned_stop_wrong_side"] = json!(true);
        return;
    }
    let risk = t.notional * (t.entry_px - stop).abs() / t.entry_px;
    if risk > 0.0 {
        v["planned_risk_usd"] = json!(round(risk, 2));
        v["result_r"] = json!(round(t.net / risk, 2));
    }
}

/// account_id, trip_key, note, tags (JSON), plan, stop
type NoteRow = (i64, String, String, String, Option<i64>, Option<f64>);

/// Notes for each trade, in the order of `trips`; account labels in the text are replaced.
async fn load_notes(s: &AppState, trips: &[(i64, Trip)]) -> anyhow::Result<Vec<Option<Note>>> {
    let rows: Vec<NoteRow> =
        sqlx::query_as("SELECT account_id, trip_key, note, tags, plan, stop FROM trip_notes")
            .fetch_all(&s.db)
            .await?;
    let labels = account_labels(s).await;
    let mut m: std::collections::HashMap<(i64, String), Note> = Default::default();
    for (a, k, text, tags, plan, stop) in rows {
        let mut text = Value::String(text.trim().chars().take(2000).collect());
        strip_labels(&mut text, &labels);
        let n = Note {
            text: text.as_str().unwrap_or_default().to_string(),
            tags: serde_json::from_str(&tags).unwrap_or_default(),
            plan: plan.map(|p| p != 0),
            stop,
            stop_seen: None,
            stop_seen_from: "",
        };
        if n.written() {
            m.insert((a, k), n);
        }
    }
    // With no stop in the note, the stop in the plan written while the position was open, then the
    // first stop the monitor saw, matched to a trade the way the trades page does: same account,
    // asset and direction, opened within 3 minutes (the closest wins).
    let planned: Vec<(i64, String, String, i64, f64)> = sqlx::query_as(
        "SELECT account_id, base, dir, opened_ms, stop FROM position_plans WHERE stop > 0",
    )
    .fetch_all(&s.db)
    .await?;
    let seen: Vec<(i64, String, String, i64, f64)> = sqlx::query_as(
        "SELECT account_id, base, dir, opened_ms, first_stop_px FROM trip_stop_cover WHERE first_stop_px IS NOT NULL",
    )
    .fetch_all(&s.db)
    .await?;
    const MATCH_MS: i64 = 3 * 60_000;
    let closest = |rows: &[(i64, String, String, i64, f64)], a: i64, t: &Trip| {
        let dir = dir_name(t.dir);
        rows.iter()
            .filter(|o| o.0 == a && o.1 == t.base && o.2 == dir)
            .map(|o| ((o.3 - t.opened_ms).abs(), o.4))
            .filter(|(d, _)| *d <= MATCH_MS)
            .min_by_key(|(d, _)| *d)
            .map(|(_, px)| px)
    };
    Ok(trips
        .iter()
        .map(|(a, t)| {
            let mut n = m.remove(&(*a, t.key.clone()));
            if n.as_ref().is_none_or(|n| n.stop.is_none()) {
                let found = closest(&planned, *a, t)
                    .map(|px| (px, "the plan written while the position was open"))
                    .or_else(|| closest(&seen, *a, t).map(|px| (px, "first stop the monitor saw")));
                if let Some((px, from)) = found {
                    let n = n.get_or_insert_with(Note::default);
                    n.stop_seen = Some(px);
                    n.stop_seen_from = from;
                }
            }
            n
        })
        .collect())
}

/// Filters on what the user wrote: one of their tags, the plan mark, or having a note.
#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct NoteFilter {
    my_tag: Option<String>,
    /// followed, not_followed, unmarked
    plan: Option<String>,
    has_note: Option<bool>,
}

impl NoteFilter {
    fn check(&self) -> Result<(), String> {
        match self.plan.as_deref() {
            None | Some("followed" | "not_followed" | "unmarked") => Ok(()),
            Some(p) => Err(format!(
                "plan must be followed, not_followed or unmarked, not {p:?}"
            )),
        }
    }

    fn matches(&self, n: Option<&Note>) -> bool {
        if let Some(tag) = &self.my_tag {
            let tag = tag.trim().to_lowercase();
            if !n.is_some_and(|n| n.tags.iter().any(|t| t.to_lowercase() == tag)) {
                return false;
            }
        }
        let plan = n.and_then(|n| n.plan);
        match self.plan.as_deref() {
            Some("followed") if plan != Some(true) => return false,
            Some("not_followed") if plan != Some(false) => return false,
            Some("unmarked") if plan.is_some() => return false,
            _ => {}
        }
        if let Some(h) = self.has_note {
            if n.is_some_and(|n| !n.text.is_empty()) != h {
                return false;
            }
        }
        true
    }
}

/// Groupings on what the user wrote, next to the ones in `GROUP_BY`.
const NOTE_GROUPS: &[&str] = &["my_tag", "plan"];

/// One trade as the model sees it.
pub fn trade_json(account: i64, t: &Trip, tags: &[&str], tz: i32) -> Value {
    let mut v = json!({
        "account_id": account,
        "key": t.key,
        "inst": t.inst,
        "dir": dir_name(t.dir),
        "opened": local_time(t.opened_ms, tz),
        "closed": local_time(t.closed_ms, tz),
        "hold_hours": round(t.hold_ms() as f64 / 3_600_000.0, 2),
        "entry_px": t.entry_px,
        "exit_px": t.exit_px,
        "max_qty": t.max_qty,
        "notional_usd": round(t.notional, 2),
        "gross_usd": round(t.gross, 2),
        "fee_usd": round(t.fee, 2),
        "funding_usd": round(t.funding, 2),
        "net_usd": round(t.net, 2),
        "rules_broken": tags,
    });
    if let Some(l) = t.leverage {
        v["leverage"] = json!(l);
    }
    if t.liquidated {
        v["liquidated"] = json!(true);
    }
    if t.carried {
        v["opened_before_history"] = json!(true);
    }
    if let Some(f) = &t.facts {
        v["orders"] = json!(f.orders);
        v["adds"] = json!(f.adds);
        v["adds_while_losing"] = json!(f.adds_loser);
        v["taker_share"] = json!(round(f.taker_share, 2));
    }
    v
}

pub fn round(x: f64, d: i32) -> f64 {
    let p = 10f64.powi(d);
    // + 0.0 turns -0.0 into 0.0.
    (x * p).round() / p + 0.0
}

pub fn summary_json(ts: &[&Trip]) -> Value {
    let s = summary(ts);
    json!({
        "trades": s.n, "wins": s.wins, "win_rate": round(s.win_rate, 3),
        "net_usd": round(s.net, 2), "gross_usd": round(s.gross, 2), "fee_usd": round(s.fee, 2), "funding_usd": round(s.funding, 2),
        "avg_win_usd": round(s.avg_win, 2), "avg_loss_usd": round(s.avg_loss, 2),
        "profit_factor": s.profit_factor.map(|p| round(p, 2)), "expectancy_usd": round(s.expectancy, 2),
    })
}

/// Remove account labels (string `account` fields) from a structured alert or position.
pub fn strip_labels(v: &mut Value, labels: &[String]) {
    match v {
        Value::Object(m) => {
            if m.get("account").is_some_and(Value::is_string) {
                m.remove("account");
            }
            for x in m.values_mut() {
                strip_labels(x, labels);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| strip_labels(x, labels)),
        // Free text (a custom rule's message) may quote an account's label.
        Value::String(t) => {
            for l in labels {
                if t.contains(l.as_str()) {
                    *t = t.replace(l.as_str(), "[account]");
                }
            }
        }
        _ => {}
    }
}

/// Account labels, longest first, for `strip_labels`.
pub async fn account_labels(s: &AppState) -> Vec<String> {
    let mut l: Vec<String> = sqlx::query_scalar("SELECT label FROM accounts")
        .fetch_all(&s.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|x: String| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect();
    l.sort_by_key(|x| std::cmp::Reverse(x.len()));
    l
}

fn filter_props() -> serde_json::Map<String, Value> {
    let rules: Vec<&str> = HISTORY_RULES
        .iter()
        .copied()
        .chain(["any", "none"])
        .collect();
    let v = json!({
        "from": {"type": "string", "description": "First local day, YYYY-MM-DD (by close time)"},
        "to": {"type": "string", "description": "Last local day, YYYY-MM-DD, inclusive"},
        "inst": {"type": "string", "description": "Base asset (BTC) or instrument (BTC-USDT-SWAP)"},
        "dir": {"type": "string", "enum": ["long", "short"]},
        "account_id": {"type": "integer"},
        "outcome": {"type": "string", "enum": ["win", "loss"]},
        "rule": {"type": "string", "enum": rules, "description": "Trades that broke this rule; any = broke at least one; none = broke none"},
        "min_hold_hours": {"type": "number"},
        "max_hold_hours": {"type": "number"},
        "min_net": {"type": "number", "description": "Net result in USD at least"},
        "max_net": {"type": "number", "description": "Net result in USD at most"},
        "liquidated": {"type": "boolean"},
        "my_tag": {"type": "string", "description": "Trades the user tagged with this tag of their own"},
        "plan": {"type": "string", "enum": ["followed", "not_followed", "unmarked"], "description": "Whether the user marked the trade as going to plan"},
        "has_note": {"type": "boolean", "description": "Trades the user wrote a note on"},
    });
    match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

fn object(mut props: serde_json::Map<String, Value>, extra: Value, required: &[&str]) -> Value {
    if let Value::Object(e) = extra {
        props.extend(e);
    }
    json!({"type": "object", "properties": props, "required": required})
}

pub fn definitions() -> Vec<Tool> {
    vec![
        Tool {
            name: "trade_stats".into(),
            description: "Results of the closed trades that match the filter: count, win rate, net, fees, funding, \
                averages, profit factor, longest streaks. With group_by, the same figures per group \
                (weekday and open_hour use the open time; the others the close time; rule lists each broken rule; \
                my_tag lists each of the user's own tags; plan splits by the user's to-plan mark)."
                .into(),
            schema: object(
                filter_props(),
                json!({"group_by": {"type": "string", "enum": GROUP_BY.iter().chain(NOTE_GROUPS).collect::<Vec<_>>()}}),
                &[],
            ),
        },
        Tool {
            name: "list_trades".into(),
            description: "Closed trades that match the filter, sorted, at most `limit` (default 20, max 50). \
                Each has times, prices, size, fees, funding, net result, leverage, adds and the rules it broke, \
                plus the user's own note, tags, to-plan mark and planned stop (with the risk it set and the result in R) where they wrote one."
                .into(),
            schema: object(
                filter_props(),
                json!({
                    "sort": {"type": "string", "enum": ["newest", "oldest", "worst", "best", "longest"]},
                    "limit": {"type": "integer"},
                }),
                &[],
            ),
        },
        Tool {
            name: "trade_fills".into(),
            description: "The fills (executions) of one closed trade, from list_trades' account_id and key.".into(),
            schema: json!({"type": "object", "properties": {
                "account_id": {"type": "integer"}, "key": {"type": "string"},
            }, "required": ["account_id", "key"]}),
        },
        Tool {
            name: "alerts".into(),
            description: "Live rule alerts that were sent, newest first (at most 50), with counts per rule.".into(),
            schema: json!({"type": "object", "properties": {
                "from": {"type": "string", "description": "YYYY-MM-DD"},
                "to": {"type": "string", "description": "YYYY-MM-DD, inclusive"},
                "rule": {"type": "string"},
            }, "required": []}),
        },
        Tool {
            name: "my_state".into(),
            description: "The user's daily state check-ins (mood, sleep, stress 1-5, their emotion tags, a note) and iPhone Health figures \
                (hours slept, HRV, resting heart rate, steps), newest first, \
                and how their trading went on days in each state (result per day, trades per day, share breaking a rule). \
                Only if they turned check-ins on."
                .into(),
            schema: json!({"type": "object", "properties": {}, "required": []}),
        },
        Tool {
            name: "open_positions".into(),
            description: "Positions open right now (from the last live check), with unrealized result and stop coverage, and today's result.".into(),
            schema: json!({"type": "object", "properties": {}, "required": []}),
        },
    ]
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StatsArgs {
    #[serde(flatten)]
    filter: TradeFilter,
    #[serde(flatten)]
    note: NoteFilter,
    group_by: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ListArgs {
    #[serde(flatten)]
    filter: TradeFilter,
    #[serde(flatten)]
    note: NoteFilter,
    sort: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct FillArgs {
    account_id: i64,
    key: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AlertArgs {
    from: Option<String>,
    to: Option<String>,
    rule: Option<String>,
}

fn args<T: for<'de> Deserialize<'de>>(call: &Call) -> Result<T, String> {
    // Some models send `null` for "no filter".
    let mut v = call.args.clone();
    if let Value::Object(m) = &mut v {
        m.retain(|_, x| !x.is_null() && x != "");
    }
    serde_json::from_value(v).map_err(|e| format!("bad arguments: {e}"))
}

pub struct Runner<'a> {
    pub s: &'a AppState,
    pub data: &'a Data,
}

#[async_trait::async_trait]
impl sealpilot_ai::Tools for Runner<'_> {
    async fn run(&self, call: &Call) -> Result<String, String> {
        let v = match call.name.as_str() {
            "trade_stats" => self.stats(args(call)?)?,
            "list_trades" => self.list(args(call)?)?,
            "trade_fills" => self.fills(args(call)?).await?,
            "alerts" => self.alerts(args(call)?).await?,
            "open_positions" => self.positions(),
            "my_state" => self.my_state().await?,
            other => return Err(format!("unknown tool {other}")),
        };
        Ok(v.to_string())
    }
}

impl Runner<'_> {
    async fn my_state(&self) -> Result<Value, String> {
        if !super::load(self.s).await.on(super::Feature::Mind) {
            return Ok(json!({"note": "the user has not turned on state check-ins"}));
        }
        let mut cs = super::mind::load(self.s, 60)
            .await
            .map_err(|e| e.to_string())?;
        let labels = account_labels(self.s).await;
        for c in &mut cs {
            let mut v = Value::String(std::mem::take(&mut c.note));
            strip_labels(&mut v, &labels);
            c.note = v.as_str().unwrap_or_default().to_string();
        }
        let health = super::health::load(self.s, 60)
            .await
            .map_err(|e| e.to_string())?;
        let insights = super::mind::insights(self.data, &cs, &health);
        let health_recent: Vec<Value> = health
            .iter()
            .take(30)
            .map(|h| {
                json!({"day": super::health::day_string(h.day), "sleep_hours": h.sleep_min.map(|m| round(m / 60.0, 1)),
                    "hrv_ms": h.hrv_ms, "resting_hr": h.resting_hr, "steps": h.steps})
            })
            .collect();
        let recent: Vec<Value> = cs
            .iter()
            .take(30)
            .map(|c| {
                json!({"day": local_time(c.ts, self.data.tz).get(..10), "mood": c.mood, "sleep": c.sleep,
                    "stress": c.stress, "tags": c.tags, "note": c.note})
            })
            .collect();
        Ok(json!({"checkins": recent, "iphone_health": health_recent, "insights": insights}))
    }

    fn stats(&self, a: StatsArgs) -> Result<Value, String> {
        a.filter.check()?;
        let d = self.data;
        let idx = d.select_with(&a.filter, &a.note)?;
        let refs: Vec<&Trip> = idx.iter().map(|&i| &d.trips[i].1).collect();
        if let Some(by) = a.group_by.as_deref().filter(|b| NOTE_GROUPS.contains(b)) {
            let mut m: std::collections::BTreeMap<String, Vec<&Trip>> = Default::default();
            for &i in &idx {
                let n = d.notes[i].as_ref();
                let keys: Vec<String> = if by == "plan" {
                    vec![match n.and_then(|n| n.plan) {
                        Some(true) => "followed".into(),
                        Some(false) => "not_followed".into(),
                        None => "unmarked".into(),
                    }]
                } else {
                    match n.map(|n| n.tags.clone()).filter(|t| !t.is_empty()) {
                        Some(t) => t,
                        None => vec!["(no tag)".into()],
                    }
                };
                for k in keys {
                    m.entry(k).or_default().push(&d.trips[i].1);
                }
            }
            let groups: Vec<Value> = m
                .into_iter()
                .take(120)
                .map(|(k, v)| {
                    let mut g = summary_json(&v);
                    g["group"] = json!(k);
                    g
                })
                .collect();
            return Ok(json!({"groups": groups, "total": summary_json(&refs)}));
        }
        if let Some(by) = a.group_by {
            let rows: Vec<(i64, &Trip, &[&str])> = idx
                .iter()
                .map(|&i| (d.trips[i].0, &d.trips[i].1, d.tags[i].as_slice()))
                .collect();
            let groups = group(&rows, &by, d.tz)?;
            let n = groups.len();
            let groups: Vec<Value> = groups
                .into_iter()
                .take(120)
                .map(|g| {
                    json!({
                        "group": g.key, "trades": g.s.n, "win_rate": round(g.s.win_rate, 3),
                        "net_usd": round(g.s.net, 2), "fee_usd": round(g.s.fee, 2),
                        "avg_win_usd": round(g.s.avg_win, 2), "avg_loss_usd": round(g.s.avg_loss, 2),
                        "profit_factor": g.s.profit_factor.map(|p| round(p, 2)),
                    })
                })
                .collect();
            return Ok(json!({"groups": groups, "group_count": n, "total": summary_json(&refs)}));
        }
        let (win_streak, loss_streak) = streaks(&refs);
        let mut by_close = refs.clone();
        by_close.sort_by_key(|t| t.closed_ms);
        let (mut cum, mut peak, mut dd) = (0.0f64, 0.0f64, 0.0f64);
        for t in &by_close {
            cum += t.net;
            peak = peak.max(cum);
            dd = dd.max(peak - cum);
        }
        let mut v = summary_json(&refs);
        v["longest_win_streak"] = json!(win_streak);
        v["longest_loss_streak"] = json!(loss_streak);
        v["max_drawdown_usd"] = json!(round(dd, 2));
        v["first_close"] = json!(by_close.first().map(|t| local_time(t.closed_ms, d.tz)));
        v["last_close"] = json!(by_close.last().map(|t| local_time(t.closed_ms, d.tz)));
        Ok(v)
    }

    fn list(&self, a: ListArgs) -> Result<Value, String> {
        a.filter.check()?;
        let d = self.data;
        let mut idx = d.select_with(&a.filter, &a.note)?;
        let t = |i: &usize| &d.trips[*i].1;
        match a.sort.as_deref().unwrap_or("newest") {
            "oldest" => idx.sort_by_key(|i| t(i).closed_ms),
            "worst" => idx.sort_by(|x, y| t(x).net.total_cmp(&t(y).net)),
            "best" => idx.sort_by(|x, y| t(y).net.total_cmp(&t(x).net)),
            "longest" => idx.sort_by_key(|i| std::cmp::Reverse(t(i).hold_ms())),
            _ => idx.sort_by_key(|i| std::cmp::Reverse(t(i).closed_ms)),
        }
        let total = idx.len();
        let limit = a.limit.unwrap_or(20).clamp(1, 50);
        let rows: Vec<Value> = idx.iter().take(limit).map(|&i| d.row(i)).collect();
        Ok(json!({"matching": total, "shown": rows.len(), "trades": rows}))
    }

    async fn fills(&self, a: FillArgs) -> Result<Value, String> {
        let d = self.data;
        let t = d
            .trips
            .iter()
            .find(|(acc, t)| *acc == a.account_id && t.key == a.key)
            .map(|(_, t)| t)
            .ok_or("no such trade")?;
        let fills = trade_fills(self.s, a.account_id, t, d.tz)
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({"fills": fills}))
    }

    async fn alerts(&self, a: AlertArgs) -> Result<Value, String> {
        let tz = self.data.tz;
        let parse = |s: &Option<String>| -> Result<Option<i64>, String> {
            s.as_deref()
                .map(|d| {
                    sealpilot_core::query::parse_date(d, tz)
                        .ok_or(format!("bad date {d:?}: use YYYY-MM-DD"))
                })
                .transpose()
        };
        let from = parse(&a.from)?.unwrap_or(0);
        let to = parse(&a.to)?.map(|t| t + 86_400_000).unwrap_or(i64::MAX);
        let rule = a.rule.unwrap_or_default();
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT ts, rule, message FROM alerts WHERE ts >= ? AND ts < ? AND (? = '' OR rule = ?) AND rule != 'order' ORDER BY id DESC",
        )
        .bind(from)
        .bind(to)
        .bind(&rule)
        .bind(&rule)
        .fetch_all(&self.s.db)
        .await
        .map_err(|e| e.to_string())?;
        let labels = account_labels(self.s).await;
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for (_, r, _) in &rows {
            *counts.entry(r.clone()).or_default() += 1;
        }
        let list: Vec<Value> = rows
            .iter()
            .take(50)
            .map(|(ts, r, m)| {
                let mut m: Value = serde_json::from_str(m).unwrap_or(Value::Null);
                strip_labels(&mut m, &labels);
                json!({"time": local_time(*ts, tz), "rule": r, "detail": m})
            })
            .collect();
        Ok(json!({"total": rows.len(), "per_rule": counts, "latest": list}))
    }

    fn positions(&self) -> Value {
        live_json(self.s, self.data.tz)
    }
}

/// Open positions and today's result from the last live check, without account labels.
pub fn live_json(s: &AppState, tz: i32) -> Value {
    let view = s.monitor.view.lock().expect("view lock").clone();
    let Some(v) = view else {
        return json!({"note": "no live check has run yet"});
    };
    let positions: Vec<Value> = v
        .trips
        .iter()
        .map(|t| {
            json!({
                "account_id": t.account, "inst": t.inst, "dir": dir_name(t.dir),
                "opened": local_time(t.opened_ms, tz), "entry_px": t.entry, "mark_px": t.mark,
                "qty": t.qty, "notional_usd": round(t.notional, 2), "unrealized_usd": round(t.upl, 2),
                "stop_covers_share": round(t.stop_frac, 2), "loss_if_stops_fill_usd": round(t.stop_loss, 2),
            })
        })
        .collect();
    json!({
        "checked_at": local_time(v.ts, tz),
        "today_result_usd": round(v.day_pnl.values().sum::<f64>(), 2),
        "daily_loss_limit_usd": v.daily_limit,
        "max_loss_per_trade_usd": v.max_loss,
        "positions": positions,
        "open_orders": v.orders.len(),
    })
}

/// ts, side, pos_side, px, qty, fee, realized, maker
type FillRow = (i64, String, String, f64, f64, f64, f64, bool);

/// Fills of one trade (same instrument, within its open–close window), oldest first, at most 200.
pub async fn trade_fills(
    s: &AppState,
    account: i64,
    t: &Trip,
    tz: i32,
) -> anyhow::Result<Vec<Value>> {
    let rows: Vec<FillRow> = sqlx::query_as(
        "SELECT ts, side, pos_side, px, qty, fee, realized, maker FROM fills
         WHERE account_id = ? AND inst = ? AND ts >= ? AND ts <= ? ORDER BY ts LIMIT 200",
    )
    .bind(account)
    .bind(&t.inst)
    .bind(t.opened_ms)
    .bind(t.closed_ms)
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, side, pos, px, qty, fee, realized, maker)| {
            json!({
                "ts": ts, "time": local_time(ts, tz), "side": side, "pos_side": pos, "px": px, "qty": qty,
                "fee_usd": round(fee, 4), "realized_usd": round(realized, 2), "maker": maker,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_filters() {
        let n = Note {
            text: "chased".into(),
            tags: vec!["Chase".into()],
            plan: Some(false),
            stop: None,
            stop_seen: None,
            stop_seen_from: "",
        };
        let f = |v: Value| serde_json::from_value::<NoteFilter>(v).unwrap();
        assert!(f(json!({"my_tag": "chase"})).matches(Some(&n)));
        assert!(!f(json!({"my_tag": "fomo"})).matches(Some(&n)));
        assert!(f(json!({"plan": "not_followed"})).matches(Some(&n)));
        assert!(!f(json!({"plan": "followed"})).matches(Some(&n)));
        assert!(f(json!({"plan": "unmarked"})).matches(None));
        assert!(f(json!({"has_note": false})).matches(None));
        assert!(!f(json!({"has_note": true})).matches(None));
        assert!(f(json!({"plan": "maybe"})).check().is_err());
        let mut t = Trip {
            key: "k".into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: 0,
            closed_ms: 1,
            entry_px: 100.0,
            exit_px: 95.0,
            max_qty: 1.0,
            notional: 1000.0,
            gross: -50.0,
            fee: 0.0,
            funding: 0.0,
            net: -50.0,
            liquidated: false,
            carried: false,
            leverage: None,
            facts: None,
        };
        let mut r = json!({});
        planned_risk_into(&mut r, &t, Some(98.0));
        assert_eq!(
            r,
            json!({"planned_stop": 98.0, "planned_risk_usd": 20.0, "result_r": -2.5})
        );
        t.dir = Dir::Short;
        let mut r = json!({});
        planned_risk_into(&mut r, &t, Some(98.0));
        assert_eq!(r["planned_stop_wrong_side"], true);
        let mut v = json!({});
        note_into(&mut v, &n);
        assert_eq!(
            v,
            json!({"my_note": "chased", "my_tags": ["Chase"], "went_to_plan": false})
        );
    }

    #[test]
    fn labels_are_removed_from_fields_and_free_text() {
        let mut v = json!({
            "account": "主账户",
            "rule": "custom",
            "text": "主账户 BTC 加仓三次；主账户2 正常",
            "list": [{"account": "主账户2", "inst": "BTC"}],
        });
        strip_labels(&mut v, &["主账户2".into(), "主账户".into()]);
        assert_eq!(
            v,
            json!({"rule": "custom", "text": "[account] BTC 加仓三次；[account] 正常", "list": [{"inst": "BTC"}]})
        );
    }
}
