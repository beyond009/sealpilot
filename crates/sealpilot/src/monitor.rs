//! Live monitor: reads every account's positions, stops and orders once a minute (sooner when a stream reports
//! a change), checks the rules and sends alerts to the enabled channels.

use crate::{now_ms, sync, AppState};
use anyhow::Result;
use sealpilot_core::live::{
    day_start, render, Alert, ClosedTrip, LiveState, LiveTrip, Message, Order, Snapshot,
};
use sealpilot_core::RuleSettings;
use sealpilot_exchange::live::AccountView;
use sealpilot_exchange::stream::Event;
use sealpilot_kernel::exchange::{CloseResult, ExchangeAccount, ExchangeAdapter, StreamEvent};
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

async fn read_account(
    state: &AppState,
    a: &Acc,
    day: i64,
    now: i64,
) -> Result<(AccountView, f64), String> {
    let ad = adapter(state, a)?;
    let r = async {
        let v = ad.view(&a.ex).await?;
        let pnl = ad.realized_since(&a.ex, day, now).await?;
        anyhow::Ok((crate::plug::emit::core_view(&v)?, pnl))
    }
    .await;
    r.map_err(|e| format!("{e:#}"))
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
    // One pass: track the positions, let the rules engines check it (`live.pass@1`: rules.core, rules.custom),
    // then move the trips on. The engines' alerts come back as `rule.broken@1` (plug::rules_sink).
    ls.day = day;
    let collecting = crate::plug::rules_sink::Collecting::start();
    let mut engines = state.kernel.subscribe();
    let tracked = sealpilot_core::live::track(&mut ls, &snap);
    crate::plug::rules_sink::live_pass(
        state,
        crate::plug::rules_sink::pass_of(&snap, &ls, &tracked, day),
    )
    .await;
    let pass_broken = crate::plug::rules_sink::take(&mut engines);
    sealpilot_core::live::advance(&mut ls, &snap);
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
    let read: Vec<i64> = all
        .iter()
        .copied()
        .filter(|id| !failed.contains_key(id))
        .collect();
    state.ops.pass_done(now, &all, &read);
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
        polled,
    });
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
        if let Err(e) = id {
            tracing::warn!("alert not stored: {e}");
        }
        crate::alert_sink::deliver(state, "SealPilot", &text).await;
    }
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
    if !matches!(e, Event::AccountChanged) {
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
