//! Trade events from the live monitor (RFC 0001 §6): `trade.opened@1`, `trade.closed@1` and `day.closed@1`. They are emitted next to the monitor's own work, never instead of it, and
//! a failure is logged, not returned.
//!
//! (`live.pass@1` and `account.event@1` for the rules engines are in `plug::rules_sink`; `rule.broken@1` comes
//! from the engines and sealpilot.trial.)
//!
//! - The event key of a trade is the monitor's `<account>|<inst>|<dir>|<opened_ms>`; `trade.closed` also carries
//!   the synced history's key and trip (real fee and funding split) once `sync.history` has it.
//! - `fill@1` comes from `sync.history` (stored fills, real fees), not from here.

use std::sync::Arc;

use sealpilot_core::live::LiveTrip;
use sealpilot_exchange::stream::{Event, OrderEvent, PositionEvent};
use sealpilot_kernel::events::{DayClosed, SeenClose, TradeClosed, TradeOpened, Trip};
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
        test: false,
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
        StreamEvent::Position(p) => Event::Position(PositionEvent {
            inst: p.inst,
            dir: p.dir.map(|d| match d {
                sealpilot_kernel::events::Dir::Long => sealpilot_core::Dir::Long,
                sealpilot_kernel::events::Dir::Short => sealpilot_core::Dir::Short,
            }),
            one_way: p.one_way,
            qty: p.qty,
            entry: p.entry,
            mark: p.mark,
            upl: p.upl,
            notional: p.notional,
            opened_ms: p.opened_ms,
        }),
        StreamEvent::AlgoChanged => Event::AlgoChanged,
        StreamEvent::NearLiquidation { inst, mark, liq } => {
            Event::NearLiquidation { inst, mark, liq }
        }
        StreamEvent::RiskLevel { level } => Event::RiskLevel(level),
        StreamEvent::AccountChanged => Event::AccountChanged,
    }
}

/// The account an alert key names (`<rule>|<account>|...`), 0 when none.
pub fn account_of_key(key: &str) -> i64 {
    key.split('|')
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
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
