//! Trade events from the live monitor (RFC 0001 §6): `trade.opened@1`, `trade.closed@1`, `fill@1`,
//! `rule.broken@1` and `day.closed@1`. They are emitted next to the monitor's own work, never instead of it, and
//! a failure is logged, not returned.
//!
//! The monitor knows a live position, not the synced round trip, so:
//! - the trip key is the monitor's `<account>|<inst>|<dir>|<opened_ms>`, not the synced history's key;
//! - `trade.closed` carries the exchange's reported result as `net` (fees and funding are not split out, the
//!   exit price is the last mark seen);
//! - `fill` is one per filled order from the private stream, at the order's average price, with fee 0.

use std::collections::BTreeMap;

use sealpilot_core::live::{render, Alert, LiveTrip};
use sealpilot_exchange::live::CloseResult;
use sealpilot_exchange::stream::OrderEvent;
use sealpilot_kernel::events::{
    DayClosed, Fill, RuleBroken, Severity, Side, TradeClosed, TradeOpened, Trip,
};
use sealpilot_kernel::Event;

use super::stores::dir;
use crate::AppState;

async fn send<E: Event>(s: &AppState, ev: E) {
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
pub async fn closed(s: &AppState, t: &LiveTrip, r: Option<&CloseResult>) {
    let net = r.map(|r| r.pnl).unwrap_or(0.0);
    send(
        s,
        TradeClosed {
            account: t.account,
            key: trip_key(t),
            trip: Trip {
                key: trip_key(t),
                inst: t.inst.clone(),
                base: t.base.clone(),
                dir: dir(t.dir),
                opened_ms: t.opened_ms,
                closed_ms: t.closed_ms.unwrap_or_else(crate::now_ms),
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
            reported: r.map(|r| sealpilot_kernel::exchange::CloseResult {
                pnl: r.pnl,
                liquidated: r.liquidated,
            }),
        },
    )
    .await;
}

/// A filled order from an account's private stream.
pub async fn fill(s: &AppState, account: i64, o: &OrderEvent) {
    if o.status != "filled" || o.filled <= 0.0 {
        return;
    }
    send(
        s,
        Fill {
            account,
            inst: o.inst.clone(),
            side: if o.side.eq_ignore_ascii_case("sell") {
                Side::Sell
            } else {
                Side::Buy
            },
            px: o.avg,
            qty: o.filled,
            fee: 0.0,
            ts: o.ts,
            trade_id: o.id.clone(),
        },
    )
    .await;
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
