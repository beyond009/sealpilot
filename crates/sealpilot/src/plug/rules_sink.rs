//! The app's side of the rules engines (see `docs/rfc/notes/rules-wiring.md`): what the monitor emits for them
//! and where their `rule.broken@1` events go.
//!
//! - [`live_pass`] and [`account_event`]: the monitor's pass and private-stream events as `live.pass@1` and
//!   `account.event@1`, which `rules.core` and `rules.custom` check.
//! - [`store_and_send`]: one `rule.broken@1` stored in `alerts` and delivered, with the account's real label put
//!   back and the text rendered in the owner's language (the kernel `Locale`, i.e. the Rules page's alert
//!   language). [`spawn`] runs it for every `rule.broken@1` from a `rules.*` engine.
//!

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sealpilot_core::live::{Alert, LiveState, Message, Snapshot, Tracked};
use sealpilot_exchange::stream::Event;
use sealpilot_kernel::events::{AccountEvent, LivePass, RuleBroken};
use sealpilot_kernel::exchange::{OrderUpdate, PositionUpdate, StreamEvent};
use sealpilot_kernel::Locale;

use crate::AppState;

fn json_as<T: serde::de::DeserializeOwned>(v: &impl serde::Serialize) -> Option<T> {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
}

/// `live.pass@1` for one monitor pass. Call it between `track` and `advance` (so the trips still carry the
/// previous pass's size and result), with what `track` returned.
pub fn pass_of(snap: &Snapshot, ls: &LiveState, tracked: &Tracked, day: i64) -> LivePass {
    LivePass {
        ts: snap.ts,
        day,
        positions: snap.positions.iter().filter_map(json_as).collect(),
        stops: snap.stops.iter().filter_map(json_as).collect(),
        orders: snap.orders.iter().filter_map(json_as).collect(),
        day_pnl: snap.day_pnl.clone(),
        failed: snap.failed.iter().copied().collect(),
        trips: ls
            .trips
            .iter()
            .filter_map(|(k, t)| json_as(t).map(|t| (k.clone(), t)))
            .collect(),
        opened: tracked.new.clone(),
        closed: tracked.closed.iter().filter_map(json_as).collect(),
    }
}

pub async fn live_pass(s: &AppState, p: LivePass) {
    if let Err(e) = s.kernel.parallel(p).await {
        tracing::warn!("live.pass not emitted: {e:#}");
    }
}

/// A private-stream event as the kernel's `StreamEvent`.
pub fn stream_event(e: &Event) -> StreamEvent {
    match e {
        Event::Order(o) => StreamEvent::Order(OrderUpdate {
            ts: o.ts,
            inst: o.inst.clone(),
            side: o.side.clone(),
            status: o.status.clone(),
            kind: o.kind.clone(),
            px: o.px,
            qty: o.qty,
            filled: o.filled,
            avg: o.avg,
            reduce_only: o.reduce_only,
            pnl: o.pnl,
            liquidation: o.liquidation,
            id: o.id.clone(),
        }),
        Event::Position(p) => StreamEvent::Position(PositionUpdate {
            inst: p.inst.clone(),
            dir: p.dir.map(super::emit::dir),
            one_way: p.one_way,
            qty: p.qty,
            entry: p.entry,
            mark: p.mark,
            upl: p.upl,
            notional: p.notional,
            opened_ms: p.opened_ms,
        }),
        Event::AlgoChanged => StreamEvent::AlgoChanged,
        Event::NearLiquidation { inst, mark, liq } => StreamEvent::NearLiquidation {
            inst: inst.clone(),
            mark: *mark,
            liq: *liq,
        },
        Event::RiskLevel(level) => StreamEvent::RiskLevel {
            level: level.clone(),
        },
        Event::AccountChanged => StreamEvent::AccountChanged,
    }
}

pub async fn account_event(s: &AppState, account: i64, ts: i64, e: &Event) {
    let ev = AccountEvent {
        account,
        ts,
        event: stream_event(e),
    };
    if let Err(e) = s.kernel.parallel(ev).await {
        tracing::warn!("account.event not emitted: {e:#}");
    }
}

/// The alert of a `rule.broken@1`, with the account's real name. An event with no message the app knows (another
/// engine's free text) becomes a custom message.
pub fn alert_of(ev: &RuleBroken, labels: &BTreeMap<i64, String>) -> Alert {
    let mut m = ev
        .detail
        .as_ref()
        .and_then(|d| serde_json::from_value::<Message>(d.clone()).ok())
        .or_else(|| {
            ev.msg_key
                .as_deref()
                .zip(ev.params.as_ref())
                .and_then(|(k, p)| Message::from_parts(k, p))
        })
        .unwrap_or_else(|| Message::Custom {
            rule: ev.rule_id.clone(),
            text: ev.message.clone(),
        });
    if m.account().is_some() {
        m.set_account(labels.get(&ev.account).map(String::as_str).unwrap_or(""));
    }
    Alert {
        rule: ev.rule_id.clone(),
        key: ev
            .alert_key
            .clone()
            .unwrap_or_else(|| format!("{}|{}", ev.rule_id, ev.ts.unwrap_or_default())),
        ts: ev.ts.unwrap_or_else(crate::now_ms),
        message: m,
    }
}

/// Stores and delivers one broken rule, unless an alert with its key is already stored (a reconnecting stream
/// replays orders; a restarted engine may repeat itself). Alerts are told apart by key and time.
pub async fn store_and_send(s: &Arc<AppState>, ev: &RuleBroken) {
    // A self-test answer is never stored or sent as an alert (the self-test sends its own `[TEST]` message).
    if ev.test {
        return;
    }
    // The monitor sends its pass's alerts itself ([`take`]) while the spawned sink may see the same events: one
    // at a time, so the second finds the first's row.
    static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = SENDING.lock().await;
    let labels: BTreeMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT id, label FROM accounts")
            .fetch_all(&s.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
    let a = alert_of(ev, &labels);
    // The same alert (key and time) is stored once; a reminder (same key, later) is a new alert.
    let seen: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM alerts WHERE key = ? AND ts = ? LIMIT 1")
            .bind(&a.key)
            .bind(a.ts)
            .fetch_optional(&s.db)
            .await
            .ok()
            .flatten();
    if seen.is_some() {
        return;
    }
    let mut rules = crate::api::load_rules(s).await.unwrap_or_default();
    // The owner's language, as the kernel's Locale reports it.
    if let Some(l) = s.kernel.service::<dyn Locale>() {
        rules.alert_lang = l.lang().await;
    }
    crate::monitor::send(s, &rules, vec![a]).await;
}

/// Monitor passes and stream events whose alerts the monitor is sending itself ([`Collecting`]).
static COLLECTING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// While alive, the spawned sink holds back: the monitor is sending what the engines said, in its own order.
pub struct Collecting(());

impl Collecting {
    pub fn start() -> Collecting {
        COLLECTING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Collecting(())
    }
}

impl Drop for Collecting {
    fn drop(&mut self) {
        COLLECTING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The `rule.broken@1` events received so far on `rx` (the monitor subscribes before it emits a pass, then takes
/// what the engines said, to send it in the pass's order).
pub fn take(
    rx: &mut tokio::sync::broadcast::Receiver<sealpilot_kernel::TappedEvent>,
) -> Vec<RuleBroken> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            // The pipeline self-test collects its own answers (`ops::selftest`); they are never stored.
            Ok(e) if e.event == "rule.broken" && !e.test => {
                if let Ok(ev) = serde_json::from_value::<RuleBroken>(e.payload) {
                    out.push(ev);
                }
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                tracing::warn!("monitor missed {n} engine events (the rule sink sends them)")
            }
            Err(_) => break,
        }
    }
    out
}

/// Stores and sends every `rule.broken@1` that a `rules.*` engine emits.
pub fn spawn(s: Arc<AppState>) -> tokio::task::JoinHandle<()> {
    let mut rx = s.kernel.subscribe();
    tokio::spawn(async move {
        let mut seen = BTreeSet::new();
        loop {
            match rx.recv().await {
                Ok(e) if e.event == "rule.broken" && !e.test => {
                    let Ok(ev) = serde_json::from_value::<RuleBroken>(e.payload) else {
                        continue;
                    };
                    if let Some(k) = &ev.alert_key {
                        if !seen.insert((k.clone(), ev.ts)) {
                            continue;
                        }
                        if seen.len() > 10_000 {
                            seen.clear();
                        }
                    }
                    // Let the monitor send its own first (then this one finds the row and stops).
                    for _ in 0..12_000 {
                        if COLLECTING.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    store_and_send(&s, &ev).await;
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("rule sink lagged {n} events")
                }
                Err(_) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sink_puts_the_label_back() {
        let ev = RuleBroken {
            account: 3,
            key: None,
            rule_id: "risk_level".into(),
            severity: sealpilot_kernel::events::Severity::Breach,
            message: "🚨 [account] account risk level: MARGIN_CALL".into(),
            alert_key: Some("risk|3|MARGIN_CALL|1".into()),
            ts: Some(9),
            detail: None,
            msg_key: Some("risk_level".into()),
            params: Some(serde_json::json!({"account": "[account]", "level": "MARGIN_CALL"})),
            test: false,
        };
        let a = alert_of(&ev, &BTreeMap::from([(3, "Main".to_string())]));
        assert_eq!(
            sealpilot_core::live::render(&a.message, "zh"),
            "🚨 Main 账户风险等级：追加保证金"
        );
        assert_eq!((a.key.as_str(), a.ts), ("risk|3|MARGIN_CALL|1", 9));
        let other = RuleBroken {
            detail: None,
            msg_key: None,
            params: None,
            message: "free text".into(),
            ..ev
        };
        assert!(matches!(
            alert_of(&other, &BTreeMap::new()).message,
            Message::Custom { .. }
        ));
    }
}
