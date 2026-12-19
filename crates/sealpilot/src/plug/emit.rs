//! Trade events from the live monitor (RFC 0001 §6): `trade.opened@1`, `trade.closed@1`, `fill@1`,
//! `rule.broken@1` and `day.closed@1`. They are emitted next to the monitor's own work, never instead of it, and
//! a failure is logged, not returned.
//!
//! (`live.pass@1` and `account.event@1` for the rules engines are in `plug::rules_sink`.)
//!
//! - The event key of a trade is the monitor's `<account>|<inst>|<dir>|<opened_ms>`; `trade.closed` also carries
//!   the synced history's key and trip (real fee and funding split) once `sync.history` has it.
//! - `fill@1` comes from `sync.history` (stored fills, real fees), not from here.

use std::collections::BTreeMap;

use std::sync::Arc;

use sealpilot_core::live::{render, Alert, LiveTrip};
use sealpilot_exchange::stream::{Event, OrderEvent};
use sealpilot_kernel::events::{
    DayClosed, RuleBroken, SeenClose, Severity, TradeClosed, TradeOpened, Trip,
};
use sealpilot_kernel::exchange::{AccountView, CloseResult, HistorySync, StreamEvent};

pub use super::stores::dir;
use crate::AppState;

async fn send<E: sealpilot_kernel::Event>(s: &AppState, ev: E) {
    if let Err(e) = s.kernel.emit(ev).await {
        tracing::warn!("event {} not emitted: {e:#}", E::NAME);
    }
}

pub fn trip_key(t: &LiveTrip) -> String {
    format!("{}|{}", t.key, t.opened_ms)
}

/// Positions seen for the first time.
pub async fn opened(s: &AppState, trips: &[LiveTrip]) {
    for t in trips {
        send(
            s,
            TradeOpened {
                account: t.account,
                key: trip_key(t),
                base: t.base.clone(),
                dir: dir(t.dir),
                opened_ms: t.opened_ms,
                entry_px: t.entry,
                qty: t.qty,
                notional: t.notional,
                leverage: None,
                first_seen_ms: Some(t.first_seen),
            },
        )
        .await;
    }
}

/// A position closed and its result is known (or stopped being waited for).
///
/// With a result, the account's history is synced first (`sync.history`) and the event carries the synced
/// trip (real fees and funding, the history key). Without one, or when the sync cannot find the trip, it carries
/// the live view's trip with the reported result as `net`. `seen` is the position as the monitor watched it, which
/// the rules judge. Returns once the listeners (the rules engines) have handled it.
pub async fn closed(s: &Arc<AppState>, t: &LiveTrip, r: Option<&CloseResult>) {
    let net = r.map(|r| r.pnl).unwrap_or(0.0);
    let closed_ms = t.closed_ms.unwrap_or_else(crate::now_ms);
    let mut ev = TradeClosed {
        account: t.account,
        key: trip_key(t),
        trip: Trip {
            key: trip_key(t),
            inst: t.inst.clone(),
            base: t.base.clone(),
            dir: dir(t.dir),
            opened_ms: t.opened_ms,
            closed_ms,
            entry_px: t.entry,
            exit_px: t.mark,
            max_qty: t.max_qty,
            notional: t.max_notional,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated: r.is_some_and(|r| r.liquidated),
            carried: false,
            leverage: None,
        },
        history_key: None,
        reported: r.copied(),
        seen: Some(SeenClose {
            opened_ms: t.opened_ms,
            closed_ms,
            max_notional: t.max_notional,
            last_px: t.mark,
        }),
    };
    if r.is_some() {
        if let Some(h) = s.kernel.service::<dyn HistorySync>() {
            if let Err(e) = h.sync_now(t.account).await {
                tracing::warn!("sync of account {} after a close: {e:#}", t.account);
            }
            if let Some((key, trip)) = synced_trip(s, t).await {
                ev.trip = trip;
                ev.history_key = Some(key);
            }
        }
    }
    if let Err(e) = s.kernel.parallel(ev).await {
        tracing::warn!("event trade.closed not emitted: {e:#}");
    }
}

/// The synced trip of a live position: same instrument and side, closed after it opened, nearest open time.
async fn synced_trip(s: &AppState, t: &LiveTrip) -> Option<(String, Trip)> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, data FROM trips WHERE account_id = ? AND closed_ms >= ?")
            .bind(t.account)
            .bind(t.opened_ms - 60_000)
            .fetch_all(&s.db)
            .await
            .ok()?;
    let (k, x) = rows
        .into_iter()
        .filter_map(|(k, d)| Some((k, serde_json::from_str::<sealpilot_core::Trip>(&d).ok()?)))
        .filter(|(_, x)| x.inst == t.inst && x.dir == t.dir)
        .min_by_key(|(_, x)| (x.opened_ms - t.opened_ms).abs())?;
    Some((
        k,
        serde_json::from_value(serde_json::to_value(x).ok()?).ok()?,
    ))
}

fn conv<A: serde::Serialize, B: serde::de::DeserializeOwned>(a: &A) -> Option<B> {
    serde_json::from_value(serde_json::to_value(a).ok()?).ok()
}

/// An exchange view as the monitor's core types (same JSON shapes).
pub fn core_view(v: &AccountView) -> anyhow::Result<sealpilot_exchange::live::AccountView> {
    let bad = || anyhow::anyhow!("an exchange view the monitor cannot read");
    Ok(sealpilot_exchange::live::AccountView {
        positions: v
            .positions
            .iter()
            .map(|x| conv(x).ok_or_else(bad))
            .collect::<anyhow::Result<_>>()?,
        stops: v
            .stops
            .iter()
            .map(|x| conv(x).ok_or_else(bad))
            .collect::<anyhow::Result<_>>()?,
        orders: v
            .orders
            .iter()
            .map(|x| conv(x).ok_or_else(bad))
            .collect::<anyhow::Result<_>>()?,
    })
}

/// A stream event from an adapter as the monitor's event type.
pub fn library_event(e: StreamEvent) -> Event {
    match e {
        StreamEvent::Order(o) => Event::Order(OrderEvent {
            ts: o.ts,
            inst: o.inst,
            side: o.side,
            status: o.status,
            kind: o.kind,
            px: o.px,
            qty: o.qty,
            filled: o.filled,
            avg: o.avg,
            reduce_only: o.reduce_only,
            pnl: o.pnl,
            liquidation: o.liquidation,
            id: o.id,
        }),
        StreamEvent::AlgoChanged => Event::AlgoChanged,
        StreamEvent::NearLiquidation { inst, mark, liq } => {
            Event::NearLiquidation { inst, mark, liq }
        }
        StreamEvent::RiskLevel { level } => Event::RiskLevel(level),
        StreamEvent::AccountChanged => Event::AccountChanged,
    }
}

fn severity(rule: &str) -> Severity {
    match rule {
        "liquidation" | "risk_cap" | "daily_loss" | "daily_stop" | "equity_floor" => {
            Severity::Breach
        }
        "plan_prompt" | "note" => Severity::Info,
        _ => Severity::Warn,
    }
}

/// The account an alert is about: its key starts with the trip key or names the account id; otherwise the label
/// in the message. 0 when it is about no single account.
fn account_of(a: &Alert, names: &BTreeMap<i64, String>) -> i64 {
    let msg = serde_json::to_value(&a.message).unwrap_or_default();
    let label = msg
        .get("account")
        .or_else(|| msg.get("pos").and_then(|p| p.get("account")))
        .and_then(|v| v.as_str());
    if let Some(l) = label {
        if let Some((id, _)) = names.iter().find(|(_, n)| n.as_str() == l) {
            return *id;
        }
    }
    a.key
        .split('|')
        .find_map(|p| p.parse::<i64>().ok().filter(|id| names.contains_key(id)))
        .unwrap_or(0)
}

/// Rule alerts (order updates are not rules). The message is the English text with every account label
/// replaced by `[account]`.
pub async fn rules(s: &AppState, alerts: &[Alert], names: &BTreeMap<i64, String>) {
    let mut labels: Vec<String> = names.values().cloned().collect();
    labels.extend(s.plug.labels.current());
    labels.retain(|l| !l.trim().is_empty());
    labels.sort_by_key(|l| std::cmp::Reverse(l.len()));
    for a in alerts.iter().filter(|a| a.rule != "order") {
        let mut message = serde_json::Value::String(render(&a.message, "en"));
        crate::plug::strip_labels(&mut message, &labels);
        // The same message as a key and parameters, account names masked, for renderers in other languages.
        let mut masked = a.message.clone();
        if masked.account().is_some() {
            masked.set_account("[account]");
        }
        let mut params = masked.params();
        sealpilot_kernel::journal::strip_value(&mut params, &labels);
        send(
            s,
            RuleBroken {
                account: account_of(a, names),
                // Alert keys do not name the trip in a stable way; left out rather than guessed.
                key: None,
                rule_id: a.rule.clone(),
                severity: severity(&a.rule),
                message: message.as_str().unwrap_or_default().to_string(),
                alert_key: Some(a.key.clone()),
                ts: Some(a.ts),
                detail: None,
                msg_key: Some(masked.key()),
                params: Some(params),
            },
        )
        .await;
    }
}

/// The trading day rolled over: `prev` (ms, start of the day that ended).
pub async fn day_closed(s: &AppState, prev: i64, tz_offset_min: i32, tz_name: Option<&str>) {
    let local = prev + tz_offset_min as i64 * 60_000;
    let day = chrono::DateTime::from_timestamp_millis(local)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    send(
        s,
        DayClosed {
            day,
            tz: tz_name
                .map(str::to_string)
                .unwrap_or_else(|| super::stores::offset_label(tz_offset_min)),
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealpilot_core::live::{Message, PosText};

    #[test]
    fn alerts_map_to_accounts() {
        let names: BTreeMap<i64, String> = [(3, "Main".to_string()), (4, "Alt".to_string())].into();
        let a = Alert {
            rule: "long_hold".into(),
            key: "long_hold|x".into(),
            ts: 0,
            message: Message::LongHold {
                pos: PosText {
                    account: "Alt".into(),
                    inst: "BTC-USDT-SWAP".into(),
                    base: "BTC".into(),
                    dir: sealpilot_core::Dir::Long,
                    qty: 1.0,
                    entry: 1.0,
                    upl: 0.0,
                },
                age_ms: 1,
                limit_h: 1.0,
            },
        };
        assert_eq!(account_of(&a, &names), 4);
        let b = Alert {
            key: "liq_fill|3|9".into(),
            ..a.clone()
        };
        assert_eq!(account_of(&b, &names), 4, "the label wins");
        assert_eq!(severity("liquidation"), Severity::Breach);
    }
}
