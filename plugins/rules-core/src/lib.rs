//! `rules.core`: the official default rules engine (RFC 0001: "the rules engine is a plugin").
//!
//! - Listens to `live.pass@1` (the monitor's pass over every account), `trade.closed@1` (a closed position with
//!   the exchange's result) and `account.event@1` (private streams), runs the pure rules of `sealpilot-rules`
//!   over them and emits one `rule.broken@1` per alert, with the alert key, the time, the structured message and
//!   its translation key and parameters. Account names in it are masked (`[account]`): the alert sink puts the
//!   real label back from `account`.
//! - Remembers what the rules need between passes ([`RuleState`]: sent alert keys, the last win, the daily stop)
//!   in its own storage, so a restart does not repeat alerts.
//! - Provides the `rules:core` [`RuleEngine`] (the rule list for the Rules page and the "no rules engine" guard,
//!   and a dry-run check).
//! - Serves the owner's rule settings to its browser part (the Rules page): rpc `settings`, `save_settings`
//!   (validated, saved through the kernel with `write:rules`) and `engines`.
//!
//! The conversion functions ([`pass_input`], [`closed_trip`], [`stream_fact`], [`broken`]) are pure, so the
//! engine can be checked against the golden fixtures without a kernel.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use sealpilot_kernel::events::{AccountEvent, LivePass, RuleBroken, Severity, TradeClosed};
use sealpilot_kernel::exchange::StreamEvent;
use sealpilot_kernel::{
    BoxFuture, Ctx, KernelError, Manifest, Plugin, Result, RuleEngine, RuleInfo, RuleSet,
};
use sealpilot_rules::{
    check_pass, day_start, on_close, on_stream, render, rule_name, severity, Alert, LiveTrip, Pass,
    RuleSettings, RuleState, StreamFact, RULE_IDS,
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

pub const ID: &str = "rules.core";
/// The account name in what this plugin emits.
pub const MASK: &str = "[account]";
const STATE: &str = "state";

pub struct CorePlugin;

sealpilot_kernel::builtin!(|| Box::new(CorePlugin));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(CorePlugin)
}

/// The engine of one run of the plugin: the rules' memory, loaded from storage once.
pub struct CoreEngine {
    state: Mutex<Option<RuleState>>,
}

impl CoreEngine {
    fn new() -> CoreEngine {
        CoreEngine {
            state: Mutex::new(None),
        }
    }
}

/// The owner's rules, as the rules read them (missing fields take the defaults).
pub fn settings_of(v: &Value) -> RuleSettings {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

/// The pass as the rules see it: the tracked positions (engine JSON = kernel JSON), the new keys, the failed
/// accounts and the day's results.
pub struct PassInput {
    pub trips: BTreeMap<String, LiveTrip>,
    pub new: Vec<String>,
    pub failed: BTreeSet<i64>,
    pub day_pnl: BTreeMap<i64, f64>,
    pub now: i64,
    pub day: i64,
}

impl PassInput {
    pub fn pass(&self) -> Pass<'_> {
        Pass {
            now: self.now,
            day: self.day,
            trips: &self.trips,
            new: &self.new,
            failed: &self.failed,
            day_pnl: &self.day_pnl,
        }
    }
}

pub fn pass_input(p: &LivePass, r: &RuleSettings) -> Result<PassInput> {
    let trips = p
        .trips
        .iter()
        .map(|(k, t)| Ok((k.clone(), serde_json::from_value(serde_json::to_value(t)?)?)))
        .collect::<Result<BTreeMap<String, LiveTrip>>>()?;
    Ok(PassInput {
        trips,
        new: p.opened.clone(),
        failed: p.failed.iter().copied().collect(),
        day_pnl: p.day_pnl.clone(),
        now: p.ts,
        // The monitor cuts the day where the owner's rules say; a pass without one uses the rules' offset.
        day: if p.day != 0 {
            p.day
        } else {
            day_start(p.ts, r.tz_offset_min)
        },
    })
}

/// The masked names map for a pass: every account the pass mentions shows as [`MASK`].
fn masked_names(input: &PassInput) -> BTreeMap<i64, String> {
    input
        .trips
        .values()
        .map(|t| (t.account, MASK.to_string()))
        .collect()
}

/// The closed position of a `trade.closed@1`, and its result (None: the exchange never reported it) and whether
/// it was liquidated.
pub fn closed_trip(c: &TradeClosed) -> (LiveTrip, Option<f64>, bool) {
    let t = &c.trip;
    // The rules judge the position as the monitor watched it (`seen`) when the event says; `trip` may be the
    // exchange's booked trip, whose times and size differ a little.
    let (opened_ms, closed_ms, notional, mark) = match &c.seen {
        Some(s) => (s.opened_ms, s.closed_ms, s.max_notional, s.last_px),
        None => (t.opened_ms, t.closed_ms, t.notional, t.exit_px),
    };
    // The event key is the monitor's `<account>|<inst>|<dir>|<opened_ms>`; the rules' trip key has no open time.
    let suffix = format!("|{opened_ms}");
    let key = c
        .key
        .strip_suffix(&suffix)
        .map(str::to_string)
        .unwrap_or_else(|| c.key.clone());
    let dir: sealpilot_rules::Dir =
        serde_json::from_value(serde_json::to_value(t.dir).unwrap_or_default())
            .unwrap_or(sealpilot_rules::Dir::Long);
    let trip = LiveTrip {
        key,
        account: c.account,
        inst: t.inst.clone(),
        base: t.base.clone(),
        dir,
        first_seen: opened_ms,
        opened_ms,
        entry: t.entry_px,
        mark,
        qty: 0.0,
        upl: 0.0,
        notional,
        last_qty: 0.0,
        last_upl: 0.0,
        max_qty: t.max_qty,
        max_notional: notional,
        stop_frac: 0.0,
        stop_loss: 0.0,
        closed_ms: Some(closed_ms),
        first_full_ms: None,
        first_stop: None,
    };
    match &c.reported {
        Some(r) => (trip, Some(r.pnl), r.liquidated),
        None => (trip, None, false),
    }
}

/// What the rules care about in a stream event.
pub fn stream_fact(e: &StreamEvent) -> Option<StreamFact<'_>> {
    match e {
        StreamEvent::Order(o) => Some(StreamFact::Fill {
            id: &o.id,
            inst: &o.inst,
            side: &o.side,
            status: &o.status,
            filled: o.filled,
            avg: o.avg,
            liquidation: o.liquidation,
        }),
        StreamEvent::NearLiquidation { inst, mark, liq } => Some(StreamFact::NearLiquidation {
            inst,
            mark: *mark,
            liq: *liq,
        }),
        StreamEvent::RiskLevel { level } => Some(StreamFact::RiskLevel { level }),
        _ => None,
    }
}

fn severity_of(rule: &str) -> Severity {
    match severity(rule) {
        "breach" => Severity::Breach,
        "info" => Severity::Info,
        _ => Severity::Warn,
    }
}

/// The `rule.broken@1` of one alert. `account`: the account it is about (0: none in particular).
pub fn broken(a: &Alert, account: i64) -> RuleBroken {
    // Keys of position alerts are `<rule>|<account>|<inst>|<dir>|<opened_ms>[|…]`: the trip is parts 1–4.
    let parts: Vec<&str> = a.key.split('|').collect();
    let about_trip = matches!(
        a.message,
        sealpilot_rules::Message::NoStop { .. }
            | sealpilot_rules::Message::RiskCap { .. }
            | sealpilot_rules::Message::AddLoser { .. }
            | sealpilot_rules::Message::LongHold { .. }
            | sealpilot_rules::Message::Crowded { .. }
            | sealpilot_rules::Message::OffList { .. }
            | sealpilot_rules::Message::AfterDailyLimit { .. }
            | sealpilot_rules::Message::WinRush { .. }
            | sealpilot_rules::Message::LossCap { .. }
            | sealpilot_rules::Message::Liquidated { .. }
    );
    let key = (about_trip && parts.len() >= 5).then(|| parts[1..5].join("|"));
    RuleBroken {
        account,
        key,
        rule_id: a.rule.clone(),
        severity: severity_of(&a.rule),
        message: render(&a.message, "en"),
        alert_key: Some(a.key.clone()),
        ts: Some(a.ts),
        detail: serde_json::to_value(&a.message).ok(),
        msg_key: Some(a.message.key()),
        params: Some(a.message.params()),
        test: false,
    }
}

/// The engine's answer to a self-test trade when no rule fired on it (the close rules are off).
pub fn test_answer(account: i64, ts: i64) -> RuleBroken {
    let m = sealpilot_rules::Message::Custom {
        rule: "self_test".into(),
        text: "rules.core received the test trade; no close rule is on, so no rule fired".into(),
    };
    RuleBroken {
        account,
        key: None,
        rule_id: "self_test".into(),
        severity: Severity::Info,
        message: render(&m, "en"),
        alert_key: Some(format!("self_test|{account}|{ts}")),
        ts: Some(ts),
        detail: serde_json::to_value(&m).ok(),
        msg_key: Some(m.key()),
        params: Some(m.params()),
        test: true,
    }
}

/// The account of a pass alert: the trip's, from its key; 0 for alerts about all accounts.
fn account_in_key(a: &Alert) -> i64 {
    if a.message.account().is_none() {
        return 0;
    }
    a.key
        .split('|')
        .nth(1)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0)
}

async fn rules(ctx: &Ctx) -> RuleSettings {
    match ctx.journal().rules().await {
        Ok(v) => settings_of(&v),
        Err(e) => {
            tracing::warn!(plugin = ID, error = %e, "rules not readable, using the defaults");
            RuleSettings::default()
        }
    }
}

impl CoreEngine {
    async fn with_state<T>(&self, ctx: &Ctx, f: impl FnOnce(&mut RuleState) -> T) -> T {
        let mut g = self.state.lock().await;
        if g.is_none() {
            *g = Some(
                ctx.kv()
                    .get::<RuleState>(STATE)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            );
        }
        let st = g.as_mut().expect("loaded");
        let out = f(st);
        if let Err(e) = ctx.kv().set(STATE, &*st).await {
            tracing::warn!(plugin = ID, error = %e, "rule state not saved");
        }
        out
    }

    async fn on_pass(&self, ctx: &Ctx, p: &LivePass) -> Result<Vec<RuleBroken>> {
        let r = rules(ctx).await;
        let input = pass_input(p, &r)?;
        let names = masked_names(&input);
        let alerts = self
            .with_state(ctx, |st| check_pass(st, &input.pass(), &r, &names))
            .await;
        Ok(alerts
            .iter()
            .map(|a| broken(a, account_in_key(a)))
            .collect())
    }

    async fn on_closed(&self, ctx: &Ctx, c: &TradeClosed) -> Vec<RuleBroken> {
        let r = rules(ctx).await;
        let (t, pnl, liq) = closed_trip(c);
        if c.test {
            return self.on_test_close(ctx, c, &t, pnl, liq, &r).await;
        }
        let alerts = self
            .with_state(ctx, |st| on_close(st, &t, pnl, liq, &r, MASK))
            .await;
        alerts.iter().map(|a| broken(a, c.account)).collect()
    }

    /// The owner's pipeline self-test: the synthetic trade is judged on a copy of the rules' memory, which is
    /// dropped (no last win, no sent key, nothing saved). Every answer is marked `test`. When no rule fires (the
    /// owner switched the close rules off) the engine still answers with a `self_test` message, so the test
    /// shows the engine heard the trade.
    async fn on_test_close(
        &self,
        ctx: &Ctx,
        c: &TradeClosed,
        t: &LiveTrip,
        pnl: Option<f64>,
        liq: bool,
        r: &RuleSettings,
    ) -> Vec<RuleBroken> {
        let mut copy = {
            let mut g = self.state.lock().await;
            if g.is_none() {
                *g = Some(
                    ctx.kv()
                        .get::<RuleState>(STATE)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                );
            }
            g.clone().unwrap_or_default()
        };
        // A sent key from an earlier test must not hide this one: the copy forgets what was sent.
        copy.sent.clear();
        let mut out: Vec<RuleBroken> = on_close(&mut copy, t, pnl, liq, r, MASK)
            .iter()
            .map(|a| broken(a, c.account))
            .collect();
        if out.is_empty() {
            let ts = c.trip.closed_ms;
            out.push(test_answer(c.account, ts));
        }
        for b in &mut out {
            b.test = true;
        }
        out
    }

    async fn on_account(&self, ctx: &Ctx, e: &AccountEvent) -> Vec<RuleBroken> {
        let Some(f) = stream_fact(&e.event) else {
            return Vec::new();
        };
        let r = rules(ctx).await;
        on_stream(e.account, MASK, &f, e.ts, &r)
            .map(|a| vec![broken(&a, e.account)])
            .unwrap_or_default()
    }
}

#[async_trait]
impl RuleEngine for CoreEngine {
    fn rules(&self) -> Vec<RuleInfo> {
        rule_list()
    }

    async fn check(&self, rules: &RuleSet, pass: &LivePass) -> Result<Vec<RuleBroken>> {
        let r = settings_of(&serde_json::to_value(rules)?);
        let input = pass_input(pass, &r)?;
        let mut st = self.state.lock().await.clone().unwrap_or_default();
        let names = masked_names(&input);
        Ok(check_pass(&mut st, &input.pass(), &r, &names)
            .iter()
            .map(|a| broken(a, account_in_key(a)))
            .collect())
    }
}

/// The built-in rules with their names.
pub fn rule_list() -> Vec<RuleInfo> {
    RULE_IDS
        .iter()
        .map(|id| RuleInfo {
            id: id.to_string(),
            name: rule_name(id, false).to_string(),
            name_zh: Some(rule_name(id, true).to_string()),
        })
        .collect()
}

async fn emit_all(ctx: &Ctx, evs: Vec<RuleBroken>) {
    for ev in evs {
        if let Err(e) = ctx.emit(ev).await {
            tracing::warn!(plugin = ID, error = %e, "rule.broken not emitted");
        }
    }
}

/// Checks and saves the Rules page's settings; problems come back as a bad configuration.
async fn save_settings(ctx: &Ctx, v: Value) -> Result<Value> {
    let r: RuleSettings = serde_json::from_value(v.clone())
        .map_err(|e| KernelError::InvalidConfig(vec![format!("the rules do not read: {e}")]))?;
    let p = r.problems();
    if !p.is_empty() {
        return Err(KernelError::InvalidConfig(p.iter().map(|x| x.to_string()).collect()).into());
    }
    ctx.journal().set_rules(v).await
}

impl Plugin for CorePlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let engine = Arc::new(CoreEngine::new());
            ctx.provide::<dyn RuleEngine>("core", engine.clone())?;
            let e = engine.clone();
            ctx.on::<LivePass>(move |ctx, p| {
                let e = e.clone();
                Box::pin(async move {
                    match e.on_pass(&ctx, &p).await {
                        Ok(evs) => emit_all(&ctx, evs).await,
                        Err(err) => tracing::warn!(plugin = ID, error = %err, "pass not checked"),
                    }
                })
            })?;
            let e = engine.clone();
            ctx.on::<TradeClosed>(move |ctx, c| {
                let e = e.clone();
                Box::pin(async move {
                    let evs = e.on_closed(&ctx, &c).await;
                    emit_all(&ctx, evs).await
                })
            })?;
            let e = engine.clone();
            ctx.on::<AccountEvent>(move |ctx, a| {
                let e = e.clone();
                Box::pin(async move {
                    let evs = e.on_account(&ctx, &a).await;
                    emit_all(&ctx, evs).await
                })
            })?;
            ctx.rpc("settings", |ctx: Ctx, _| async move {
                ctx.journal().rules().await
            })?;
            ctx.rpc("save_settings", |ctx: Ctx, v| async move {
                save_settings(&ctx, v).await
            })?;
            ctx.rpc("engines", |ctx: Ctx, _| async move {
                // Every running engine (service name) and what it checks.
                let engines: Vec<Value> = ctx
                    .all::<dyn RuleEngine>()
                    .into_iter()
                    .map(|(name, e)| json!({"name": name, "rules": e.rules()}))
                    .collect();
                Ok(json!({"active": engines, "rules": rule_list()}))
            })?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
