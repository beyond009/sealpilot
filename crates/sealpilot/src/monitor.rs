//! Live monitor: reads every account's positions, stops and orders once a minute (sooner when a stream reports
//! a change), checks the rules and sends alerts to the enabled channels.

use crate::{now_ms, sync, AppState};
use anyhow::Result;
use sealpilot_core::live::{
    day_start, evaluate, on_close, render, Alert, LiveState, LiveTrip, Message, Order, Snapshot,
};
use sealpilot_core::RuleSettings;
use sealpilot_exchange::history::BinanceFutures;
use sealpilot_exchange::live::{AccountView, CloseResult};
use sealpilot_exchange::stream::{self, Event, OKX_BUSINESS, OKX_PRIVATE};
use sealpilot_exchange::{Credentials, LocalKeys};
use sealpilot_notify::{Channel, ChannelConfig, HttpChannel};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

const POLL: Duration = Duration::from_secs(60);
/// After a stream event, wait this long so a burst of fills settles before positions are read again.
const SETTLE: Duration = Duration::from_secs(3);
/// A closed position whose result never shows up is recorded without one after this long.
const RESULT_WAIT_MS: i64 = 30 * 60_000;
/// A position seen within this long of its open time gets a plan prompt.
const OPEN_PROMPT_MS: i64 = 10 * 60_000;

#[derive(Default)]
pub struct Monitor {
    kick: Notify,
    pub view: std::sync::Mutex<Option<LiveView>>,
    streams: std::sync::Mutex<HashMap<i64, tokio::task::JoinHandle<()>>>,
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
}

struct Acc {
    id: i64,
    label: String,
    kind: String,
    creds: Credentials,
    keys: Arc<LocalKeys>,
}

async fn accounts(state: &AppState) -> Result<Vec<Acc>> {
    let rows: Vec<(i64, String, String, String)> =
        sqlx::query_as("SELECT id, label, account_kind, secret FROM accounts WHERE account_kind IN ('okx', 'binance_pm', 'binance_um', 'bybit', 'gate', 'hyperliquid') ORDER BY id")
            .fetch_all(&state.db)
            .await?;
    let mut out = Vec::new();
    for (id, label, kind, secret) in rows {
        let plain = state.sealer.open(&format!("account:{id}"), &secret)?;
        let creds: Credentials = serde_json::from_slice(&plain)?;
        out.push(Acc {
            id,
            label,
            kind,
            keys: Arc::new(LocalKeys {
                account: id,
                creds: creds.clone(),
            }),
            creds,
        });
    }
    Ok(out)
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

async fn read_account(
    state: &AppState,
    a: &Acc,
    day: i64,
    now: i64,
) -> Result<(AccountView, f64), String> {
    let ex = &state.exchange;
    let r = async {
        match a.kind.as_str() {
            "okx" => Ok::<_, sealpilot_exchange::ExchangeError>((
                ex.okx_view(&*a.keys, a.id).await?,
                ex.okx_realized_since(&*a.keys, day).await?,
            )),
            "bybit" => Ok((
                ex.bybit_view(&*a.keys, a.id).await?,
                ex.bybit_realized_since(&*a.keys, day, now).await?,
            )),
            "gate" => Ok((
                ex.gate_view(&*a.keys, a.id).await?,
                ex.gate_realized_since(&*a.keys, day).await?,
            )),
            "hyperliquid" => Ok((
                ex.hl_view(&a.creds.key, a.id).await?,
                ex.hl_realized_since(&a.creds.key, day).await?,
            )),
            _ => {
                let v = BinanceFutures::from_kind(&a.kind).expect("binance futures kind");
                Ok((
                    ex.binance_view(&*a.keys, v, a.id).await?,
                    ex.binance_realized_since(&*a.keys, v, day, now).await?,
                ))
            }
        }
    }
    .await;
    r.map_err(|e| e.to_string())
}

async fn close_result(state: &AppState, a: &Acc, t: &LiveTrip) -> Option<CloseResult> {
    let ex = &state.exchange;
    let r = match a.kind.as_str() {
        "okx" => {
            ex.okx_close_result(&*a.keys, &t.inst, t.dir, t.opened_ms)
                .await
        }
        "bybit" => {
            ex.bybit_close_result(&*a.keys, &t.inst, t.opened_ms, now_ms())
                .await
        }
        "gate" => {
            ex.gate_close_result(&*a.keys, &t.inst, t.dir, t.opened_ms)
                .await
        }
        "hyperliquid" => ex.hl_close_result(&a.creds.key, &t.inst, t.opened_ms).await,
        _ => {
            let v = BinanceFutures::from_kind(&a.kind)?;
            ex.binance_close_result(&*a.keys, v, &t.inst, t.opened_ms, now_ms())
                .await
        }
    };
    r.unwrap_or_else(|e| {
        tracing::warn!("result of a closed position on account {}: {e}", a.id);
        None
    })
}

/// One pass: read all accounts, check the rules, send alerts.
pub async fn check(state: &Arc<AppState>) -> Result<()> {
    let rules = crate::api::load_rules(state)
        .await
        .map_err(|_| anyhow::anyhow!("cannot read the rules"))?;
    let accs = accounts(state).await?;
    let names: BTreeMap<i64, String> = accs.iter().map(|a| (a.id, a.label.clone())).collect();
    state.plug.labels.refresh(&state.db).await;
    let now = now_ms();
    let day = day_start(now, rules.tz_offset_min);
    let reads =
        futures_util::future::join_all(accs.iter().map(|a| read_account(state, a, day, now))).await;
    let mut snap = Snapshot {
        ts: now,
        ..Default::default()
    };
    let mut failed = BTreeMap::new();
    for (a, r) in accs.iter().zip(reads) {
        match r {
            Ok((v, pnl)) => {
                snap.positions.extend(v.positions);
                snap.stops.extend(v.stops);
                snap.orders.extend(v.orders);
                snap.day_pnl.insert(a.id, pnl);
            }
            Err(e) => {
                tracing::warn!("reading account {} failed: {e}", a.id);
                snap.failed.insert(a.id);
                failed.insert(a.id, e);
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
    let (mut alerts, closed) = evaluate(&mut ls, &snap, &rules, &names);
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
    if rules.note_prompts {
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
    crate::trial::record_cover(state, &closed).await;
    ls.pending.extend(closed);
    let pending = std::mem::take(&mut ls.pending);
    let mut resync = Vec::new();
    for t in pending {
        let Some(a) = accs.iter().find(|a| a.id == t.account) else {
            continue;
        };
        match close_result(state, a, &t).await {
            Some(r) => {
                crate::plug::emit::closed(state, &t, Some(&r)).await;
                if rules.note_prompts {
                    prompts.push(crate::journal::close_prompt(
                        &t,
                        &a.label,
                        Some(r.pnl),
                        &rules.alert_lang,
                        url.as_deref(),
                    ));
                }
                alerts.extend(on_close(
                    &mut ls,
                    &t,
                    Some(r.pnl),
                    r.liquidated,
                    &rules,
                    &a.label,
                ));
                resync.push(a.id);
            }
            None if now - t.closed_ms.unwrap_or(now) > RESULT_WAIT_MS => {
                crate::plug::emit::closed(state, &t, None).await;
                if rules.note_prompts {
                    prompts.push(crate::journal::close_prompt(
                        &t,
                        &a.label,
                        None,
                        &rules.alert_lang,
                        url.as_deref(),
                    ));
                }
                alerts.extend(on_close(&mut ls, &t, None, false, &rules, &a.label))
            }
            None => ls.pending.push(t),
        }
    }
    alerts.extend(crate::custom_rules::run_live(state, &snap, &mut ls, &rules).await);
    alerts.extend(equity_floor(state, &accs, &mut ls, &rules, now).await);
    save_state(state, &ls).await?;
    let streams = {
        let s = state.monitor.streams.lock().expect("streams lock");
        accs.iter()
            .map(|a| (a.id, s.get(&a.id).is_some_and(|h| !h.is_finished())))
            .collect()
    };
    *state.monitor.view.lock().expect("view lock") = Some(LiveView {
        ts: now,
        day_start: day,
        day_pnl: snap.day_pnl.clone(),
        daily_limit: rules.daily_loss_limit_usd,
        max_loss: rules.max_loss_usd,
        trips: ls.trips.values().cloned().collect(),
        orders: snap.orders.clone(),
        failed,
        streams,
    });
    crate::plug::emit::rules(state, &alerts, &names).await;
    send(state, &rules, alerts).await;
    for p in prompts {
        deliver(state, "SealPilot", &p).await;
    }
    // A closed trade shows up in the history and dashboard after a sync.
    resync.sort_unstable();
    resync.dedup();
    if let Some(h) = state
        .kernel
        .service::<dyn sealpilot_kernel::exchange::HistorySync>()
    {
        for id in resync {
            h.spawn_sync(id);
        }
    }
    Ok(())
}

/// The trial's equity floor: total equity of its OKX accounts, read at most once a minute. Repeats
/// every reminder interval while equity stays at or below the floor.
async fn equity_floor(
    state: &AppState,
    accs: &[Acc],
    ls: &mut LiveState,
    rules: &RuleSettings,
    now: i64,
) -> Vec<Alert> {
    static LAST: std::sync::Mutex<i64> = std::sync::Mutex::new(0);
    let Some(spec) = crate::trial::active_spec(state).await else {
        return Vec::new();
    };
    let Some(floor) = spec.settings.equity_floor_usd else {
        return Vec::new();
    };
    {
        let mut last = LAST.lock().expect("equity check lock");
        if now - *last < 60_000 {
            return Vec::new();
        }
        *last = now;
    }
    let remind = (rules.remind_min * 60_000.0) as i64;
    let mut out = Vec::new();
    for a in accs
        .iter()
        .filter(|a| a.kind == "okx" && (spec.accounts.is_empty() || spec.accounts.contains(&a.id)))
    {
        let equity = match state.exchange.okx_equity(&*a.keys).await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("reading the equity of account {}: {e}", a.id);
                continue;
            }
        };
        let key = format!("equity_floor|{}", a.id);
        if equity > floor {
            ls.sent.remove(&key);
            continue;
        }
        if ls.sent.get(&key).is_some_and(|t| now - t < remind) {
            continue;
        }
        ls.sent.insert(key.clone(), now);
        out.push(Alert {
            rule: "equity_floor".into(),
            key,
            ts: now,
            message: Message::EquityFloor {
                account: a.label.clone(),
                equity,
                floor,
            },
        });
    }
    out
}

/// Store alerts and push them to every enabled channel.
/// Store alerts and push them to every enabled channel. With AI alert advice on, `ai.alert-advice` (on
/// `rule.broken`) sends advice as a second message: the alert itself is never held up.
pub async fn send(state: &Arc<AppState>, rules: &RuleSettings, alerts: Vec<Alert>) {
    for a in alerts {
        let mut text = render(&a.message, &rules.alert_lang);
        if let Some(n) = crate::trial::nth_violation(state, &a).await {
            text = crate::trial::with_count(&text, n, &rules.alert_lang);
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
        if let Err(e) = id {
            tracing::warn!("alert not stored: {e}");
        }
        deliver(state, "SealPilot", &text).await;
    }
}

/// Send one message to every enabled channel and every browser that subscribed. Returns how many accepted it.
pub async fn deliver(state: &AppState, title: &str, text: &str) -> usize {
    let mut ok = 0;
    for (id, ch) in enabled_channels(state).await {
        match ch.send(title, text).await {
            Ok(()) => ok += 1,
            Err(e) => tracing::warn!("channel {id}: {e}"),
        }
    }
    ok + crate::push::send_to(state, None, title, text).await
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
    if let Some(line) = crate::trial::report_line(state, &rules.alert_lang).await {
        text.push_str("\n\n");
        text.push_str(&line);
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
        deliver(&state, "SealPilot", &text).await;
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

async fn enabled_channels(state: &AppState) -> Vec<(i64, HttpChannel)> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, secret FROM channels WHERE enabled = 1")
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    rows.into_iter()
        .filter_map(|(id, sealed)| {
            let plain = state.sealer.open(&format!("channel:{id}"), &sealed).ok()?;
            let cfg: ChannelConfig = serde_json::from_slice(&plain).ok()?;
            Some((id, HttpChannel::new(cfg)))
        })
        .collect()
}

/// A stream event: alerts that do not need a snapshot go out at once, and the next check runs soon.
async fn on_event(state: &Arc<AppState>, account: i64, label: &str, e: Event) {
    let rules = crate::api::load_rules(state).await.unwrap_or_default();
    let now = now_ms();
    let mut alerts = Vec::new();
    if let Event::Order(o) = &e {
        crate::plug::emit::fill(state, account, o).await;
    }
    match &e {
        Event::Order(o) if o.liquidation && matches!(o.status.as_str(), "filled" | "partial") => {
            if rules.enabled.liquidation {
                alerts.push(Alert {
                    rule: "liquidation".into(),
                    key: format!("liq_fill|{account}|{}", o.id),
                    ts: now,
                    message: Message::LiquidationFill {
                        account: label.into(),
                        inst: o.inst.clone(),
                        side: o.side.clone(),
                        qty: o.filled,
                        px: o.avg,
                    },
                });
            }
        }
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
        Event::NearLiquidation { inst, mark, liq } if rules.enabled.liquidation => {
            alerts.push(Alert {
                rule: "liquidation".into(),
                key: format!(
                    "near_liq|{account}|{inst}|{}",
                    day_start(now, rules.tz_offset_min)
                ),
                ts: now,
                message: Message::NearLiquidation {
                    account: label.into(),
                    inst: inst.clone(),
                    mark: *mark,
                    liq: *liq,
                },
            })
        }
        Event::RiskLevel(level)
            if rules.enabled.liquidation
                && matches!(
                    level.as_str(),
                    "MARGIN_CALL"
                        | "SUPPLY_MARGIN"
                        | "REDUCE_ONLY"
                        | "ACTIVE_LIQUIDATION"
                        | "FORCE_LIQUIDATION"
                ) =>
        {
            alerts.push(Alert {
                rule: "liquidation".into(),
                key: format!("risk|{account}|{level}|{}", now / 600_000),
                ts: now,
                message: Message::RiskLevel {
                    account: label.into(),
                    level: level.clone(),
                },
            })
        }
        _ => {}
    }
    // Stream alerts are not in the live state: skip ones already stored (a reconnect may replay an order).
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
    crate::plug::emit::rules(
        state,
        &fresh,
        &BTreeMap::from([(account, label.to_string())]),
    )
    .await;
    send(state, &rules, fresh).await;
    state.monitor.kick.notify_one();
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
    for a in accs {
        if streams.get(&a.id).is_some_and(|h| !h.is_finished()) {
            continue;
        }
        let (st, tx, id, label, kind, creds) = (
            state.clone(),
            tx.clone(),
            a.id,
            a.label.clone(),
            a.kind.clone(),
            a.keys.clone(),
        );
        streams.insert(
            a.id,
            tokio::spawn(async move {
                let urls: Vec<&str> = match kind.as_str() {
                    "okx" => vec![OKX_PRIVATE, OKX_BUSINESS],
                    "bybit" => vec![sealpilot_exchange::bybit::BYBIT_PRIVATE],
                    "gate" => vec![sealpilot_exchange::gate::GATE_WS],
                    "hyperliquid" => vec![sealpilot_exchange::hyperliquid::HL_WS],
                    _ => vec![""],
                };
                let tasks = urls.into_iter().map(|url| {
                    let (st, tx, label, kind, creds) = (
                        st.clone(),
                        tx.clone(),
                        label.clone(),
                        kind.clone(),
                        creds.clone(),
                    );
                    async move {
                        let mut backoff = 1u64;
                        loop {
                            let (etx, mut erx) = mpsc::channel::<Event>(64);
                            let fwd = {
                                let (tx, label) = (tx.clone(), label.clone());
                                tokio::spawn(async move {
                                    while let Some(e) = erx.recv().await {
                                        if tx.send((id, label.clone(), e)).await.is_err() {
                                            break;
                                        }
                                    }
                                })
                            };
                            let started = std::time::Instant::now();
                            let r = match kind.as_str() {
                                "okx" => stream::okx(&st.exchange, &*creds, url, &etx).await,
                                "bybit" => {
                                    sealpilot_exchange::bybit::bybit_stream(
                                        &st.exchange,
                                        url,
                                        &*creds,
                                        &etx,
                                    )
                                    .await
                                }
                                "gate" => {
                                    sealpilot_exchange::gate::gate_stream(
                                        &st.exchange,
                                        url,
                                        &*creds,
                                        &etx,
                                    )
                                    .await
                                }
                                "hyperliquid" => {
                                    sealpilot_exchange::hyperliquid::hl_stream(
                                        &st.exchange,
                                        url,
                                        &creds.creds.key,
                                        &etx,
                                    )
                                    .await
                                }
                                _ => {
                                    let v = BinanceFutures::from_kind(&kind)
                                        .expect("binance futures kind");
                                    stream::binance(&st.exchange, &*creds, v, &etx).await
                                }
                            };
                            drop(etx);
                            let _ = fwd.await;
                            if started.elapsed() > Duration::from_secs(120) {
                                backoff = 1;
                            }
                            match r {
                                Ok(()) => {
                                    tracing::info!("stream of account {id} closed, reconnecting")
                                }
                                Err(e) => tracing::warn!(
                                    "stream of account {id}: {e}; reconnecting in {backoff} s"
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
    loop {
        match accounts(&state).await {
            Ok(accs) => ensure_streams(&state, &accs, &tx),
            Err(e) => tracing::warn!("monitor cannot read accounts: {e:#}"),
        }
        if let Err(e) = check(&state).await {
            tracing::warn!("monitor check failed: {e:#}");
        }
        if let Err(e) = maybe_report(&state).await {
            tracing::warn!("daily report failed: {e:#}");
        }
        tokio::select! {
            _ = tokio::time::sleep(POLL) => {}
            _ = state.monitor.kick.notified() => tokio::time::sleep(SETTLE).await,
        }
    }
}

/// Run a check soon (after accounts or rules change).
pub fn kick(state: &AppState) {
    state.monitor.kick.notify_one();
}

/// Test-only door to the stream-event path, for the golden harness (tests/golden/adapter.rs).
#[cfg(test)]
pub(crate) async fn golden_on_event(state: &Arc<AppState>, account: i64, label: &str, e: Event) {
    on_event(state, account, label, e).await
}
