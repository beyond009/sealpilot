//! `rules.custom`: the owner's own rules.
//!
//! - Rules written in JavaScript (docs/custom-rules.md), kept in the app's `custom_rules` table (adopted in
//!   place), run in the QuickJS [`sandbox`] (no network, files or clock; a time budget and a memory cap) on every
//!   `live.pass@1`. Their alerts become `rule.broken@1` (rule `custom`, message key `custom`), sent once per key or
//!   again after the rule's own reminder interval, as before. A rule that fails ten times in a row is turned off,
//!   with an alert.
//! - Provides the `rules:custom` [`RuleEngine`]: the enabled rules, by name.
//! - Its browser part is the "Custom rules" card on the Rules page (`settings.section`, key `custom`). Creating,
//!   editing, deleting and the replay test are this plugin's own routes ([`api`], under `/api/p/rules.custom/`);
//!   the app's old `/api/custom-rules` paths forward to them. The test's "now" is the last `live.pass@1` heard.
//! - The trades a rule sees carry the add counts (`adds`, `addsToLoser`) when the trade store knows them.
//! - Threshold proposals from the AI rule coach (`ai.coach`) are not a separate store: `ai.coach` writes the
//!   owner's rules through the kernel (`write:rules`) after the owner ticks and applies them, and `rules.core`
//!   reads them on its next pass.

pub mod api;
pub mod jsctx;
pub mod replay;
pub mod sandbox;

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use jsctx::{due, side, Ctx as JsCtx, CtxAccount, CtxOrder, CtxPosition, CtxStop, CtxTrade};
use sealpilot_kernel::events::{LivePass, RuleBroken, Severity};
use sealpilot_kernel::stores::{TradeQuery, TripRecord};
use sealpilot_kernel::{
    BoxFuture, Ctx, Manifest, Plugin, Result, RuleEngine, RuleInfo, RuleSet, MAX_ROWS,
};
use sealpilot_rules::{day_start, render, Message, RuleSettings};
use serde_json::{json, Value};
use tokio::sync::Mutex;

pub const ID: &str = "rules.custom";
/// Failed runs in a row before a rule is turned off.
pub const MAX_FAILURES: i64 = 10;
/// Closed trades a live run sees (the most recent).
pub const LIVE_TRADES: usize = 3000;
const SENT: &str = "sent";

pub struct CustomPlugin;

sealpilot_kernel::builtin!(|| Box::new(CustomPlugin));

pub fn plugin() -> Box<dyn Plugin> {
    Box::new(CustomPlugin)
}

/// One enabled rule.
#[derive(Debug, Clone)]
pub struct Row {
    pub id: i64,
    pub name: String,
    pub source: String,
    pub state: Value,
    pub failures: i64,
}

pub(crate) fn dir_of(d: sealpilot_kernel::events::Dir) -> sealpilot_rules::Dir {
    serde_json::from_value(serde_json::to_value(d).unwrap_or_default())
        .unwrap_or(sealpilot_rules::Dir::Long)
}

/// The positions, stops and orders of one pass as a rule sees them (pure).
pub fn pass_parts(
    p: &LivePass,
    accounts: &[CtxAccount],
) -> (Vec<CtxPosition>, Vec<CtxStop>, Vec<CtxOrder>) {
    let label = |id: i64| {
        accounts
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.label.clone())
            .unwrap_or_default()
    };
    let positions = p
        .trips
        .values()
        .filter(|t| t.closed_ms.is_none())
        .map(|t| {
            let ex = p
                .positions
                .iter()
                .find(|x| x.account == t.account && x.inst == t.inst && x.dir == t.dir);
            CtxPosition {
                account: t.account,
                account_label: label(t.account),
                symbol: t.inst.clone(),
                base: t.base.clone(),
                side: side(dir_of(t.dir)),
                qty: t.qty,
                entry: t.entry,
                mark: Some(t.mark),
                upl: Some(t.upl),
                notional: t.notional,
                leverage: ex.and_then(|x| x.leverage),
                liq_price: ex.and_then(|x| x.liq_px),
                opened_at: t.opened_ms,
                max_qty: t.max_qty,
                max_notional: t.max_notional,
                stop_covered: Some(t.stop_frac),
                stop_loss: Some(t.stop_loss),
            }
        })
        .collect();
    let stops = p
        .stops
        .iter()
        .map(|s| CtxStop {
            account: s.account,
            symbol: s.inst.clone(),
            side: side(dir_of(s.dir)),
            trigger: s.trigger,
            share: s.frac,
        })
        .collect();
    let orders = p
        .orders
        .iter()
        .map(|o| CtxOrder {
            account: o.account,
            symbol: o.inst.clone(),
            side: o.side.clone(),
            position_side: o.dir.map(|d| side(dir_of(d))),
            price: o.px,
            qty: o.qty,
            kind: o.kind.clone(),
            reduce_only: o.reduce_only,
        })
        .collect();
    (positions, stops, orders)
}

/// The rule's `ctx` for one pass (pure).
pub fn live_ctx<'a>(
    p: &LivePass,
    accounts: &'a [CtxAccount],
    settings: &'a RuleSettings,
) -> JsCtx<'a> {
    let (positions, stops, orders) = pass_parts(p, accounts);
    JsCtx {
        now: p.ts,
        replay: false,
        day_start: if p.day != 0 {
            p.day
        } else {
            day_start(p.ts, settings.tz_offset_min)
        },
        tz_offset_min: settings.tz_offset_min,
        lang: &settings.alert_lang,
        accounts,
        positions,
        stops,
        orders,
        day_pnl: p.day_pnl.values().sum(),
        day_pnl_by_account: p.day_pnl.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        settings,
    }
}

/// The `rule.broken@1` of a custom rule's alert.
pub fn broken(rule: &str, key: String, ts: i64, text: String) -> RuleBroken {
    let m = Message::Custom {
        rule: rule.into(),
        text,
    };
    RuleBroken {
        account: 0,
        key: None,
        rule_id: "custom".into(),
        severity: Severity::Warn,
        message: render(&m, "en"),
        alert_key: Some(key),
        ts: Some(ts),
        detail: serde_json::to_value(&m).ok(),
        msg_key: Some(m.key()),
        params: Some(m.params()),
        test: false,
    }
}

/// The text of the alert that turns a failing rule off.
pub fn off_text(lang: &str, err: &str) -> String {
    if lang == "zh" {
        format!("连续 {MAX_FAILURES} 次运行出错，已停用。最后的错误：{err}")
    } else {
        format!("turned off after {MAX_FAILURES} failed runs in a row. Last error: {err}")
    }
}

async fn enabled_rows(ctx: &Ctx) -> Result<Vec<Row>> {
    let rows = ctx
        .db()
        .fetch_all(
            "SELECT id, name, source, state, failures FROM custom_rules WHERE enabled = 1 ORDER BY id",
            &[],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| Row {
            id: r.get("id").and_then(Value::as_i64).unwrap_or(0),
            name: r.get("name").and_then(Value::as_str).unwrap_or("").into(),
            source: r.get("source").and_then(Value::as_str).unwrap_or("").into(),
            state: r
                .get("state")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(json!({})),
            failures: r.get("failures").and_then(Value::as_i64).unwrap_or(0),
        })
        .collect())
}

/// The accounts a rule sees (with their labels: `read:accounts.labels`).
pub(crate) async fn ctx_accounts(ctx: &Ctx) -> Result<Vec<CtxAccount>> {
    Ok(ctx
        .accounts()
        .list()
        .await?
        .into_iter()
        .map(|a| CtxAccount {
            id: a.id,
            label: a.label,
            exchange: a.kind,
        })
        .collect())
}

/// A closed trade as a rule sees it.
pub fn ctx_trade(r: TripRecord, accounts: &[CtxAccount]) -> CtxTrade {
    let t = r.trip;
    CtxTrade {
        account: r.account,
        account_label: accounts
            .iter()
            .find(|a| a.id == r.account)
            .map(|a| a.label.clone())
            .unwrap_or(r.account_label),
        symbol: t.inst,
        base: t.base,
        side: side(dir_of(t.dir)),
        opened_at: t.opened_ms,
        closed_at: t.closed_ms,
        entry: t.entry_px,
        exit: t.exit_px,
        max_qty: t.max_qty,
        notional: t.notional,
        gross: t.gross,
        fees: t.fee,
        funding: t.funding,
        net: t.net,
        liquidated: t.liquidated,
        leverage: t.leverage,
        adds: r.adds.map(|a| a.adds),
        adds_to_loser: r.adds.map(|a| a.adds_to_loser),
    }
}

/// The most recent `limit` closed trades, oldest close first. The store answers at most [`MAX_ROWS`] at a time,
/// so longer histories are read page by page, going back in time.
pub(crate) async fn load_trades(
    ctx: &Ctx,
    accounts: &[CtxAccount],
    limit: usize,
) -> Result<Vec<CtxTrade>> {
    let mut rows: Vec<TripRecord> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut before: Option<i64> = None;
    while rows.len() < limit {
        let want = (limit - rows.len()).min(MAX_ROWS as usize);
        let page = ctx
            .trades()
            .trips(TradeQuery {
                // Inclusive of the oldest close seen, so trades sharing it are not lost; repeats are dropped.
                to_ms: before.map(|b| b + 1),
                limit: Some(want as u32),
                ..Default::default()
            })
            .await?;
        let full = page.len() >= want;
        let mut fresh = 0;
        for r in page {
            before = Some(before.map_or(r.trip.closed_ms, |b| b.min(r.trip.closed_ms)));
            if seen.insert((r.account, r.trip.key.clone(), r.trip.closed_ms)) {
                rows.push(r);
                fresh += 1;
            }
        }
        if !full || fresh == 0 {
            break;
        }
    }
    rows.sort_by_key(|r| r.trip.closed_ms);
    let skip = rows.len().saturating_sub(limit);
    Ok(rows
        .into_iter()
        .skip(skip)
        .map(|r| ctx_trade(r, accounts))
        .collect())
}

pub struct CustomEngine {
    sent: Mutex<Option<BTreeMap<String, i64>>>,
    names: std::sync::Mutex<Vec<String>>,
    /// The last pass heard, for the replay test's "now".
    last: Arc<std::sync::Mutex<Option<LivePass>>>,
}

impl CustomEngine {
    async fn on_pass(&self, ctx: &Ctx, p: &LivePass) -> Result<Vec<RuleBroken>> {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
        let rows = enabled_rows(ctx).await?;
        *self.names.lock().unwrap_or_else(|e| e.into_inner()) =
            rows.iter().map(|r| r.name.clone()).collect();
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let settings: RuleSettings =
            serde_json::from_value(ctx.journal().rules().await?).unwrap_or_default();
        let accounts = ctx_accounts(ctx).await?;
        let trades = load_trades(ctx, &accounts, LIVE_TRADES).await?;
        let now = p.ts;
        let js = live_ctx(p, &accounts, &settings);
        let ctx_json = serde_json::to_string(&js)?;
        let trades_json = serde_json::to_string(&trades)?;
        let n = trades.len();
        let jobs: Vec<(i64, String, Value)> = rows
            .iter()
            .map(|r| (r.id, r.source.clone(), r.state.clone()))
            .collect();
        let results = tokio::task::spawn_blocking(move || {
            jobs.into_iter()
                .map(|(id, source, state)| {
                    (
                        id,
                        sandbox::Engine::load(&source).and_then(|e| {
                            e.set_trades(&trades_json)?;
                            e.run(&ctx_json, &state, n)
                        }),
                    )
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut g = self.sent.lock().await;
        if g.is_none() {
            *g = Some(ctx.kv().get(SENT).await.ok().flatten().unwrap_or_default());
        }
        let sent = g.as_mut().expect("loaded");
        let mut out = Vec::new();
        for (id, r) in results {
            let Some(row) = rows.iter().find(|x| x.id == id) else {
                continue;
            };
            match r {
                Ok(o) => {
                    ctx.db()
                        .execute(
                            "UPDATE custom_rules SET state = ?, failures = 0, last_error = NULL, last_run_at = ? WHERE id = ?",
                            &[json!(o.state.to_string()), json!(now), json!(row.id)],
                        )
                        .await?;
                    for a in o.alerts {
                        let key = format!("custom:{}:{}", row.id, a.key);
                        if due(sent, &key, &a, now) {
                            out.push(broken(&row.name, key, now, a.text));
                        }
                    }
                }
                Err(e) => {
                    let failures = row.failures + 1;
                    let off = failures >= MAX_FAILURES;
                    tracing::warn!(plugin = ID, rule = row.id, "custom rule failed: {e}");
                    ctx.db()
                        .execute(
                            "UPDATE custom_rules SET failures = ?, last_error = ?, last_run_at = ?, enabled = CASE WHEN ? THEN 0 ELSE enabled END WHERE id = ?",
                            &[json!(failures), json!(e), json!(now), json!(off), json!(row.id)],
                        )
                        .await?;
                    if off {
                        out.push(broken(
                            &row.name,
                            format!("custom:{}:off:{now}", row.id),
                            now,
                            off_text(&settings.alert_lang, &e),
                        ));
                    }
                }
            }
        }
        sent.retain(|_, ts| now - *ts <= 3 * sealpilot_rules::DAY);
        if let Err(e) = ctx.kv().set(SENT, &*sent).await {
            tracing::warn!(plugin = ID, error = %e, "sent keys not saved");
        }
        Ok(out)
    }
}

#[async_trait]
impl RuleEngine for CustomEngine {
    fn rules(&self) -> Vec<RuleInfo> {
        self.names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|n| RuleInfo {
                id: "custom".into(),
                name: n.clone(),
                name_zh: None,
            })
            .collect()
    }

    /// The custom rules need the trade history and their own memory: a dry run is not offered.
    async fn check(&self, _: &RuleSet, _: &LivePass) -> Result<Vec<RuleBroken>> {
        Ok(Vec::new())
    }
}

impl Plugin for CustomPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let last = Arc::new(std::sync::Mutex::new(None));
            let engine = Arc::new(CustomEngine {
                sent: Mutex::new(None),
                names: std::sync::Mutex::new(Vec::new()),
                last: last.clone(),
            });
            // The rule list is known before the first pass.
            if let Ok(rows) = enabled_rows(&ctx).await {
                *engine.names.lock().unwrap_or_else(|e| e.into_inner()) =
                    rows.into_iter().map(|r| r.name).collect();
            }
            ctx.provide::<dyn RuleEngine>("custom", engine.clone())?;
            let e = engine.clone();
            ctx.on::<LivePass>(move |ctx, p| {
                let e = e.clone();
                Box::pin(async move {
                    match e.on_pass(&ctx, &p).await {
                        Ok(evs) => {
                            for ev in evs {
                                if let Err(err) = ctx.emit(ev).await {
                                    tracing::warn!(plugin = ID, error = %err, "rule.broken not emitted");
                                }
                            }
                        }
                        Err(err) => tracing::warn!(plugin = ID, error = %err, "custom rules not run"),
                    }
                })
            })?;
            ctx.route(api::router(Arc::new(api::Api {
                ctx: ctx.clone(),
                last,
                replay: tokio::sync::Mutex::new(()),
            })))?;
            ctx.rpc("rules", |ctx: Ctx, _| async move {
                let rows = enabled_rows(&ctx).await?;
                Ok(json!(rows
                    .iter()
                    .map(|r| json!({"id": r.id, "name": r.name}))
                    .collect::<Vec<_>>()))
            })?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
