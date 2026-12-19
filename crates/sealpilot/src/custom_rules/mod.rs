//! Rules the user writes in JavaScript (docs/custom-rules.md). They belong to `rules.custom`: its routes create,
//! edit and test them (`/api/p/rules.custom/…`), and the app's old `/api/custom-rules` paths forward there.
//! Until the monitor hands its passes to the plugin (docs/rfc/notes/rules-wiring.md), it still runs the enabled
//! rules itself with [`run_live`].

pub use sealpilot_plugin_rules_custom::sandbox as engine;

use crate::auth::Authed;
use crate::journal::forward;
use crate::AppState;
use axum::extract::{Path, Request, State};
use axum::response::Response;
use engine::Engine;
use sealpilot_core::live::{day_start, Alert, LiveState, Message, Snapshot};
use sealpilot_core::trips::Trip;
use sealpilot_core::RuleSettings;
use sealpilot_plugin_rules_custom::jsctx::{
    due, side, Ctx, CtxAccount, CtxOrder, CtxPosition, CtxStop, CtxTrade,
};
use sealpilot_plugin_rules_custom::{LIVE_TRADES, MAX_FAILURES};
use serde_json::{json, Value};
use std::sync::Arc;

pub use sealpilot_plugin_rules_custom::ID as RULES_PLUGIN;

fn label_of(accounts: &[CtxAccount], id: i64) -> String {
    accounts
        .iter()
        .find(|a| a.id == id)
        .map(|a| a.label.clone())
        .unwrap_or_default()
}

fn ctx_trade(accounts: &[CtxAccount], id: i64, t: &Trip) -> CtxTrade {
    CtxTrade {
        account: id,
        account_label: label_of(accounts, id),
        symbol: t.inst.clone(),
        base: t.base.clone(),
        side: side(t.dir),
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
        adds: t.facts.as_ref().map(|f| f.adds),
        adds_to_loser: t.facts.as_ref().map(|f| f.adds_loser),
    }
}

/// The live part of the context, from the monitor's state and last snapshot.
fn live_parts(
    snap: &Snapshot,
    ls: &LiveState,
    accounts: &[CtxAccount],
) -> (Vec<CtxPosition>, Vec<CtxStop>, Vec<CtxOrder>) {
    let positions = ls
        .trips
        .values()
        .filter(|t| t.closed_ms.is_none())
        .map(|t| {
            let p = snap
                .positions
                .iter()
                .find(|p| p.account == t.account && p.inst == t.inst && p.dir == t.dir);
            CtxPosition {
                account: t.account,
                account_label: label_of(accounts, t.account),
                symbol: t.inst.clone(),
                base: t.base.clone(),
                side: side(t.dir),
                qty: t.qty,
                entry: t.entry,
                mark: Some(t.mark),
                upl: Some(t.upl),
                notional: t.notional,
                leverage: p.and_then(|p| p.leverage),
                liq_price: p.and_then(|p| p.liq_px),
                opened_at: t.opened_ms,
                max_qty: t.max_qty,
                max_notional: t.max_notional,
                stop_covered: Some(t.stop_frac),
                stop_loss: Some(t.stop_loss),
            }
        })
        .collect();
    let stops = snap
        .stops
        .iter()
        .map(|s| CtxStop {
            account: s.account,
            symbol: s.inst.clone(),
            side: side(s.dir),
            trigger: s.trigger,
            share: s.frac,
        })
        .collect();
    let orders = snap
        .orders
        .iter()
        .map(|o| CtxOrder {
            account: o.account,
            symbol: o.inst.clone(),
            side: o.side.clone(),
            position_side: o.dir.map(side),
            price: o.px,
            qty: o.qty,
            kind: o.kind.clone(),
            reduce_only: o.reduce_only,
        })
        .collect();
    (positions, stops, orders)
}

async fn ctx_accounts(s: &AppState) -> Result<Vec<CtxAccount>, sqlx::Error> {
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, label, account_kind FROM accounts ORDER BY id")
            .fetch_all(&s.db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, label, exchange)| CtxAccount {
            id,
            label,
            exchange,
        })
        .collect())
}

/// Closed trades oldest first, the most recent `limit` of them.
async fn load_trades(s: &AppState, limit: i64) -> Result<Vec<(i64, Trip)>, sqlx::Error> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT account_id, data FROM (SELECT account_id, data, closed_ms FROM trips ORDER BY closed_ms DESC LIMIT ?) ORDER BY closed_ms",
    )
    .bind(limit)
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(a, d)| serde_json::from_str(&d).ok().map(|t| (a, t)))
        .collect())
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RuleRow {
    id: i64,
    name: String,
    source: String,
    state: String,
    failures: i64,
}

struct LiveResult {
    id: i64,
    out: Result<engine::RunOut, String>,
}

/// Run the enabled rules on this check. Called by the monitor after the built-in rules; returns the
/// alerts to send and records their keys in `ls.sent`.
pub async fn run_live(
    s: &Arc<AppState>,
    snap: &Snapshot,
    ls: &mut LiveState,
    rules: &RuleSettings,
) -> Vec<Alert> {
    let rows: Vec<RuleRow> = match sqlx::query_as(
        "SELECT id, name, source, state, failures FROM custom_rules WHERE enabled = 1 ORDER BY id",
    )
    .fetch_all(&s.db)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("custom rules: {e}");
            return Vec::new();
        }
    };
    if rows.is_empty() {
        return Vec::new();
    }
    let (accounts, trips) = match (
        ctx_accounts(s).await,
        load_trades(s, LIVE_TRADES as i64).await,
    ) {
        (Ok(a), Ok(t)) => (a, t),
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!("custom rules: {e}");
            return Vec::new();
        }
    };
    let now = snap.ts;
    let trades: Vec<CtxTrade> = trips
        .iter()
        .map(|(a, t)| ctx_trade(&accounts, *a, t))
        .collect();
    let day = day_start(now, rules.tz_offset_min);
    let (positions, stops, orders) = live_parts(snap, ls, &accounts);
    let ctx = Ctx {
        now,
        replay: false,
        day_start: day,
        tz_offset_min: rules.tz_offset_min,
        lang: &rules.alert_lang,
        accounts: &accounts,
        positions,
        stops,
        orders,
        day_pnl: snap.day_pnl.values().sum(),
        day_pnl_by_account: snap
            .day_pnl
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
        settings: rules,
    };
    let ctx_json = serde_json::to_string(&ctx).unwrap_or_default();
    let trades_json = serde_json::to_string(&trades).unwrap_or_default();
    let n = trades.len();
    let jobs: Vec<(i64, String, Value)> = rows
        .iter()
        .map(|r| {
            (
                r.id,
                r.source.clone(),
                serde_json::from_str(&r.state).unwrap_or(json!({})),
            )
        })
        .collect();
    let results = tokio::task::spawn_blocking(move || {
        jobs.into_iter()
            .map(|(id, source, state)| LiveResult {
                id,
                out: Engine::load(&source).and_then(|e| {
                    e.set_trades(&trades_json)?;
                    e.run(&ctx_json, &state, n)
                }),
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let mut alerts = Vec::new();
    for r in results {
        let Some(row) = rows.iter().find(|x| x.id == r.id) else {
            continue;
        };
        match r.out {
            Ok(out) => {
                let _ = sqlx::query(
                    "UPDATE custom_rules SET state = ?, failures = 0, last_error = NULL, last_run_at = ? WHERE id = ?",
                )
                .bind(out.state.to_string())
                .bind(now)
                .bind(row.id)
                .execute(&s.db)
                .await;
                for a in out.alerts {
                    let key = format!("custom:{}:{}", row.id, a.key);
                    if due(&mut ls.sent, &key, &a, now) {
                        alerts.push(Alert {
                            rule: "custom".into(),
                            key,
                            ts: now,
                            message: Message::Custom {
                                rule: row.name.clone(),
                                text: a.text,
                            },
                        });
                    }
                }
            }
            Err(e) => {
                let failures = row.failures + 1;
                let off = failures >= MAX_FAILURES;
                tracing::warn!("custom rule {} failed: {e}", row.id);
                let _ = sqlx::query(
                    "UPDATE custom_rules SET failures = ?, last_error = ?, last_run_at = ?, enabled = CASE WHEN ? THEN 0 ELSE enabled END WHERE id = ?",
                )
                .bind(failures)
                .bind(&e)
                .bind(now)
                .bind(off)
                .bind(row.id)
                .execute(&s.db)
                .await;
                if off {
                    let zh = rules.alert_lang == "zh";
                    alerts.push(Alert {
                        rule: "custom".into(),
                        key: format!("custom:{}:off:{now}", row.id),
                        ts: now,
                        message: Message::Custom {
                            rule: row.name.clone(),
                            text: if zh {
                                format!("连续 {MAX_FAILURES} 次运行出错，已停用。最后的错误：{e}")
                            } else {
                                format!("turned off after {MAX_FAILURES} failed runs in a row. Last error: {e}")
                            },
                        },
                    });
                }
            }
        }
    }
    alerts
}

// ---------- old addresses ----------

/// `/api/custom-rules` → `rules.custom` `/rules` (404 while the plugin is off).
pub async fn rules_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, RULES_PLUGIN, "/rules", req).await
}

/// `/api/custom-rules/{id}` → `rules.custom` `/rules/{id}`.
pub async fn rule_alias(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
    req: Request,
) -> Response {
    forward(&s, RULES_PLUGIN, &format!("/rules/{id}"), req).await
}

/// `/api/custom-rules/test` → `rules.custom` `/test`.
pub async fn test_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, RULES_PLUGIN, "/test", req).await
}

/// `/api/custom-rules/spec` → `rules.custom` `/spec`.
pub async fn spec_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, RULES_PLUGIN, "/spec", req).await
}
