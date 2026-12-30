//! 24/7 mark-price stream reconciler and sequential alert evaluator for `sealpilot.price-alerts`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sealpilot_kernel::events::LivePass;
use sealpilot_kernel::exchange::{AdapterError, ExchangeAdapter, MarkPrice};
use sealpilot_kernel::{Ctx, KernelError, Locale, Notification, NotifyLevel, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;

use crate::eval::{self, PriceAlert, PriceTick, RepeatMode};
use crate::store;
use crate::{Config, ID};

const RECONCILE_EVERY: Duration = Duration::from_secs(15);
const PRICE_STALE_MS: i64 = 120_000;
const PASS_MAX_AGE_MS: i64 = 30_000;
const TICK_BUFFER: usize = 512;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamState {
    /// `idle` | `connecting` | `live` | `pass_only` | `error`
    pub status: String,
    pub insts: Vec<String>,
    pub error: Option<String>,
    pub updated_at: i64,
}

impl StreamState {
    fn new(status: impl Into<String>, insts: Vec<String>, error: Option<String>, now: i64) -> Self {
        Self {
            status: status.into(),
            insts,
            error,
            updated_at: now,
        }
    }
}

/// Aborts all owned child stream tasks when dropped (e.g. when the reconciler task is aborted on plugin stop).
struct StreamGuards {
    tasks: HashMap<String, (BTreeSet<String>, Vec<JoinHandle<()>>)>,
}

impl StreamGuards {
    fn new() -> Self {
        Self {
            tasks: HashMap::new(),
        }
    }

    fn abort_exchange(&mut self, ex: &str) {
        if let Some((_, handles)) = self.tasks.remove(ex) {
            for h in handles {
                h.abort();
            }
        }
    }
}

impl Drop for StreamGuards {
    fn drop(&mut self) {
        for (_, (_, handles)) in self.tasks.drain() {
            for h in handles {
                h.abort();
            }
        }
    }
}

type PriceMap = HashMap<(String, String), (f64, i64)>;
type StreamMap = HashMap<String, StreamState>;

pub struct Engine {
    latest_prices: Mutex<PriceMap>,
    streams: Mutex<StreamMap>,
    inst_streams: Mutex<StreamMap>,
    pub(crate) state_lock: tokio::sync::Mutex<()>,
    active_alerts: Mutex<Vec<PriceAlert>>,
    tick_tx: mpsc::Sender<PriceTick>,
    reconcile_notify: Arc<Notify>,
}

impl Engine {
    pub async fn start(ctx: Ctx, cfg: Config) -> Result<Arc<Self>> {
        let initial = store::list_enabled_alerts(&ctx).await?;
        let (tick_tx, tick_rx) = mpsc::channel::<PriceTick>(TICK_BUFFER);
        let reconcile_notify = Arc::new(Notify::new());
        let engine = Arc::new(Self {
            latest_prices: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
            inst_streams: Mutex::new(HashMap::new()),
            state_lock: tokio::sync::Mutex::new(()),
            active_alerts: Mutex::new(initial),
            tick_tx,
            reconcile_notify,
        });

        // Single sequential evaluator: prevents duplicate fires and keeps DB/notification ordering sane.
        {
            let task_ctx = ctx.clone();
            let engine = engine.clone();
            let max_history = cfg.max_history;
            ctx.spawn(async move {
                run_evaluator(task_ctx, engine, tick_rx, max_history).await;
            });
        }

        // Reconciler owning all mark_stream child handles via StreamGuards.
        {
            let task_ctx = ctx.clone();
            let engine = engine.clone();
            ctx.spawn(async move {
                run_reconciler(task_ctx, engine).await;
            });
        }

        // Fallback feed from live monitor passes (covers open positions on exchanges without mark_stream, e.g. tastytrade).
        {
            let engine = engine.clone();
            ctx.on::<LivePass>(move |ctx, pass| {
                let engine = engine.clone();
                Box::pin(async move {
                    let now = ctx.now_ms();
                    if pass.ts <= 0 || now.saturating_sub(pass.ts) > PASS_MAX_AGE_MS {
                        return;
                    }
                    let accounts = match ctx.accounts().list().await {
                        Ok(a) => a,
                        Err(_) => return,
                    };
                    let ex_by_acc: HashMap<i64, String> = accounts
                        .into_iter()
                        .map(|a| (a.id, a.exchange.to_ascii_lowercase()))
                        .collect();

                    for pos in &pass.positions {
                        if !pos.mark.is_finite() || pos.mark <= 0.0 {
                            continue;
                        }
                        let Some(exchange) = ex_by_acc.get(&pos.account) else {
                            continue;
                        };
                        let Ok(inst) = eval::canonical_inst(exchange, &pos.inst) else {
                            continue;
                        };
                        let stream = lock(&engine.inst_streams)
                            .get(&format!("{exchange}:{inst}"))
                            .cloned();
                        if stream
                            .as_ref()
                            .is_some_and(|s| matches!(s.status.as_str(), "live" | "connecting"))
                        {
                            continue;
                        }
                        if let Some(&(_, ts)) =
                            lock(&engine.latest_prices).get(&(exchange.clone(), inst.clone()))
                        {
                            if ts > pass.ts
                                || (stream.is_some_and(|s| s.status != "pass_only")
                                    && now.saturating_sub(ts) <= PASS_MAX_AGE_MS)
                            {
                                continue;
                            }
                        }
                        let tick = PriceTick {
                            exchange: exchange.clone(),
                            inst,
                            mark: pos.mark,
                            ts: pass.ts,
                        };
                        let _ = engine.tick_tx.try_send(tick);
                    }
                })
            })?;
        }

        Ok(engine)
    }

    pub async fn reload(&self, ctx: &Ctx) -> Result<()> {
        let guard = self.state_lock.lock().await;
        self.reload_locked(ctx, guard).await
    }

    pub(crate) async fn reload_locked(
        &self,
        ctx: &Ctx,
        guard: tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<()> {
        *lock(&self.active_alerts) = store::list_enabled_alerts(ctx).await?;
        drop(guard);
        self.reconcile_notify.notify_one();
        Ok(())
    }

    pub fn snapshot(&self, now: i64) -> (PriceMap, StreamMap, StreamMap) {
        let mut prices = lock(&self.latest_prices).clone();
        prices.retain(|_, (_, ts)| now.saturating_sub(*ts) <= PRICE_STALE_MS);
        let streams = lock(&self.streams);
        (prices, streams.clone(), lock(&self.inst_streams).clone())
    }

    fn set_stream_state(&self, ex: &str, state: StreamState) {
        let mut streams = lock(&self.streams);
        let mut instruments = lock(&self.inst_streams);
        for inst in &state.insts {
            instruments.insert(
                format!("{ex}:{inst}"),
                StreamState::new(
                    &state.status,
                    vec![inst.clone()],
                    state.error.clone(),
                    state.updated_at,
                ),
            );
        }
        streams.insert(ex.into(), state);
    }

    fn set_instrument(&self, ex: &str, inst: &str, status: &str, error: Option<String>, now: i64) {
        let mut streams = lock(&self.streams);
        let Some(overall) = streams.get_mut(ex) else {
            return;
        };
        let mut instruments = lock(&self.inst_streams);
        let Some(state) = instruments.get_mut(&format!("{ex}:{inst}")) else {
            return;
        };
        *state = StreamState::new(status, vec![inst.into()], error, now);
        let mut errors = Vec::new();
        let mut live = false;
        let mut connecting = false;
        for symbol in &overall.insts {
            if let Some(s) = instruments.get(&format!("{ex}:{symbol}")) {
                live |= s.status == "live";
                connecting |= s.status == "connecting";
                if let Some(e) = &s.error {
                    errors.push(format!("{symbol}: {e}"));
                }
            }
        }
        overall.status = if live {
            "live"
        } else if connecting {
            "connecting"
        } else if errors.is_empty() {
            "pass_only"
        } else {
            "error"
        }
        .into();
        overall.error = (!errors.is_empty()).then(|| errors.join("; "));
        overall.updated_at = now;
    }

    fn remove_stream_state(&self, ex: &str) {
        let mut streams = lock(&self.streams);
        if let Some(state) = streams.remove(ex) {
            let mut instruments = lock(&self.inst_streams);
            for inst in state.insts {
                instruments.remove(&format!("{ex}:{inst}"));
            }
        }
    }
}

async fn run_evaluator(
    ctx: Ctx,
    engine: Arc<Engine>,
    mut tick_rx: mpsc::Receiver<PriceTick>,
    max_history: u32,
) {
    while let Some(tick) = tick_rx.recv().await {
        if !tick.mark.is_finite() || tick.mark <= 0.0 {
            continue;
        }
        let Ok(inst) = eval::canonical_inst(&tick.exchange, &tick.inst) else {
            continue;
        };
        let guard = engine.state_lock.lock().await;
        let now = ctx.now_ms();
        let candidates = {
            let alerts = lock(&engine.active_alerts);
            let mut matching = alerts
                .iter()
                .filter(|a| a.exchange == tick.exchange && a.inst == inst)
                .peekable();
            if matching.peek().is_none() {
                continue;
            }
            let mut prices = lock(&engine.latest_prices);
            let key = (tick.exchange.clone(), inst.clone());
            if prices.get(&key).is_some_and(|(_, ts)| *ts > tick.ts) {
                continue;
            }
            prices.insert(key, (tick.mark, tick.ts));
            matching
                .filter(|a| tick.ts >= a.updated_at && eval::should_trigger(a, tick.mark, now))
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut fired = Vec::new();
        let mut disabled = false;
        for alert in candidates {
            match store::record_trigger(&ctx, &alert, tick.mark, now, max_history).await {
                Ok(id) => {
                    let mut alerts = lock(&engine.active_alerts);
                    if alert.mode == RepeatMode::Once {
                        alerts.retain(|a| a.id != alert.id);
                        disabled = true;
                    } else if let Some(a) = alerts.iter_mut().find(|a| a.id == alert.id) {
                        a.trigger_count += 1;
                        a.last_triggered_at = Some(now);
                        a.last_triggered_px = Some(tick.mark);
                        a.updated_at = now;
                    }
                    fired.push((alert, id));
                }
                Err(e) => tracing::warn!(
                    plugin = ID,
                    alert_id = alert.id,
                    "failed to persist trigger: {e:#}"
                ),
            }
        }
        drop(guard);
        if disabled {
            engine.reconcile_notify.notify_one();
        }
        for (alert, id) in fired {
            let task_ctx = ctx.clone();
            ctx.spawn(deliver(task_ctx, alert, tick.mark, id));
        }
    }
}

async fn deliver(ctx: Ctx, alert: PriceAlert, mark: f64, id: i64) {
    let lang = match ctx.get::<dyn Locale>() {
        Some(loc) => loc.lang().await,
        None => "en".into(),
    };

    let (title, body) = eval::format_notification(&alert, mark, &lang);
    let n = Notification {
        title,
        body,
        level: NotifyLevel::Alert,
        url: Some("/#price-alerts".into()),
        plugin: String::new(),
    };
    let (delivered, failed, delivery_error) = match ctx.notify().send(n).await {
        Ok(report) => {
            let err = if report.failed.is_empty() {
                None
            } else {
                Some(
                    report
                        .failed
                        .iter()
                        .map(|(ch, why)| format!("{ch}: {why}"))
                        .collect::<Vec<_>>()
                        .join("; "),
                )
            };
            (
                report.delivered.len() as i64,
                report.failed.len() as i64,
                err,
            )
        }
        Err(e) => {
            let msg = match KernelError::of(&e) {
                Some(KernelError::Unavailable(_)) => "no_channel".to_string(),
                Some(KernelError::RateLimited(r)) => format!("rate_limited: {r}"),
                _ => format!("{e:#}"),
            };
            tracing::warn!(
                plugin = ID,
                alert_id = alert.id,
                "notification failed: {msg}"
            );
            (0, 0, Some(msg))
        }
    };
    if let Err(e) =
        store::update_history_delivery(&ctx, id, delivered, failed, delivery_error.as_deref()).await
    {
        tracing::warn!(
            plugin = ID,
            history_id = id,
            "failed to update delivery: {e:#}"
        );
    }
}

async fn run_reconciler(ctx: Ctx, engine: Arc<Engine>) {
    let mut guards = StreamGuards::new();
    let mut tick = tokio::time::interval(RECONCILE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        reconcile_once(&ctx, &engine, &mut guards);
        tokio::select! {
            _ = engine.reconcile_notify.notified() => {}
            _ = tick.tick() => {}
        }
    }
}

fn reconcile_once(ctx: &Ctx, engine: &Arc<Engine>, guards: &mut StreamGuards) {
    let mut wanted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    {
        let alerts = lock(&engine.active_alerts);
        for a in alerts.iter() {
            if a.enabled {
                wanted
                    .entry(a.exchange.clone())
                    .or_default()
                    .insert(a.inst.clone());
            }
        }
    }

    lock(&engine.latest_prices)
        .retain(|(ex, inst), _| wanted.get(ex).is_some_and(|set| set.contains(inst)));

    // Abort streams that are no longer needed or whose instrument set changed.
    let existing: Vec<String> = guards.tasks.keys().cloned().collect();
    for ex in existing {
        let keep = match (wanted.get(&ex), guards.tasks.get(&ex)) {
            (Some(want_insts), Some((have_insts, handles))) => {
                want_insts == have_insts
                    && !handles.is_empty()
                    && handles.iter().all(|h| !h.is_finished())
            }
            _ => false,
        };
        if !keep {
            guards.abort_exchange(&ex);
            engine.remove_stream_state(&ex);
        }
    }

    // Spawn tasks for new/changed exchanges.
    for (ex, insts) in wanted {
        if guards.tasks.contains_key(&ex) {
            continue;
        }
        let inst_list: Vec<String> = insts.iter().cloned().collect();
        let now = ctx.now_ms();
        engine.set_stream_state(
            &ex,
            StreamState::new("connecting", inst_list.clone(), None, now),
        );

        let ctx_c = ctx.clone();
        let engine_c = engine.clone();
        let ex_c = ex.clone();
        let inst_list_c = inst_list.clone();
        let handle = tokio::spawn(async move {
            run_exchange_stream(ctx_c, engine_c, ex_c, inst_list_c).await;
        });
        guards.tasks.insert(ex, (insts, vec![handle]));
    }
}

async fn run_exchange_stream(ctx: Ctx, engine: Arc<Engine>, exchange: String, insts: Vec<String>) {
    let mut backoff = 1u64;
    loop {
        let Some(ad) = ctx.get_named::<dyn ExchangeAdapter>(&exchange) else {
            engine.set_stream_state(
                &exchange,
                StreamState::new(
                    "error",
                    insts.clone(),
                    Some(format!("exchange plugin for {exchange} is not running")),
                    ctx.now_ms(),
                ),
            );
            tokio::time::sleep(Duration::from_secs(backoff.min(15))).await;
            backoff = (backoff * 2).min(30);
            continue;
        };

        engine.set_stream_state(
            &exchange,
            StreamState::new("connecting", insts.clone(), None, ctx.now_ms()),
        );

        let started = Instant::now();
        let res = run_single_stream(ctx.clone(), engine.clone(), ad, &exchange, &insts).await;
        match res {
            Ok(()) => {
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = 1;
                }
            }
            Err(StreamOutcome::Unsupported) => {
                engine.set_stream_state(
                    &exchange,
                    StreamState::new("pass_only", insts, None, ctx.now_ms()),
                );
                return;
            }
            Err(StreamOutcome::Refused(msg)) if insts.len() > 1 => {
                tracing::warn!(
                    plugin = ID,
                    exchange = %exchange,
                    "batch mark_stream refused ({msg}); isolating per instrument"
                );
                run_isolated_streams(ctx, engine, &exchange, insts).await;
                return;
            }
            Err(StreamOutcome::Refused(msg)) | Err(StreamOutcome::Error(msg)) => {
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = 1;
                }
                engine.set_stream_state(
                    &exchange,
                    StreamState::new("error", insts.clone(), Some(msg.clone()), ctx.now_ms()),
                );
                tracing::warn!(
                    plugin = ID,
                    exchange = %exchange,
                    "mark_stream error: {msg}; reconnecting in {backoff}s"
                );
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(30);
    }
}

enum StreamOutcome {
    Unsupported,
    Refused(String),
    Error(String),
}

async fn run_single_stream(
    ctx: Ctx,
    engine: Arc<Engine>,
    ad: Arc<dyn ExchangeAdapter>,
    exchange: &str,
    insts: &[String],
) -> std::result::Result<(), StreamOutcome> {
    let (etx, mut erx) = mpsc::channel::<MarkPrice>(128);
    // Poll both futures together so cancelling a subscription also stops forwarding.
    let forward = async {
        let mut live = BTreeSet::new();
        while let Some(mp) = erx.recv().await {
            if !mp.mark.is_finite() || mp.mark <= 0.0 {
                continue;
            }
            let Ok(inst) = eval::canonical_inst(exchange, &mp.inst) else {
                continue;
            };
            if insts.binary_search(&inst).is_err() {
                continue;
            }
            let ts = ctx.now_ms();
            if live.insert(inst.clone()) {
                engine.set_instrument(exchange, &inst, "live", None, ts);
            }
            if engine
                .tick_tx
                .send(PriceTick {
                    exchange: exchange.into(),
                    inst,
                    mark: mp.mark,
                    ts,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    };
    let (r, ()) = tokio::join!(ad.mark_stream(insts.to_vec(), etx), forward);
    match r {
        Ok(()) => Ok(()),
        Err(e) => match e.downcast_ref::<AdapterError>() {
            Some(AdapterError::Unsupported(_)) => Err(StreamOutcome::Unsupported),
            Some(AdapterError::Refused(msg)) => Err(StreamOutcome::Refused(msg.clone())),
            _ => Err(StreamOutcome::Error(format!("{e:#}"))),
        },
    }
}

/// Keeps isolated per-instrument child tasks alive and aborts them all when dropped.
struct ChildHandles(Vec<JoinHandle<()>>);

impl Drop for ChildHandles {
    fn drop(&mut self) {
        for h in self.0.drain(..) {
            h.abort();
        }
    }
}

async fn run_isolated_streams(ctx: Ctx, engine: Arc<Engine>, exchange: &str, insts: Vec<String>) {
    let mut children = ChildHandles(Vec::new());
    for inst in insts {
        let ctx = ctx.clone();
        let engine = engine.clone();
        let ex = exchange.to_owned();
        children.0.push(tokio::spawn(async move {
            let mut backoff = 1;
            loop {
                let started = Instant::now();
                let result = match ctx.get_named::<dyn ExchangeAdapter>(&ex) {
                    Some(ad) => {
                        run_single_stream(
                            ctx.clone(),
                            engine.clone(),
                            ad,
                            &ex,
                            std::slice::from_ref(&inst),
                        )
                        .await
                    }
                    None => Err(StreamOutcome::Error("adapter unavailable".into())),
                };
                match result {
                    Err(StreamOutcome::Unsupported) => {
                        engine.set_instrument(&ex, &inst, "pass_only", None, ctx.now_ms());
                        return;
                    }
                    Err(StreamOutcome::Refused(msg) | StreamOutcome::Error(msg)) => {
                        engine.set_instrument(&ex, &inst, "error", Some(msg), ctx.now_ms())
                    }
                    Ok(()) => engine.set_instrument(&ex, &inst, "connecting", None, ctx.now_ms()),
                }
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = 1;
                }
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(30);
            }
        }));
    }
    for h in &mut children.0 {
        let _ = h.await;
    }
}
