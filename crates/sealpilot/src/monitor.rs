//! Live monitor: watches every account via private WebSocket streams and REST calibration,
//! checks the rules, sends alerts, and pushes real-time snapshot/mark/alert updates to viewers.

use crate::{now_ms, sync, AppState};
use anyhow::Result;
use sealpilot_core::live::{
    day_start, render, Alert, ClosedTrip, LiveState, LiveTrip, Message, Order, Snapshot,
};
use sealpilot_core::{Dir, RuleSettings};
use sealpilot_exchange::live::AccountView;
use sealpilot_exchange::stream::{Event, OrderEvent, PositionEvent};
use sealpilot_kernel::exchange::{
    AdapterError, CloseResult, ExchangeAccount, ExchangeAdapter, MarkPrice, StreamEvent,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, Notify};

const POLL_IDLE: Duration = Duration::from_secs(60);
const POLL_ACTIVE_CALIBRATE: Duration = Duration::from_secs(15);
const POLL_ACTIVE_FALLBACK: Duration = Duration::from_secs(3);
const FULL_PASS_EVERY: Duration = Duration::from_secs(60);
const REALIZED_TTL_MS: i64 = 60_000;
/// Adaptive debounce after a stream event: coalesce bursts quickly without stalling.
const SETTLE_MIN: Duration = Duration::from_millis(250);
const SETTLE_MAX: Duration = Duration::from_millis(800);
/// Coalesce incoming mark-price ticks into smooth SSE frames.
const MARK_FLUSH_EVERY: Duration = Duration::from_millis(300);
/// A closed position whose result never shows up is recorded without one after this long.
const RESULT_WAIT_MS: i64 = 30 * 60_000;
/// A position seen within this long of its open time gets a plan prompt.
const OPEN_PROMPT_MS: i64 = 10 * 60_000;

/// Per-position risk prices sent alongside SSE snapshots (keeps `GET /api/live` JSON unchanged).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TripRisk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_px: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liq_px: Option<f64>,
}

/// One streamed message sent over `GET /api/live/stream`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveStreamMsg {
    Snapshot {
        view: LiveView,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        risk: BTreeMap<String, TripRisk>,
    },
    Marks {
        ts: i64,
        updates: Vec<MarkDelta>,
    },
    Alert {
        alert: AlertEvent,
    },
}

/// Incremental mark-price update for an open position.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarkDelta {
    pub key: String,
    pub mark: f64,
    pub upl: f64,
    pub notional: f64,
}

/// Newly stored alert pushed over the live stream (matches `GET /api/alerts` row shape).
#[derive(Debug, Clone, Serialize)]
pub struct AlertEvent {
    pub id: i64,
    pub ts: i64,
    pub rule: String,
    pub text: String,
    pub advice: Option<String>,
    pub msg_key: Option<String>,
    pub params: Option<serde_json::Value>,
}

/// Keeps the monitor's viewer count incremented while an SSE client is connected.
pub struct ViewerGuard {
    viewers: Arc<AtomicUsize>,
    notify: Arc<Notify>,
}

impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.viewers.fetch_sub(1, Ordering::AcqRel);
        self.notify.notify_one();
    }
}

type LastViews = HashMap<i64, (i64, AccountView, Option<String>)>;
type MarkTasks = HashMap<String, (BTreeSet<String>, tokio::task::JoinHandle<()>)>;

pub struct Monitor {
    kick: Notify,
    pub view: std::sync::Mutex<Option<LiveView>>,
    streams: std::sync::Mutex<HashMap<i64, tokio::task::JoinHandle<()>>>,
    pub(crate) live_tx: broadcast::Sender<LiveStreamMsg>,
    viewers: Arc<AtomicUsize>,
    viewers_notify: Arc<Notify>,
    dirty_accounts: std::sync::Mutex<BTreeSet<i64>>,
    realized_dirty: std::sync::Mutex<BTreeSet<i64>>,
    force_full: AtomicBool,
    manual_refresh: AtomicBool,
    last_manual_refresh: std::sync::Mutex<Option<std::time::Instant>>,
    /// `account_id -> (day_start, fetched_at_ms, pnl)`.
    realized_cache: std::sync::Mutex<HashMap<i64, (i64, i64, f64)>>,
    /// `account_id -> (day_start, last_view, last_err)`.
    last_views: std::sync::Mutex<LastViews>,
    /// `account_id -> exchange` (updated each pass for mark-price routing).
    account_exchanges: std::sync::Mutex<HashMap<i64, String>>,
    /// `trip.key -> (base_mark, base_upl, base_notional)` from the last authoritative REST read.
    trip_anchors: std::sync::Mutex<HashMap<String, (f64, f64, f64)>>,
    /// `trip.key -> TripRisk` (stop trigger closest to mark + liquidation price) for SSE snapshots.
    trip_risks: std::sync::Mutex<BTreeMap<String, TripRisk>>,
    /// Running public mark-price tasks by exchange name.
    mark_tasks: std::sync::Mutex<MarkTasks>,
    /// Exchanges currently covered by an active (supported) mark-price stream.
    mark_active: std::sync::Mutex<BTreeSet<String>>,
}

impl Default for Monitor {
    fn default() -> Self {
        let (live_tx, _) = broadcast::channel(256);
        Self {
            kick: Notify::new(),
            view: std::sync::Mutex::new(None),
            streams: std::sync::Mutex::new(HashMap::new()),
            live_tx,
            viewers: Arc::new(AtomicUsize::new(0)),
            viewers_notify: Arc::new(Notify::new()),
            dirty_accounts: std::sync::Mutex::new(BTreeSet::new()),
            realized_dirty: std::sync::Mutex::new(BTreeSet::new()),
            force_full: AtomicBool::new(false),
            manual_refresh: AtomicBool::new(false),
            last_manual_refresh: std::sync::Mutex::new(None),
            realized_cache: std::sync::Mutex::new(HashMap::new()),
            last_views: std::sync::Mutex::new(HashMap::new()),
            account_exchanges: std::sync::Mutex::new(HashMap::new()),
            trip_anchors: std::sync::Mutex::new(HashMap::new()),
            trip_risks: std::sync::Mutex::new(BTreeMap::new()),
            mark_tasks: std::sync::Mutex::new(HashMap::new()),
            mark_active: std::sync::Mutex::new(BTreeSet::new()),
        }
    }
}

impl Monitor {
    pub fn subscribe(&self) -> broadcast::Receiver<LiveStreamMsg> {
        self.live_tx.subscribe()
    }

    pub fn viewer_count(&self) -> usize {
        self.viewers.load(Ordering::Acquire)
    }

    pub fn viewer_enter(&self) -> ViewerGuard {
        self.viewers.fetch_add(1, Ordering::AcqRel);
        self.viewers_notify.notify_one();
        ViewerGuard {
            viewers: self.viewers.clone(),
            notify: self.viewers_notify.clone(),
        }
    }

    /// Trigger an immediate lightweight refresh from the UI, rate-limited to once every 2 s.
    pub fn request_refresh(&self) -> bool {
        let now = std::time::Instant::now();
        let mut last = self
            .last_manual_refresh
            .lock()
            .expect("last_manual_refresh lock");
        if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(2)) {
            return false;
        }
        *last = Some(now);
        drop(last);
        self.manual_refresh.store(true, Ordering::Release);
        self.kick.notify_one();
        true
    }

    pub fn current_risks(&self) -> BTreeMap<String, TripRisk> {
        self.trip_risks.lock().expect("trip_risks lock").clone()
    }

    fn publish_view(&self, view: LiveView) {
        let risk = self.current_risks();
        *self.view.lock().expect("view lock") = Some(view.clone());
        let _ = self.live_tx.send(LiveStreamMsg::Snapshot { view, risk });
    }
}

fn is_option_inst(inst: &str) -> bool {
    inst.ends_with("-C") || inst.ends_with("-P")
}

/// True for coin-margined inverse contracts where USD notional stays anchored and USD UPL scales linearly with mark move.
pub(crate) fn is_inverse_inst(exchange: &str, inst: &str) -> bool {
    if is_option_inst(inst) {
        return false;
    }
    match exchange {
        "deribit" => !inst.contains("USDC"),
        "kraken" => inst.starts_with("PI_") || inst.starts_with("FI_"),
        _ => false,
    }
}

/// Extract the closest loss-side stop trigger and liquidation price for every tracked trip.
pub(crate) fn compute_trip_risks(
    snap: &Snapshot,
    trips: &BTreeMap<String, LiveTrip>,
) -> BTreeMap<String, TripRisk> {
    let mut out = BTreeMap::new();
    let mut liq_by_key: HashMap<String, f64> = HashMap::new();
    for p in &snap.positions {
        if let Some(liq) = p.liq_px.filter(|x| x.is_finite() && *x > 0.0) {
            liq_by_key.insert(pos_key(p.account, &p.inst, p.dir), liq);
        }
    }
    let mut stop_by_key: HashMap<String, f64> = HashMap::new();
    for s in &snap.stops {
        if !(s.trigger.is_finite() && s.trigger > 0.0) {
            continue;
        }
        let k = pos_key(s.account, &s.inst, s.dir);
        let Some(t) = trips.get(&k) else {
            continue;
        };
        let loss_side = match s.dir {
            Dir::Long => s.trigger < t.entry,
            Dir::Short => s.trigger > t.entry,
        };
        if !loss_side {
            continue;
        }
        stop_by_key
            .entry(k)
            .and_modify(|cur| match s.dir {
                Dir::Long => {
                    if s.trigger > *cur {
                        *cur = s.trigger;
                    }
                }
                Dir::Short => {
                    if s.trigger < *cur {
                        *cur = s.trigger;
                    }
                }
            })
            .or_insert(s.trigger);
    }
    for key in trips.keys() {
        let stop_px = stop_by_key.get(key).copied();
        let liq_px = liq_by_key.get(key).copied();
        if stop_px.is_some() || liq_px.is_some() {
            out.insert(key.clone(), TripRisk { stop_px, liq_px });
        }
    }
    out
}

/// Apply coalesced public mark-price updates to the current `LiveView` using REST-snapshot anchors.
pub(crate) fn apply_mark_deltas(
    view: &mut LiveView,
    anchors: &HashMap<String, (f64, f64, f64)>,
    ex_map: &HashMap<i64, String>,
    ticks: &HashMap<(String, String), f64>,
    ts: i64,
) -> Vec<MarkDelta> {
    let mut updates = Vec::new();
    for t in &mut view.trips {
        if is_option_inst(&t.inst) {
            continue;
        }
        let Some(ex) = ex_map.get(&t.account) else {
            continue;
        };
        let Some(&new_mark) = ticks.get(&(ex.clone(), t.inst.clone())) else {
            continue;
        };
        if !new_mark.is_finite() || new_mark <= 0.0 || (new_mark - t.mark).abs() <= f64::EPSILON {
            continue;
        }
        let (base_mark, base_upl, base_notional) = anchors
            .get(&t.key)
            .copied()
            .unwrap_or((t.mark, t.upl, t.notional));
        let sign = if t.dir == Dir::Long { 1.0 } else { -1.0 };
        let (new_upl, new_notional) =
            if is_inverse_inst(ex, &t.inst) && t.entry > 0.0 && base_notional > 0.0 {
                (
                    base_upl + sign * (base_notional / t.entry) * (new_mark - base_mark),
                    base_notional,
                )
            } else {
                (
                    base_upl + (new_mark - base_mark) * t.qty * sign,
                    t.qty * new_mark,
                )
            };
        t.mark = new_mark;
        t.upl = new_upl;
        t.notional = new_notional;
        updates.push(MarkDelta {
            key: t.key.clone(),
            mark: new_mark,
            upl: new_upl,
            notional: new_notional,
        });
    }
    if !updates.is_empty() {
        view.ts = ts;
    }
    updates
}

/// Impact of an incoming private-stream position push on the live view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PositionImpact {
    Unchanged,
    MarkOnly,
    Structural,
}

fn pos_key(account: i64, inst: &str, dir: Dir) -> String {
    format!(
        "{account}|{inst}|{}",
        if dir == Dir::Long { "long" } else { "short" }
    )
}

fn approx_changed(a: f64, b: f64) -> bool {
    (a - b).abs() > (a.abs() * 1e-6).max(1e-9)
}

/// Read-only check used when no viewer is connected so mark-only heartbeats do not trigger REST passes.
pub(crate) fn is_structural_position_change(
    monitor: &Monitor,
    account: i64,
    p: &PositionEvent,
) -> bool {
    let guard = monitor.view.lock().expect("view lock");
    let Some(v) = guard.as_ref() else {
        return true;
    };
    if p.qty <= 0.0 {
        return match p.dir {
            Some(dir) => {
                let key = pos_key(account, &p.inst, dir);
                v.trips.iter().any(|t| t.key == key)
            }
            None => v
                .trips
                .iter()
                .any(|t| t.account == account && t.inst == p.inst),
        };
    }
    let Some(dir) = p.dir else {
        return false;
    };
    let key = pos_key(account, &p.inst, dir);
    if p.one_way {
        let opp = if dir == Dir::Long {
            Dir::Short
        } else {
            Dir::Long
        };
        let opp_key = pos_key(account, &p.inst, opp);
        if v.trips.iter().any(|t| t.key == opp_key) {
            return true;
        }
    }
    match v.trips.iter().find(|t| t.key == key) {
        None => true,
        Some(t) => {
            approx_changed(t.qty, p.qty) || (p.entry > 0.0 && approx_changed(t.entry, p.entry))
        }
    }
}

/// Optimistically update `LiveView.trips` from a private-stream position event.
pub(crate) fn apply_optimistic_position(
    monitor: &Monitor,
    account: i64,
    p: &PositionEvent,
    now: i64,
) -> PositionImpact {
    enum Out {
        None(PositionImpact),
        Snapshot(LiveView),
        Mark(i64, MarkDelta),
    }

    let out = {
        let mut guard = monitor.view.lock().expect("view lock");
        let Some(v) = guard.as_mut() else {
            return if p.qty > 0.0 || p.dir.is_some() {
                PositionImpact::Structural
            } else {
                PositionImpact::Unchanged
            };
        };
        if p.qty <= 0.0 {
            let mut removed = Vec::new();
            v.trips.retain(|t| {
                let drop = match p.dir {
                    Some(dir) => t.key == pos_key(account, &p.inst, dir),
                    None => t.account == account && t.inst == p.inst,
                };
                if drop {
                    removed.push(t.key.clone());
                }
                !drop
            });
            if removed.is_empty() {
                Out::None(PositionImpact::Unchanged)
            } else {
                let mut anchors = monitor.trip_anchors.lock().expect("anchors lock");
                let mut risks = monitor.trip_risks.lock().expect("trip_risks lock");
                for k in removed {
                    anchors.remove(&k);
                    risks.remove(&k);
                }
                drop(risks);
                drop(anchors);
                v.ts = now;
                Out::Snapshot(v.clone())
            }
        } else {
            let Some(dir) = p.dir else {
                return PositionImpact::Unchanged;
            };
            let key = pos_key(account, &p.inst, dir);
            let mut flipped = false;
            if p.one_way {
                let opp = if dir == Dir::Long {
                    Dir::Short
                } else {
                    Dir::Long
                };
                let opp_key = pos_key(account, &p.inst, opp);
                let before = v.trips.len();
                v.trips.retain(|t| t.key != opp_key);
                if v.trips.len() != before {
                    flipped = true;
                    monitor
                        .trip_anchors
                        .lock()
                        .expect("anchors lock")
                        .remove(&opp_key);
                    monitor
                        .trip_risks
                        .lock()
                        .expect("trip_risks lock")
                        .remove(&opp_key);
                }
            }
            let sign = if dir == Dir::Long { 1.0 } else { -1.0 };
            if let Some(t) = v.trips.iter_mut().find(|t| t.key == key) {
                let mark = if p.mark > 0.0 {
                    p.mark
                } else if t.mark > 0.0 {
                    t.mark
                } else if p.entry > 0.0 {
                    (p.entry + p.upl / (p.qty * sign)).max(0.0)
                } else {
                    p.entry
                };
                let notional = if p.notional > 0.0 {
                    p.notional
                } else {
                    p.qty * mark
                };
                let structural = flipped
                    || approx_changed(t.qty, p.qty)
                    || (p.entry > 0.0 && approx_changed(t.entry, p.entry));
                if structural {
                    t.qty = p.qty;
                    if p.entry > 0.0 {
                        t.entry = p.entry;
                    }
                    t.mark = mark;
                    t.upl = p.upl;
                    t.notional = notional;
                    t.max_qty = t.max_qty.max(p.qty);
                    t.max_notional = t.max_notional.max(notional);
                    monitor
                        .trip_anchors
                        .lock()
                        .expect("anchors lock")
                        .insert(key, (mark, p.upl, notional));
                    v.ts = now;
                    Out::Snapshot(v.clone())
                } else if (mark - t.mark).abs() > f64::EPSILON || (p.upl - t.upl).abs() > 1e-6 {
                    t.mark = mark;
                    t.upl = p.upl;
                    t.notional = notional;
                    monitor
                        .trip_anchors
                        .lock()
                        .expect("anchors lock")
                        .insert(key.clone(), (mark, p.upl, notional));
                    v.ts = now;
                    Out::Mark(
                        now,
                        MarkDelta {
                            key,
                            mark,
                            upl: p.upl,
                            notional,
                        },
                    )
                } else {
                    Out::None(PositionImpact::Unchanged)
                }
            } else {
                let mark = if p.mark > 0.0 {
                    p.mark
                } else if p.entry > 0.0 {
                    (p.entry + p.upl / (p.qty * sign)).max(0.0)
                } else {
                    p.entry
                };
                let notional = if p.notional > 0.0 {
                    p.notional
                } else {
                    p.qty * mark
                };
                let trip = LiveTrip {
                    key: key.clone(),
                    account,
                    inst: p.inst.clone(),
                    base: sealpilot_core::trips::base_of(&p.inst),
                    dir,
                    first_seen: now,
                    opened_ms: p.opened_ms.unwrap_or(now),
                    entry: p.entry,
                    mark,
                    qty: p.qty,
                    upl: p.upl,
                    notional,
                    last_qty: p.qty,
                    last_upl: p.upl,
                    max_qty: p.qty,
                    max_notional: notional,
                    stop_frac: 0.0,
                    stop_loss: 0.0,
                    closed_ms: None,
                    first_full_ms: None,
                    first_stop: None,
                };
                v.trips.push(trip);
                monitor
                    .trip_anchors
                    .lock()
                    .expect("anchors lock")
                    .insert(key, (mark, p.upl, notional));
                v.ts = now;
                Out::Snapshot(v.clone())
            }
        }
    };

    match out {
        Out::None(impact) => impact,
        Out::Snapshot(view) => {
            let risk = monitor.current_risks();
            let _ = monitor.live_tx.send(LiveStreamMsg::Snapshot { view, risk });
            PositionImpact::Structural
        }
        Out::Mark(ts, delta) => {
            let _ = monitor.live_tx.send(LiveStreamMsg::Marks {
                ts,
                updates: vec![delta],
            });
            PositionImpact::MarkOnly
        }
    }
}

/// Optimistically update `LiveView.orders` from a private-stream order event.
pub(crate) fn apply_optimistic_order(monitor: &Monitor, account: i64, o: &OrderEvent, now: i64) {
    let snapshot = {
        let mut guard = monitor.view.lock().expect("view lock");
        let Some(v) = guard.as_mut() else {
            return;
        };
        let changed = match o.status.as_str() {
            "new" | "partial" => {
                let remaining = if o.status == "partial" && o.qty > o.filled {
                    o.qty - o.filled
                } else {
                    o.qty
                };
                if let Some(existing) = v
                    .orders
                    .iter_mut()
                    .find(|x| x.account == account && x.id == o.id)
                {
                    existing.inst = o.inst.clone();
                    existing.side = o.side.clone();
                    existing.px = o.px;
                    existing.qty = remaining;
                    existing.kind = o.kind.clone();
                    existing.reduce_only = o.reduce_only;
                    true
                } else {
                    v.orders.push(Order {
                        account,
                        inst: o.inst.clone(),
                        side: o.side.clone(),
                        dir: None,
                        px: o.px,
                        qty: remaining,
                        kind: o.kind.clone(),
                        reduce_only: o.reduce_only,
                        id: o.id.clone(),
                    });
                    true
                }
            }
            "filled" | "canceled" => {
                let before = v.orders.len();
                v.orders.retain(|x| !(x.account == account && x.id == o.id));
                v.orders.len() != before
            }
            _ => false,
        };
        if !changed {
            return;
        }
        v.ts = now;
        v.clone()
    };
    let risk = monitor.current_risks();
    let _ = monitor.live_tx.send(LiveStreamMsg::Snapshot {
        view: snapshot,
        risk,
    });
}

/// What the Live page shows.
#[derive(Debug, Clone, Serialize)]
pub struct LiveView {
    pub ts: i64,
    pub day_start: i64,
    pub day_pnl: BTreeMap<i64, f64>,
    pub daily_limit: f64,
    pub max_loss: f64,
    pub trips: Vec<LiveTrip>,
    pub orders: Vec<Order>,
    /// Account id → error of the last read.
    pub failed: BTreeMap<i64, String>,
    pub streams: BTreeMap<i64, bool>,
    /// Accounts whose exchange has no private stream: read every pass only (tastytrade). Left out when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub polled: Vec<i64>,
}

struct Acc {
    id: i64,
    label: String,
    /// The account as its exchange adapter sees it.
    ex: ExchangeAccount,
}

async fn accounts(state: &AppState) -> Result<Vec<Acc>> {
    // The kinds the monitor watches are the kinds that have history (one list, in sync.history). They are
    // constants, so they go into the query as literals.
    let kinds = sealpilot_plugin_sync_history::SYNCED_KINDS
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, label, account_kind, exchange FROM accounts WHERE account_kind IN ({kinds}) ORDER BY id"
    )))
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, label, kind, exchange)| Acc {
            ex: ExchangeAccount {
                id,
                exchange,
                kind: kind.clone(),
            },
            id,
            label,
        })
        .collect())
}

fn adapter(state: &AppState, a: &Acc) -> Result<Arc<dyn ExchangeAdapter>, String> {
    crate::api::adapter(state, &a.ex.exchange)
        .ok_or_else(|| format!("the exchange.{} plugin is off", a.ex.exchange))
}

async fn load_state(state: &AppState) -> LiveState {
    let v: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'live_state'")
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

async fn save_state(state: &AppState, s: &LiveState) -> Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES ('live_state', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(s)?)
        .execute(&state.db)
        .await?;
    Ok(())
}

async fn read_account_view(state: &AppState, a: &Acc) -> Result<AccountView, String> {
    let ad = adapter(state, a)?;
    let r = async {
        let v = ad.view(&a.ex).await?;
        anyhow::Ok(crate::plug::emit::core_view(&v)?)
    }
    .await;
    r.map_err(|e| format!("{e:#}"))
}

async fn read_account_realized(
    state: &AppState,
    a: &Acc,
    day: i64,
    now: i64,
) -> Result<f64, String> {
    let ad = adapter(state, a)?;
    ad.realized_since(&a.ex, day, now)
        .await
        .map_err(|e| format!("{e:#}"))
}

async fn close_result(state: &AppState, a: &Acc, t: &LiveTrip) -> Option<CloseResult> {
    let r = match adapter(state, a) {
        Ok(ad) => ad
            .close_result(
                &a.ex,
                &t.inst,
                crate::plug::emit::dir(t.dir),
                t.opened_ms,
                now_ms(),
            )
            .await
            .map_err(|e| format!("{e:#}")),
        Err(e) => Err(e),
    };
    r.unwrap_or_else(|e| {
        tracing::warn!("result of a closed position on account {}: {e}", a.id);
        None
    })
}

#[allow(clippy::too_many_arguments)]
fn build_live_view(
    state: &AppState,
    accs: &[Acc],
    now: i64,
    day: i64,
    snap: &Snapshot,
    rules: &RuleSettings,
    ls: &LiveState,
    failed: &BTreeMap<i64, String>,
) -> LiveView {
    let streams = {
        let s = state.monitor.streams.lock().expect("streams lock");
        accs.iter()
            .map(|a| (a.id, s.get(&a.id).is_some_and(|h| !h.is_finished())))
            .collect()
    };
    let polled = accs
        .iter()
        .filter(|a| adapter(state, a).is_ok_and(|ad| ad.streams(&a.ex) == 0))
        .map(|a| a.id)
        .collect();
    LiveView {
        ts: now,
        day_start: day,
        day_pnl: snap.day_pnl.clone(),
        daily_limit: rules.daily_loss_limit_usd,
        max_loss: rules.max_loss_usd,
        trips: ls.trips.values().cloned().collect(),
        orders: snap.orders.clone(),
        failed: failed.clone(),
        streams,
        polled,
    }
}

/// One full deterministic pass: read all accounts and realized PnL, check the rules, send alerts.
#[allow(dead_code)]
pub async fn check(state: &Arc<AppState>) -> Result<()> {
    check_pass(state, None, true).await
}

/// One monitor pass. When `only_accounts` is `Some(set)`, only those accounts (and any uncached
/// account for the current day) re-fetch `ad.view()`; untouched accounts reuse `last_views`.
/// `ad.realized_since()` runs when `refresh_realized` is true, the account is in `realized_dirty`,
/// or the cached value is missing / from a previous day / older than `REALIZED_TTL_MS`.
pub async fn check_pass(
    state: &Arc<AppState>,
    only_accounts: Option<BTreeSet<i64>>,
    refresh_realized: bool,
) -> Result<()> {
    let rules = crate::api::load_rules(state)
        .await
        .map_err(|_| anyhow::anyhow!("cannot read the rules"))?;
    let accs = accounts(state).await?;
    let names: BTreeMap<i64, String> = accs.iter().map(|a| (a.id, a.label.clone())).collect();
    {
        let mut ex_map = state
            .monitor
            .account_exchanges
            .lock()
            .expect("exchanges lock");
        ex_map.clear();
        for a in &accs {
            ex_map.insert(a.id, a.ex.exchange.clone());
        }
    }
    state.plug.labels.refresh(&state.db).await;
    let now = now_ms();
    let day = day_start(now, rules.tz_offset_min);
    let rdirty = std::mem::take(&mut *state.monitor.realized_dirty.lock().expect("rdirty lock"));
    let plan: Vec<(bool, bool)> = {
        let lv = state.monitor.last_views.lock().expect("last_views lock");
        let rc = state
            .monitor
            .realized_cache
            .lock()
            .expect("realized_cache lock");
        accs.iter()
            .map(|a| {
                let need_view = match &only_accounts {
                    None => true,
                    Some(set) => {
                        set.contains(&a.id) || lv.get(&a.id).is_none_or(|(d, _, _)| *d != day)
                    }
                };
                let need_realized = refresh_realized
                    || rdirty.contains(&a.id)
                    || rc
                        .get(&a.id)
                        .is_none_or(|(d, at, _)| *d != day || now - *at >= REALIZED_TTL_MS);
                (need_view, need_realized)
            })
            .collect()
    };
    let reads = futures_util::future::join_all(accs.iter().zip(&plan).map(
        |(a, &(need_view, need_realized))| async move {
            let v_res = if need_view {
                Some(read_account_view(state, a).await)
            } else {
                None
            };
            let p_res = if need_realized {
                Some(read_account_realized(state, a, day, now).await)
            } else {
                None
            };
            (v_res, p_res)
        },
    ))
    .await;
    let mut snap = Snapshot {
        ts: now,
        ..Default::default()
    };
    let mut failed = BTreeMap::new();
    let mut fresh_ok = BTreeSet::new();
    let mut read_ok_for_ops = Vec::new();
    {
        let mut lv = state.monitor.last_views.lock().expect("last_views lock");
        let mut rc = state
            .monitor
            .realized_cache
            .lock()
            .expect("realized_cache lock");
        lv.retain(|id, _| names.contains_key(id));
        rc.retain(|id, _| names.contains_key(id));
        for ((a, &(need_view, _)), (v_res, p_res)) in accs.iter().zip(&plan).zip(reads) {
            let mut view_err: Option<String> = None;
            let cached_view = match v_res {
                Some(Ok(v)) => {
                    lv.insert(a.id, (day, v, None));
                    fresh_ok.insert(a.id);
                    lv.get(&a.id)
                }
                Some(Err(e)) => {
                    tracing::warn!("reading account {} failed: {e}", a.id);
                    view_err = Some(e.clone());
                    lv.insert(a.id, (day, AccountView::default(), Some(e)));
                    None
                }
                None => {
                    if let Some((_, _, Some(e))) = lv.get(&a.id) {
                        view_err = Some(e.clone());
                        None
                    } else {
                        lv.get(&a.id)
                    }
                }
            };
            let pnl_res = match p_res {
                Some(Ok(p)) => {
                    rc.insert(a.id, (day, now, p));
                    Ok(p)
                }
                Some(Err(e)) => {
                    tracing::warn!("reading account {} failed: {e}", a.id);
                    Err(e)
                }
                None => rc
                    .get(&a.id)
                    .filter(|(d, _, _)| *d == day)
                    .map(|(_, _, p)| *p)
                    .ok_or_else(|| "realized pnl unavailable".to_string()),
            };
            match (view_err, cached_view, pnl_res) {
                (None, Some((_, v, None)), Ok(pnl)) => {
                    snap.positions.extend(v.positions.iter().cloned());
                    snap.stops.extend(v.stops.iter().cloned());
                    snap.orders.extend(v.orders.iter().cloned());
                    snap.day_pnl.insert(a.id, pnl);
                    if need_view {
                        read_ok_for_ops.push(a.id);
                    }
                }
                (Some(e), _, _) => {
                    snap.failed.insert(a.id);
                    failed.insert(a.id, e);
                }
                (None, _, Err(e)) => {
                    snap.failed.insert(a.id);
                    failed.insert(a.id, e);
                }
                (None, Some((_, _, Some(e))), Ok(_)) => {
                    snap.failed.insert(a.id);
                    failed.insert(a.id, e.clone());
                }
                (None, None, Ok(_)) => {
                    snap.failed.insert(a.id);
                    failed.insert(a.id, "view unavailable".into());
                }
            }
        }
    }
    let mut ls = load_state(state).await;
    let prev_day = ls.day;
    // Forget trips of removed accounts.
    ls.trips.retain(|_, t| names.contains_key(&t.account));
    ls.pending.retain(|t| names.contains_key(&t.account));
    let known: std::collections::HashSet<(String, i64)> = ls
        .trips
        .values()
        .map(|t| (t.key.clone(), t.opened_ms))
        .collect();
    // One pass: track the positions, let the rules engines check it (`live.pass@1`: rules.core, rules.custom),
    // then move the trips on. The engines' alerts come back as `rule.broken@1` (plug::rules_sink).
    ls.day = day;
    let collecting = crate::plug::rules_sink::Collecting::start();
    let mut engines = state.kernel.subscribe();
    let tracked = sealpilot_core::live::track(&mut ls, &snap);
    if !tracked.closed.is_empty() {
        let mut rd = state.monitor.realized_dirty.lock().expect("rdirty lock");
        for t in &tracked.closed {
            rd.insert(t.account);
        }
    }
    crate::plug::rules_sink::live_pass(
        state,
        crate::plug::rules_sink::pass_of(&snap, &ls, &tracked, day),
    )
    .await;
    let pass_broken = crate::plug::rules_sink::take(&mut engines);
    sealpilot_core::live::advance(&mut ls, &snap);
    // Update REST-snapshot anchors and risk prices for mark-price delta calculation & SSE snapshots.
    {
        let mut anchors = state.monitor.trip_anchors.lock().expect("anchors lock");
        anchors.retain(|k, _| ls.trips.contains_key(k));
        for t in ls.trips.values() {
            if fresh_ok.contains(&t.account) || !anchors.contains_key(&t.key) {
                anchors.insert(t.key.clone(), (t.mark, t.upl, t.notional));
            }
        }
        drop(anchors);
        let fresh_risks = compute_trip_risks(&snap, &ls.trips);
        let mut risks = state.monitor.trip_risks.lock().expect("trip_risks lock");
        risks.retain(|k, _| ls.trips.contains_key(k));
        for (k, t) in &ls.trips {
            if fresh_ok.contains(&t.account) {
                match fresh_risks.get(k) {
                    Some(r) => {
                        risks.insert(k.clone(), r.clone());
                    }
                    None => {
                        risks.remove(k);
                    }
                }
            }
        }
    }
    // Publish the live view right away so slow close_result / history sync never delays the panel.
    let early_view = build_live_view(state, &accs, now, day, &snap, &rules, &ls, &failed);
    state.monitor.publish_view(early_view);
    let closed = tracked.closed;
    if prev_day != 0 && ls.day != prev_day {
        crate::plug::emit::day_closed(
            state,
            prev_day,
            rules.tz_offset_min,
            rules.tz_name.as_deref(),
        )
        .await;
    }
    // Positions that opened since the last check: `trade.opened` (ai.precedent judges them).
    let open_now: Vec<LiveTrip> = ls
        .trips
        .values()
        .filter(|t| t.closed_ms.is_none())
        .cloned()
        .collect();
    let opened: Vec<LiveTrip> = open_now
        .iter()
        .filter(|t| !known.contains(&(t.key.clone(), t.opened_ms)))
        .cloned()
        .collect();
    crate::plug::emit::opened(state, &opened).await;
    // Plan and note prompts go out after the rule alerts. A position first seen long after it was
    // opened (a fresh install, a new account) gets no plan prompt.
    let url = crate::journal::app_url(state).await;
    let mut prompts: Vec<String> = Vec::new();
    // Prompts ask for a plan or a note: only while a journal plugin keeps them.
    let prompt = rules.note_prompts
        && (state
            .kernel
            .service::<dyn sealpilot_kernel::NoteStore>()
            .is_some()
            || state
                .kernel
                .service::<dyn sealpilot_kernel::PlanStore>()
                .is_some());
    if prompt {
        for t in ls.trips.values() {
            if !known.contains(&(t.key.clone(), t.opened_ms))
                && t.first_seen - t.opened_ms <= OPEN_PROMPT_MS
            {
                let name = names.get(&t.account).map(String::as_str).unwrap_or("");
                prompts.push(crate::journal::open_prompt(
                    t,
                    name,
                    &rules.alert_lang,
                    url.as_deref(),
                ));
            }
        }
    }
    ls.pending.extend(closed);
    let pending = std::mem::take(&mut ls.pending);
    for t in pending {
        let Some(a) = accs.iter().find(|a| a.id == t.account) else {
            continue;
        };
        match close_result(state, a, &t).await {
            Some(r) => {
                crate::plug::emit::closed(state, &t, Some(&r)).await;
                if prompt {
                    prompts.push(crate::journal::close_prompt(
                        &t,
                        &a.label,
                        Some(r.pnl),
                        &rules.alert_lang,
                        url.as_deref(),
                    ));
                }
                record_close(&mut ls, &t, Some(r.pnl), r.liquidated);
            }
            None if now - t.closed_ms.unwrap_or(now) > RESULT_WAIT_MS => {
                crate::plug::emit::closed(state, &t, None).await;
                if prompt {
                    prompts.push(crate::journal::close_prompt(
                        &t,
                        &a.label,
                        None,
                        &rules.alert_lang,
                        url.as_deref(),
                    ));
                }
                record_close(&mut ls, &t, None, false);
            }
            None => ls.pending.push(t),
        }
    }
    save_state(state, &ls).await?;
    // The watchdog's record: the pass completed, and these accounts were read in it.
    let all: Vec<i64> = accs.iter().map(|a| a.id).collect();
    let read: Vec<i64> = if only_accounts.is_none() {
        all.iter()
            .copied()
            .filter(|id| !failed.contains_key(id))
            .collect()
    } else {
        read_ok_for_ops
    };
    state.ops.pass_done(now, &all, &read);
    let final_view = build_live_view(state, &accs, now, day, &snap, &rules, &ls, &failed);
    state.monitor.publish_view(final_view);
    // The engines' alerts in the order the monitor always sent them: the pass's rules, the closes, the owner's
    // own rules, then the trial's equity floor (sealpilot.trial, on `live.pass@1`).
    let close_broken = crate::plug::rules_sink::take(&mut engines);
    let stage = |b: &sealpilot_kernel::events::RuleBroken| match b.rule_id.as_str() {
        "custom" => 2,
        "equity_floor" => 3,
        _ => 0,
    };
    let mut ordered: Vec<(u8, &sealpilot_kernel::events::RuleBroken)> = pass_broken
        .iter()
        .map(|b| (stage(b), b))
        .chain(close_broken.iter().map(|b| (1, b)))
        .collect();
    ordered.sort_by_key(|(n, _)| *n);
    for (_, b) in ordered {
        crate::plug::rules_sink::store_and_send(state, b).await;
    }
    drop(collecting);
    for p in prompts {
        crate::alert_sink::deliver(state, "SealPilot", &p).await;
    }
    // A closed trade shows up in the history and dashboard after a sync: `emit::closed` ran it.
    Ok(())
}

/// Keep a closed trip (its result, if the exchange reported one) for the trial; the rules on it run in the
/// engines, on `trade.closed@1`.
fn record_close(ls: &mut LiveState, t: &LiveTrip, pnl: Option<f64>, liquidated: bool) {
    const KEEP_MS: i64 = 8 * 86_400_000;
    let closed_ms = t.closed_ms.unwrap_or(t.opened_ms);
    ls.closed.push(ClosedTrip {
        account: t.account,
        inst: t.inst.clone(),
        dir: t.dir,
        opened_ms: t.opened_ms,
        closed_ms,
        max_notional: t.max_notional,
        pnl,
        liquidated,
    });
    ls.closed.retain(|c| closed_ms - c.closed_ms < KEEP_MS);
}

/// Store alerts and push them to every enabled channel. With AI alert advice on, `ai.alert-advice` (on
/// `rule.broken`) sends advice as a second message: the alert itself is never held up.
pub async fn send(state: &Arc<AppState>, rules: &RuleSettings, alerts: Vec<Alert>) {
    for a in alerts {
        let mut text = render(&a.message, &rules.alert_lang);
        // Plugins may add to the text (sealpilot.trial numbers the rules broken this period).
        let r = sealpilot_kernel::events::AlertRender {
            text: text.clone(),
            lang: rules.alert_lang.clone(),
            context: serde_json::json!({
                "key": a.key,
                "ts": a.ts,
                "rule": a.rule,
                "account": crate::plug::emit::account_of_key(&a.key),
            }),
        };
        match state.kernel.run_waterfall(r).await {
            Ok(r) => text = r.text,
            Err(e) => tracing::warn!("alert.render: {e:#}"),
        }
        let id =
            sqlx::query("INSERT INTO alerts (ts, rule, key, message, text) VALUES (?, ?, ?, ?, ?)")
                .bind(a.ts)
                .bind(&a.rule)
                .bind(&a.key)
                .bind(serde_json::to_string(&a.message).unwrap_or_default())
                .bind(&text)
                .execute(&state.db)
                .await
                .map(|r| r.last_insert_rowid());
        match id {
            Ok(row_id) => {
                let alert = AlertEvent {
                    id: row_id,
                    ts: a.ts,
                    rule: a.rule.clone(),
                    text: text.clone(),
                    advice: None,
                    msg_key: Some(a.message.key().to_string()),
                    params: Some(a.message.params()),
                };
                let _ = state.monitor.live_tx.send(LiveStreamMsg::Alert { alert });
            }
            Err(e) => tracing::warn!("alert not stored: {e}"),
        }
        crate::alert_sink::deliver(state, "SealPilot", &text).await;
    }
}

/// Broadcast an updated alert row (e.g. after AI advice is stored) over the live SSE stream.
pub async fn notify_alert_updated(state: &AppState, id: i64) {
    let row: Option<(i64, i64, String, String, Option<String>, String)> =
        sqlx::query_as("SELECT id, ts, rule, text, advice, message FROM alerts WHERE id = ?")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
    let Some((row_id, ts, rule, text, advice, message)) = row else {
        return;
    };
    let m = serde_json::from_str::<Message>(&message).ok();
    let alert = AlertEvent {
        id: row_id,
        ts,
        rule,
        text,
        advice,
        msg_key: m.as_ref().map(|m| m.key().to_string()),
        params: m.as_ref().map(|m| m.params()),
    };
    let _ = state.monitor.live_tx.send(LiveStreamMsg::Alert { alert });
}

/// The daily report for the trading day containing `now`.
pub async fn build_report(state: &Arc<AppState>, rules: &RuleSettings, now: i64) -> Result<String> {
    use sealpilot_core::history::tag_rules;
    use sealpilot_core::report::{daily_report, ReportInput};
    let day = day_start(now, rules.tz_offset_min);
    let local = chrono::DateTime::from_timestamp_millis(day + rules.tz_offset_min as i64 * 60_000)
        .unwrap_or_default();
    let labels: BTreeMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT id, label FROM accounts ORDER BY id")
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .collect();
    let view = state
        .monitor
        .view
        .lock()
        .expect("view lock")
        .clone()
        .filter(|v| v.day_start == day);
    let day_pnl = match &view {
        Some(v) => v
            .streams
            .keys()
            .map(|id| {
                let pnl = if v.failed.contains_key(id) {
                    None
                } else {
                    v.day_pnl.get(id).copied()
                };
                (labels.get(id).cloned().unwrap_or_default(), pnl)
            })
            .collect(),
        None => Vec::new(),
    };
    let all = sync::load_all_trips(state).await?;
    let refs: Vec<&sealpilot_core::Trip> = all.iter().map(|(_, t)| t).collect();
    let tags = tag_rules(&refs, rules, rules.tz_offset_min);
    let mut closed: Vec<(String, &sealpilot_core::Trip, Vec<&'static str>)> = all
        .iter()
        .zip(tags)
        .filter(|((_, t), _)| t.closed_ms >= day && t.closed_ms < day + sealpilot_core::live::DAY)
        .map(|((a, t), tg)| (labels.get(a).cloned().unwrap_or_default(), t, tg))
        .collect();
    closed.sort_by_key(|(_, t, _)| t.closed_ms);
    let alerts: BTreeMap<String, usize> = sqlx::query_as::<_, (String, i64)>(
        "SELECT rule, COUNT(*) FROM alerts WHERE ts >= ? GROUP BY rule",
    )
    .bind(day)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|(r, n)| (r, n as usize))
    .collect();
    let ls = load_state(state).await;
    let open: Vec<(String, &LiveTrip)> = ls
        .trips
        .values()
        .map(|t| (labels.get(&t.account).cloned().unwrap_or_default(), t))
        .collect();
    let input = ReportInput {
        date: format!(
            "{} ({})",
            local.format("%Y-%m-%d"),
            sealpilot_core::settings::utc_label(rules.tz_offset_min)
        ),
        day_pnl,
        daily_limit: rules.daily_loss_limit_usd,
        closed,
        alerts,
        open,
        now_ms: now,
    };
    let today: Vec<(i64, String)> = all
        .iter()
        .filter(|(_, t)| t.closed_ms >= day && t.closed_ms < day + sealpilot_core::live::DAY)
        .map(|(a, t)| (*a, t.key.clone()))
        .collect();
    let mut text = daily_report(&input, &rules.alert_lang);
    if let Some(line) = crate::journal::report_line(state, &today, &rules.alert_lang).await {
        text.push_str("\n\n");
        text.push_str(&line);
    }
    // Sections from plugins (sealpilot.trial's line), in their order.
    let mut sections = state
        .kernel
        .services_of::<dyn sealpilot_kernel::ReportSection>();
    sections.sort_by_key(|(_, s)| s.order());
    for (_, s) in sections {
        if let Some(line) = s.section(now, &rules.alert_lang).await {
            text.push_str("\n\n");
            text.push_str(&line);
        }
    }
    Ok(text)
}

/// Send the daily report once per trading day, at the configured time.
async fn maybe_report(state: &Arc<AppState>) -> Result<()> {
    let rules = crate::api::load_rules(state)
        .await
        .map_err(|_| anyhow::anyhow!("cannot read the rules"))?;
    let Some(at) = rules.report_minute() else {
        return Ok(());
    };
    if !rules.daily_report {
        return Ok(());
    }
    let now = now_ms();
    let day = day_start(now, rules.tz_offset_min);
    if (now - day) / 60_000 < at {
        return Ok(());
    }
    let last: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'last_report_day'")
            .fetch_optional(&state.db)
            .await?;
    if last.as_deref() == Some(day.to_string().as_str()) {
        return Ok(());
    }
    // Mark first: a failed send is not retried every minute.
    sqlx::query("INSERT INTO settings (key, value) VALUES ('last_report_day', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(day.to_string())
        .execute(&state.db)
        .await?;
    let text = build_report(state, &rules, now).await?;
    // The AI note can take a while: send from the background so the monitor keeps checking.
    let state = state.clone();
    tokio::spawn(async move {
        let text = with_ai_note(&state, &rules, now, text).await;
        crate::alert_sink::deliver(&state, "SealPilot", &text).await;
    });
    Ok(())
}

/// The daily report with the AI note added, when that feature is on.
pub async fn with_ai_note(
    state: &AppState,
    rules: &RuleSettings,
    now: i64,
    text: String,
) -> String {
    match crate::plug::daily_note(state, now).await {
        Some(note) => {
            let head = if rules.alert_lang == "zh" {
                "AI 点评"
            } else {
                "AI note"
            };
            format!("{text}\n\n{head}: {note}")
        }
        None => text,
    }
}

/// A stream event: alerts that do not need a snapshot go out at once, and the next check runs soon.
async fn on_event(state: &Arc<AppState>, account: i64, label: &str, e: Event) {
    let rules = crate::api::load_rules(state).await.unwrap_or_default();
    let now = now_ms();
    let mut alerts = Vec::new();
    // Liquidation fills, near liquidation and risk levels are rules: the engines check `account.event@1`.
    let collecting = crate::plug::rules_sink::Collecting::start();
    let mut engines = state.kernel.subscribe();
    // A balance change from a stream is not passed on: it kicks the next pass (below), which is where the
    // trial's equity floor has always been checked. (`AccountChanged` events come from adding or removing an
    // account.)
    if !matches!(e, Event::AccountChanged | Event::Position(_)) {
        crate::plug::rules_sink::account_event(state, account, now, &e).await;
    }
    for b in crate::plug::rules_sink::take(&mut engines) {
        crate::plug::rules_sink::store_and_send(state, &b).await;
    }
    drop(collecting);
    // Order updates are a notification the owner asked for, not a rule. A liquidation fill is the rules' alert.
    match &e {
        Event::Order(o) if o.liquidation && matches!(o.status.as_str(), "filled" | "partial") => {}
        Event::Order(o)
            if rules.push_orders && matches!(o.status.as_str(), "new" | "filled" | "canceled") =>
        {
            let filled = o.status == "filled";
            alerts.push(Alert {
                rule: "order".into(),
                key: format!("order|{account}|{}|{}", o.id, o.status),
                ts: now,
                message: Message::OrderUpdate {
                    account: label.into(),
                    inst: o.inst.clone(),
                    side: o.side.clone(),
                    status: o.status.clone(),
                    qty: if filled { o.filled } else { o.qty },
                    px: if filled && o.avg > 0.0 { o.avg } else { o.px },
                    kind: o.kind.clone(),
                    reduce_only: o.reduce_only,
                    pnl: o.pnl,
                },
            });
        }
        _ => {}
    }
    // Order updates are not in the live state: skip ones already stored (a reconnect may replay an order).
    let mut fresh = Vec::new();
    for a in alerts {
        let seen: Option<i64> = sqlx::query_scalar("SELECT 1 FROM alerts WHERE key = ? LIMIT 1")
            .bind(&a.key)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
        if seen.is_none() {
            fresh.push(a);
        }
    }
    send(state, &rules, fresh).await;
    let should_kick = match &e {
        Event::Position(p) => {
            let structural = if state.monitor.viewer_count() > 0 {
                apply_optimistic_position(&state.monitor, account, p, now)
                    == PositionImpact::Structural
            } else {
                is_structural_position_change(&state.monitor, account, p)
            };
            if structural {
                state.monitor.viewers_notify.notify_one();
                state
                    .monitor
                    .realized_dirty
                    .lock()
                    .expect("rdirty lock")
                    .insert(account);
            }
            structural
        }
        Event::Order(o) => {
            if o.status == "filled" {
                state
                    .monitor
                    .realized_dirty
                    .lock()
                    .expect("rdirty lock")
                    .insert(account);
            }
            if state.monitor.viewer_count() > 0 {
                apply_optimistic_order(&state.monitor, account, o, now);
            }
            true
        }
        Event::AccountChanged => {
            state
                .monitor
                .realized_dirty
                .lock()
                .expect("rdirty lock")
                .insert(account);
            true
        }
        _ => true,
    };
    if should_kick {
        state
            .monitor
            .dirty_accounts
            .lock()
            .expect("dirty lock")
            .insert(account);
        state.monitor.kick.notify_one();
    }
}

/// Keep one set of streams per account; restart them with backoff when they drop.
fn ensure_streams(state: &Arc<AppState>, accs: &[Acc], tx: &mpsc::Sender<(i64, String, Event)>) {
    let mut streams = state.monitor.streams.lock().expect("streams lock");
    streams.retain(|id, h| {
        let keep = accs.iter().any(|a| a.id == *id);
        if !keep {
            h.abort();
        }
        keep
    });
    // The watchdog follows the streams of accounts whose exchange plugin is on.
    let streaming: Vec<i64> = accs
        .iter()
        .filter(|a| adapter(state, a).is_ok_and(|ad| ad.streams(&a.ex) > 0))
        .map(|a| a.id)
        .collect();
    state.ops.keep_streams(&streaming);
    for a in accs {
        if streams.get(&a.id).is_some_and(|h| !h.is_finished()) {
            continue;
        }
        // The exchange's plugin keeps the connections; without it there is no stream (the next pass retries).
        let Ok(ad) = adapter(state, a) else {
            continue;
        };
        let (st, tx, id, label, ex) = (
            state.clone(),
            tx.clone(),
            a.id,
            a.label.clone(),
            a.ex.clone(),
        );
        let n = ad.streams(&ex);
        // No private stream (a broker read by polling only): nothing to keep open.
        if n == 0 {
            continue;
        }
        streams.insert(
            a.id,
            tokio::spawn(async move {
                let tasks = (0..n).map(|index| {
                    let (st, tx, label, ex, ad) = (
                        st.clone(),
                        tx.clone(),
                        label.clone(),
                        ex.clone(),
                        ad.clone(),
                    );
                    async move {
                        let mut backoff = 1u64;
                        loop {
                            st.ops.stream_connecting(id, index, now_ms());
                            let (etx, mut erx) = mpsc::channel::<StreamEvent>(64);
                            let fwd = {
                                let (tx, label, st) = (tx.clone(), label.clone(), st.clone());
                                tokio::spawn(async move {
                                    while let Some(e) = erx.recv().await {
                                        // An event proves the connection.
                                        st.ops.stream_up(id, index, now_ms());
                                        let e = crate::plug::emit::library_event(e);
                                        if tx.send((id, label.clone(), e)).await.is_err() {
                                            break;
                                        }
                                    }
                                })
                            };
                            let started = std::time::Instant::now();
                            // A stream that stays open counts as connected after a short while.
                            let r = {
                                let run = ad.stream(&ex, index, etx);
                                tokio::pin!(run);
                                tokio::select! {
                                    r = &mut run => r,
                                    _ = tokio::time::sleep(crate::ops::STREAM_UP_AFTER) => {
                                        st.ops.stream_up(id, index, now_ms());
                                        run.await
                                    }
                                }
                            };
                            st.ops.stream_down(id, index, now_ms());
                            let _ = fwd.await;
                            if started.elapsed() > Duration::from_secs(120) {
                                backoff = 1;
                            }
                            match r {
                                Ok(()) => {
                                    tracing::info!("stream of account {id} closed, reconnecting")
                                }
                                Err(e) => tracing::warn!(
                                    "stream of account {id}: {e:#}; reconnecting in {backoff} s"
                                ),
                            }
                            // Positions may have changed while the stream was down.
                            st.monitor.kick.notify_one();
                            tokio::time::sleep(Duration::from_secs(backoff)).await;
                            backoff = (backoff * 2).min(300);
                        }
                    }
                });
                futures_util::future::join_all(tasks).await;
            }),
        );
    }
}

/// Keep public mark-price streams aligned with open positions while at least one viewer is online.
fn reconcile_mark_streams(
    state: &Arc<AppState>,
    accs: &[Acc],
    mark_tx: &mpsc::Sender<(String, MarkPrice)>,
) {
    let mut tasks = state.monitor.mark_tasks.lock().expect("mark_tasks lock");
    let mut active = state.monitor.mark_active.lock().expect("mark_active lock");
    if state.monitor.viewer_count() == 0 {
        for (_, (_, h)) in tasks.drain() {
            h.abort();
        }
        active.clear();
        return;
    }
    let ex_by_acc: HashMap<i64, String> =
        accs.iter().map(|a| (a.id, a.ex.exchange.clone())).collect();
    let mut wanted: HashMap<String, BTreeSet<String>> = HashMap::new();
    if let Some(v) = state.monitor.view.lock().expect("view lock").as_ref() {
        for t in &v.trips {
            if is_option_inst(&t.inst) {
                continue;
            }
            if let Some(ex) = ex_by_acc.get(&t.account) {
                wanted.entry(ex.clone()).or_default().insert(t.inst.clone());
            }
        }
    }
    tasks.retain(|ex, (insts, h)| {
        let keep = wanted.get(ex) == Some(insts) && !h.is_finished();
        if !keep {
            h.abort();
            active.remove(ex);
        }
        keep
    });
    active.retain(|ex| tasks.contains_key(ex));
    for (ex, insts) in wanted {
        if tasks.contains_key(&ex) {
            continue;
        }
        let Some(ad) = crate::api::adapter(state, &ex) else {
            continue;
        };
        let st = state.clone();
        let mtx = mark_tx.clone();
        let ex_name = ex.clone();
        let inst_list: Vec<String> = insts.iter().cloned().collect();
        // Only mark the exchange active once a real tick arrives, so broken WS streams fall back to fast polling.
        let handle = tokio::spawn(async move {
            let mut backoff = 1u64;
            loop {
                let (etx, mut erx) = mpsc::channel::<MarkPrice>(128);
                let fwd = {
                    let st = st.clone();
                    let mtx = mtx.clone();
                    let ex_name = ex_name.clone();
                    tokio::spawn(async move {
                        let mut marked = false;
                        while let Some(mp) = erx.recv().await {
                            if !marked {
                                marked = true;
                                if st
                                    .monitor
                                    .mark_active
                                    .lock()
                                    .expect("mark_active lock")
                                    .insert(ex_name.clone())
                                {
                                    st.monitor.viewers_notify.notify_one();
                                }
                            }
                            if mtx.send((ex_name.clone(), mp)).await.is_err() {
                                break;
                            }
                        }
                    })
                };
                let started = std::time::Instant::now();
                let r = ad.mark_stream(inst_list.clone(), etx).await;
                let _ = fwd.await;
                if st
                    .monitor
                    .mark_active
                    .lock()
                    .expect("mark_active lock")
                    .remove(&ex_name)
                {
                    st.monitor.viewers_notify.notify_one();
                }
                match r {
                    Ok(()) => {
                        if started.elapsed() > Duration::from_secs(60) {
                            backoff = 1;
                        }
                    }
                    Err(e)
                        if e.downcast_ref::<AdapterError>()
                            == Some(&AdapterError::Unsupported("mark_stream".into())) =>
                    {
                        return;
                    }
                    Err(e) => {
                        if started.elapsed() > Duration::from_secs(60) {
                            backoff = 1;
                        }
                        tracing::warn!("mark stream {ex_name}: {e:#}; reconnecting in {backoff} s");
                    }
                }
                if st.monitor.viewer_count() == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(30);
            }
        });
        tasks.insert(ex, (insts, handle));
    }
}

fn next_poll_interval(state: &AppState, accs: &[Acc]) -> Duration {
    if state.monitor.viewer_count() == 0 {
        return POLL_IDLE;
    }
    let has_polled = accs
        .iter()
        .any(|a| adapter(state, a).is_ok_and(|ad| ad.streams(&a.ex) == 0));
    if has_polled {
        return POLL_ACTIVE_FALLBACK;
    }
    let active = state.monitor.mark_active.lock().expect("mark_active lock");
    let ex_by_acc: HashMap<i64, &str> = accs
        .iter()
        .map(|a| (a.id, a.ex.exchange.as_str()))
        .collect();
    let uncovered = state
        .monitor
        .view
        .lock()
        .expect("view lock")
        .as_ref()
        .is_some_and(|v| {
            v.trips.iter().any(|t| {
                !is_option_inst(&t.inst)
                    && ex_by_acc
                        .get(&t.account)
                        .is_some_and(|ex| !active.contains(*ex))
            })
        });
    if uncovered {
        POLL_ACTIVE_FALLBACK
    } else {
        POLL_ACTIVE_CALIBRATE
    }
}

pub async fn run(state: Arc<AppState>) {
    let (tx, mut rx) = mpsc::channel::<(i64, String, Event)>(256);
    {
        let state = state.clone();
        tokio::spawn(async move {
            while let Some((id, label, e)) = rx.recv().await {
                on_event(&state, id, &label, e).await;
            }
        });
    }
    let (mark_tx, mut mark_rx) = mpsc::channel::<(String, MarkPrice)>(512);
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut pending: HashMap<(String, String), f64> = HashMap::new();
            let mut tick = tokio::time::interval(MARK_FLUSH_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    maybe = mark_rx.recv() => {
                        match maybe {
                            Some((ex, mp)) => {
                                if mp.mark.is_finite() && mp.mark > 0.0 {
                                    pending.insert((ex, mp.inst), mp.mark);
                                }
                            }
                            None => break,
                        }
                    }
                    _ = tick.tick() => {
                        if pending.is_empty() {
                            continue;
                        }
                        let batch = std::mem::take(&mut pending);
                        let ts = now_ms();
                        let anchors = state.monitor.trip_anchors.lock().expect("anchors lock").clone();
                        let ex_map = state.monitor.account_exchanges.lock().expect("exchanges lock").clone();
                        let updates = {
                            let mut guard = state.monitor.view.lock().expect("view lock");
                            match guard.as_mut() {
                                Some(v) => apply_mark_deltas(v, &anchors, &ex_map, &batch, ts),
                                None => Vec::new(),
                            }
                        };
                        if !updates.is_empty() {
                            let _ = state.monitor.live_tx.send(LiveStreamMsg::Marks { ts, updates });
                        }
                    }
                }
            }
        });
    }
    let mut last_full = std::time::Instant::now() - FULL_PASS_EVERY;
    let mut prev_viewers = state.monitor.viewer_count();
    let mut next_only: Option<BTreeSet<i64>> = None;
    let mut next_realized = true;
    loop {
        let accs = match accounts(&state).await {
            Ok(accs) => {
                ensure_streams(&state, &accs, &tx);
                accs
            }
            Err(e) => {
                tracing::warn!("monitor cannot read accounts: {e:#}");
                Vec::new()
            }
        };
        if let Err(e) = check_pass(&state, next_only.take(), next_realized).await {
            tracing::warn!("monitor check failed: {e:#}");
        } else if next_realized {
            last_full = std::time::Instant::now();
        }
        reconcile_mark_streams(&state, &accs, &mark_tx);
        if let Err(e) = maybe_report(&state).await {
            tracing::warn!("daily report failed: {e:#}");
        }
        let poll = next_poll_interval(&state, &accs);
        let sleep = tokio::time::sleep(poll);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => {
                    let full = last_full.elapsed() >= FULL_PASS_EVERY;
                    next_only = None;
                    next_realized = full;
                    break;
                }
                _ = state.monitor.viewers_notify.notified() => {
                    let cur = state.monitor.viewer_count();
                    reconcile_mark_streams(&state, &accs, &mark_tx);
                    let woke = prev_viewers == 0 && cur > 0;
                    prev_viewers = cur;
                    if woke {
                        let stale = state
                            .monitor
                            .view
                            .lock()
                            .expect("view lock")
                            .as_ref()
                            .is_none_or(|v| now_ms() - v.ts > 3_000);
                        if stale {
                            next_only = None;
                            next_realized = false;
                            break;
                        }
                    }
                    let new_poll = next_poll_interval(&state, &accs);
                    let remaining = sleep.deadline().saturating_duration_since(tokio::time::Instant::now());
                    if new_poll < remaining {
                        sleep.as_mut().reset(tokio::time::Instant::now() + new_poll);
                    }
                }
                _ = state.monitor.kick.notified() => {
                    if state.monitor.manual_refresh.swap(false, Ordering::AcqRel) {
                        next_only = None;
                        next_realized = false;
                        break;
                    }
                    let deadline = tokio::time::Instant::now() + SETTLE_MAX;
                    loop {
                        let wait = SETTLE_MIN.min(deadline.saturating_duration_since(tokio::time::Instant::now()));
                        if wait.is_zero() {
                            break;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => break,
                            _ = state.monitor.kick.notified() => {
                                if state.monitor.manual_refresh.swap(false, Ordering::AcqRel) {
                                    break;
                                }
                            }
                        }
                    }
                    let full = state.monitor.force_full.swap(false, Ordering::AcqRel);
                    let dirty = std::mem::take(&mut *state.monitor.dirty_accounts.lock().expect("dirty lock"));
                    if full || dirty.is_empty() {
                        next_only = None;
                        next_realized = true;
                    } else {
                        next_only = Some(dirty);
                        next_realized = false;
                    }
                    break;
                }
            }
        }
    }
}

/// Run a full check soon (after accounts or rules change).
pub fn kick(state: &AppState) {
    state.monitor.force_full.store(true, Ordering::Release);
    state.monitor.kick.notify_one();
}

/// Test-only door to the stream-event path, for the golden harness (tests/golden/adapter.rs).
#[cfg(test)]
pub(crate) async fn golden_on_event(state: &Arc<AppState>, account: i64, label: &str, e: Event) {
    on_event(state, account, label, e).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_view() -> LiveView {
        LiveView {
            ts: 1_000,
            day_start: 0,
            day_pnl: BTreeMap::from([(1, 10.0)]),
            daily_limit: 100.0,
            max_loss: 50.0,
            trips: vec![
                LiveTrip {
                    key: "1|BTC-USDT-SWAP|long".into(),
                    account: 1,
                    inst: "BTC-USDT-SWAP".into(),
                    base: "BTC".into(),
                    dir: Dir::Long,
                    first_seen: 0,
                    opened_ms: 0,
                    entry: 100.0,
                    mark: 100.0,
                    qty: 2.0,
                    upl: 0.0,
                    notional: 200.0,
                    last_qty: 2.0,
                    last_upl: 0.0,
                    max_qty: 2.0,
                    max_notional: 200.0,
                    stop_frac: 1.0,
                    stop_loss: 10.0,
                    closed_ms: None,
                    first_full_ms: None,
                    first_stop: None,
                },
                LiveTrip {
                    key: "2|ETHUSDT|short".into(),
                    account: 2,
                    inst: "ETHUSDT".into(),
                    base: "ETH".into(),
                    dir: Dir::Short,
                    first_seen: 0,
                    opened_ms: 0,
                    entry: 200.0,
                    mark: 200.0,
                    qty: 3.0,
                    upl: 15.0,
                    notional: 600.0,
                    last_qty: 3.0,
                    last_upl: 15.0,
                    max_qty: 3.0,
                    max_notional: 600.0,
                    stop_frac: 1.0,
                    stop_loss: 20.0,
                    closed_ms: None,
                    first_full_ms: None,
                    first_stop: None,
                },
                LiveTrip {
                    key: "3|BTC-26DEC26-100000-C|long".into(),
                    account: 3,
                    inst: "BTC-26DEC26-100000-C".into(),
                    base: "BTC".into(),
                    dir: Dir::Long,
                    first_seen: 0,
                    opened_ms: 0,
                    entry: 5000.0,
                    mark: 5000.0,
                    qty: 1.0,
                    upl: 0.0,
                    notional: 5000.0,
                    last_qty: 1.0,
                    last_upl: 0.0,
                    max_qty: 1.0,
                    max_notional: 5000.0,
                    stop_frac: 0.0,
                    stop_loss: 0.0,
                    closed_ms: None,
                    first_full_ms: None,
                    first_stop: None,
                },
            ],
            orders: vec![],
            failed: BTreeMap::new(),
            streams: BTreeMap::new(),
            polled: vec![],
        }
    }

    #[test]
    fn mark_deltas_update_long_short_without_drift_and_skip_options() {
        let mut view = sample_view();
        let anchors = HashMap::from([
            ("1|BTC-USDT-SWAP|long".into(), (100.0, 0.0, 200.0)),
            ("2|ETHUSDT|short".into(), (200.0, 15.0, 600.0)),
            ("3|BTC-26DEC26-100000-C|long".into(), (5000.0, 0.0, 5000.0)),
        ]);
        let ex_map = HashMap::from([
            (1, "okx".into()),
            (2, "binance".into()),
            (3, "deribit".into()),
        ]);
        let ticks1 = HashMap::from([
            (("okx".into(), "BTC-USDT-SWAP".into()), 105.0),
            (("binance".into(), "ETHUSDT".into()), 190.0),
            (("deribit".into(), "BTC-26DEC26-100000-C".into()), 0.05),
        ]);
        let d1 = apply_mark_deltas(&mut view, &anchors, &ex_map, &ticks1, 2_000);
        assert_eq!(d1.len(), 2);
        assert_eq!(view.ts, 2_000);
        assert_eq!(view.trips[0].mark, 105.0);
        assert_eq!(view.trips[0].upl, 10.0);
        assert_eq!(view.trips[0].notional, 210.0);
        assert_eq!(view.trips[1].mark, 190.0);
        assert_eq!(view.trips[1].upl, 45.0);
        assert_eq!(view.trips[1].notional, 570.0);
        // Option untouched
        assert_eq!(view.trips[2].mark, 5000.0);
        // Returning to anchor mark produces exact anchor UPL (zero drift)
        let ticks2 = HashMap::from([
            (("okx".into(), "BTC-USDT-SWAP".into()), 100.0),
            (("binance".into(), "ETHUSDT".into()), 200.0),
        ]);
        let d2 = apply_mark_deltas(&mut view, &anchors, &ex_map, &ticks2, 3_000);
        assert_eq!(d2.len(), 2);
        assert_eq!(view.trips[0].upl, 0.0);
        assert_eq!(view.trips[1].upl, 15.0);
        // Unchanged mark emits nothing
        assert!(apply_mark_deltas(&mut view, &anchors, &ex_map, &ticks2, 4_000).is_empty());
        assert_eq!(view.ts, 3_000);
    }

    #[test]
    fn optimistic_order_upserts_and_removes() {
        let m = Monitor::default();
        m.publish_view(sample_view());
        let mut rx = m.subscribe();
        let make = |status: &str, filled: f64| OrderEvent {
            ts: 5_000,
            inst: "BTC-USDT-SWAP".into(),
            side: "buy".into(),
            status: status.into(),
            kind: "limit".into(),
            px: 99.0,
            qty: 5.0,
            filled,
            avg: 0.0,
            reduce_only: false,
            pnl: 0.0,
            liquidation: false,
            id: "ord1".into(),
        };
        apply_optimistic_order(&m, 1, &make("new", 0.0), 5_001);
        assert_eq!(m.view.lock().unwrap().as_ref().unwrap().orders.len(), 1);
        assert_eq!(m.view.lock().unwrap().as_ref().unwrap().orders[0].qty, 5.0);
        apply_optimistic_order(&m, 1, &make("partial", 2.0), 5_002);
        assert_eq!(m.view.lock().unwrap().as_ref().unwrap().orders[0].qty, 3.0);
        apply_optimistic_order(&m, 1, &make("filled", 5.0), 5_003);
        assert!(m.view.lock().unwrap().as_ref().unwrap().orders.is_empty());
        // Upsert again and cancel
        apply_optimistic_order(&m, 1, &make("new", 0.0), 5_004);
        apply_optimistic_order(&m, 1, &make("canceled", 0.0), 5_005);
        assert!(m.view.lock().unwrap().as_ref().unwrap().orders.is_empty());
        assert!(matches!(rx.try_recv(), Ok(LiveStreamMsg::Snapshot { .. })));
    }

    #[test]
    fn viewer_guard_tracks_refcount() {
        let m = Monitor::default();
        assert_eq!(m.viewer_count(), 0);
        let g1 = m.viewer_enter();
        assert_eq!(m.viewer_count(), 1);
        let g2 = m.viewer_enter();
        assert_eq!(m.viewer_count(), 2);
        drop(g1);
        assert_eq!(m.viewer_count(), 1);
        drop(g2);
        assert_eq!(m.viewer_count(), 0);
    }

    #[test]
    fn optimistic_position_open_update_mark_flip_and_close() {
        let m = Monitor::default();
        m.publish_view(LiveView {
            ts: 1_000,
            day_start: 0,
            day_pnl: BTreeMap::new(),
            daily_limit: 100.0,
            max_loss: 50.0,
            trips: vec![],
            orders: vec![],
            failed: BTreeMap::new(),
            streams: BTreeMap::new(),
            polled: vec![],
        });
        let mut rx = m.subscribe();
        let _ = rx.try_recv();

        // 1. Open long without mark (Binance ACCOUNT_UPDATE): derives mark = entry + upl / qty
        let open = PositionEvent {
            inst: "SOLUSDT".into(),
            dir: Some(Dir::Long),
            one_way: true,
            qty: 2.0,
            entry: 100.0,
            mark: 0.0,
            upl: 10.0,
            notional: 0.0,
            opened_ms: None,
        };
        assert_eq!(
            apply_optimistic_position(&m, 1, &open, 2_000),
            PositionImpact::Structural
        );
        assert!(matches!(rx.try_recv(), Ok(LiveStreamMsg::Snapshot { .. })));
        {
            let v = m.view.lock().unwrap();
            let t = &v.as_ref().unwrap().trips[0];
            assert_eq!(
                (t.base.as_str(), t.dir, t.qty, t.mark, t.notional),
                ("SOL", Dir::Long, 2.0, 105.0, 210.0)
            );
        }

        // 2. Mark-only update: emits Marks delta, not Structural
        let mark_only = PositionEvent {
            mark: 108.0,
            upl: 16.0,
            ..open.clone()
        };
        assert_eq!(
            apply_optimistic_position(&m, 1, &mark_only, 3_000),
            PositionImpact::MarkOnly
        );
        assert!(matches!(rx.try_recv(), Ok(LiveStreamMsg::Marks { .. })));

        // 3. Size update: Structural + Snapshot
        let sized = PositionEvent {
            qty: 3.0,
            entry: 102.0,
            mark: 108.0,
            upl: 18.0,
            ..open.clone()
        };
        assert_eq!(
            apply_optimistic_position(&m, 1, &sized, 4_000),
            PositionImpact::Structural
        );
        assert!(matches!(rx.try_recv(), Ok(LiveStreamMsg::Snapshot { .. })));

        // 4. One-way flip Long -> Short removes Long and adds Short
        let flip = PositionEvent {
            inst: "SOLUSDT".into(),
            dir: Some(Dir::Short),
            one_way: true,
            qty: 1.0,
            entry: 108.0,
            mark: 107.0,
            upl: 1.0,
            notional: 107.0,
            opened_ms: Some(5_000),
        };
        assert_eq!(
            apply_optimistic_position(&m, 1, &flip, 5_000),
            PositionImpact::Structural
        );
        assert!(matches!(rx.try_recv(), Ok(LiveStreamMsg::Snapshot { .. })));
        {
            let v = m.view.lock().unwrap();
            let trips = &v.as_ref().unwrap().trips;
            assert_eq!(trips.len(), 1);
            assert_eq!(trips[0].dir, Dir::Short);
        }

        // 5. One-way close (dir: None) removes Short
        let close = PositionEvent {
            inst: "SOLUSDT".into(),
            dir: None,
            one_way: true,
            qty: 0.0,
            entry: 0.0,
            mark: 0.0,
            upl: 0.0,
            notional: 0.0,
            opened_ms: None,
        };
        assert_eq!(
            apply_optimistic_position(&m, 1, &close, 6_000),
            PositionImpact::Structural
        );
        assert!(matches!(rx.try_recv(), Ok(LiveStreamMsg::Snapshot { .. })));
        assert!(m.view.lock().unwrap().as_ref().unwrap().trips.is_empty());

        // 6. Redundant zero-size close is Unchanged
        assert_eq!(
            apply_optimistic_position(&m, 1, &close, 7_000),
            PositionImpact::Unchanged
        );
    }

    #[test]
    fn optimistic_position_hedge_close_keeps_other_side() {
        let m = Monitor::default();
        m.publish_view(LiveView {
            ts: 1_000,
            day_start: 0,
            day_pnl: BTreeMap::new(),
            daily_limit: 100.0,
            max_loss: 50.0,
            trips: vec![],
            orders: vec![],
            failed: BTreeMap::new(),
            streams: BTreeMap::new(),
            polled: vec![],
        });
        let base_p = PositionEvent {
            inst: "ETH-USDT-SWAP".into(),
            dir: Some(Dir::Long),
            one_way: false,
            qty: 1.0,
            entry: 3000.0,
            mark: 3000.0,
            upl: 0.0,
            notional: 3000.0,
            opened_ms: Some(1_000),
        };
        apply_optimistic_position(&m, 1, &base_p, 1_100);
        apply_optimistic_position(
            &m,
            1,
            &PositionEvent {
                dir: Some(Dir::Short),
                ..base_p.clone()
            },
            1_200,
        );
        assert_eq!(m.view.lock().unwrap().as_ref().unwrap().trips.len(), 2);
        // Close only Long side
        assert_eq!(
            apply_optimistic_position(&m, 1, &PositionEvent { qty: 0.0, ..base_p }, 1_300),
            PositionImpact::Structural
        );
        let v = m.view.lock().unwrap();
        let trips = &v.as_ref().unwrap().trips;
        assert_eq!(trips.len(), 1);
        assert_eq!(trips[0].dir, Dir::Short);
    }

    #[test]
    fn inverse_mark_deltas_and_trip_risks() {
        let mut view = LiveView {
            ts: 1_000,
            day_start: 0,
            day_pnl: BTreeMap::new(),
            daily_limit: 100.0,
            max_loss: 50.0,
            trips: vec![
                LiveTrip {
                    key: "1|BTC-PERPETUAL|long".into(),
                    account: 1,
                    inst: "BTC-PERPETUAL".into(),
                    base: "BTC".into(),
                    dir: Dir::Long,
                    first_seen: 0,
                    opened_ms: 0,
                    entry: 100_000.0,
                    mark: 100_000.0,
                    qty: 0.1,
                    upl: 0.0,
                    notional: 10_000.0,
                    last_qty: 0.1,
                    last_upl: 0.0,
                    max_qty: 0.1,
                    max_notional: 10_000.0,
                    stop_frac: 1.0,
                    stop_loss: 200.0,
                    closed_ms: None,
                    first_full_ms: None,
                    first_stop: None,
                },
                LiveTrip {
                    key: "2|PI_XBTUSD|short".into(),
                    account: 2,
                    inst: "PI_XBTUSD".into(),
                    base: "BTC".into(),
                    dir: Dir::Short,
                    first_seen: 0,
                    opened_ms: 0,
                    entry: 100_000.0,
                    mark: 100_000.0,
                    qty: 0.05,
                    upl: 0.0,
                    notional: 5_000.0,
                    last_qty: 0.05,
                    last_upl: 0.0,
                    max_qty: 0.05,
                    max_notional: 5_000.0,
                    stop_frac: 1.0,
                    stop_loss: 100.0,
                    closed_ms: None,
                    first_full_ms: None,
                    first_stop: None,
                },
            ],
            orders: vec![],
            failed: BTreeMap::new(),
            streams: BTreeMap::new(),
            polled: vec![],
        };
        let anchors = HashMap::from([
            ("1|BTC-PERPETUAL|long".into(), (100_000.0, 0.0, 10_000.0)),
            ("2|PI_XBTUSD|short".into(), (100_000.0, 0.0, 5_000.0)),
        ]);
        let ex_map = HashMap::from([(1, "deribit".into()), (2, "kraken".into())]);
        let ticks = HashMap::from([
            (("deribit".into(), "BTC-PERPETUAL".into()), 110_000.0),
            (("kraken".into(), "PI_XBTUSD".into()), 90_000.0),
        ]);
        let deltas = apply_mark_deltas(&mut view, &anchors, &ex_map, &ticks, 2_000);
        assert_eq!(deltas.len(), 2);
        // Long $10k from 100k -> 110k: USD UPL = +$1,000, notional stays $10,000
        assert!((view.trips[0].upl - 1_000.0).abs() < 1e-6);
        assert_eq!(view.trips[0].notional, 10_000.0);
        // Short $5k from 100k -> 90k: USD UPL = +$500, notional stays $5,000
        assert!((view.trips[1].upl - 500.0).abs() < 1e-6);
        assert_eq!(view.trips[1].notional, 5_000.0);

        let trips_map: BTreeMap<String, LiveTrip> = view
            .trips
            .iter()
            .map(|t| (t.key.clone(), t.clone()))
            .collect();
        let snap = Snapshot {
            ts: 2_000,
            positions: vec![sealpilot_core::live::Position {
                account: 1,
                inst: "BTC-PERPETUAL".into(),
                base: "BTC".into(),
                dir: Dir::Long,
                qty: 0.1,
                entry: 100_000.0,
                mark: 110_000.0,
                upl: 1_000.0,
                notional: 10_000.0,
                opened_ms: None,
                leverage: Some(10.0),
                liq_px: Some(91_000.0),
            }],
            stops: vec![
                sealpilot_core::live::Stop {
                    account: 1,
                    inst: "BTC-PERPETUAL".into(),
                    dir: Dir::Long,
                    trigger: 95_000.0,
                    frac: 0.5,
                },
                sealpilot_core::live::Stop {
                    account: 1,
                    inst: "BTC-PERPETUAL".into(),
                    dir: Dir::Long,
                    trigger: 98_000.0,
                    frac: 0.5,
                },
                sealpilot_core::live::Stop {
                    account: 1,
                    inst: "BTC-PERPETUAL".into(),
                    dir: Dir::Long,
                    trigger: 105_000.0, // profit-side, ignored
                    frac: 0.5,
                },
            ],
            ..Default::default()
        };
        let risks = compute_trip_risks(&snap, &trips_map);
        let r = risks.get("1|BTC-PERPETUAL|long").unwrap();
        assert_eq!(r.stop_px, Some(98_000.0));
        assert_eq!(r.liq_px, Some(91_000.0));
        assert!(!risks.contains_key("2|PI_XBTUSD|short"));
    }
}
