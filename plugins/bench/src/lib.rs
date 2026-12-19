//! `sealpilot.bench`: each closed trade against random entries near it.
//!
//! - What gets compared: trades other plugins ask for through the `bench` service ([`TradeBench::want`], the
//!   trial asks for its counted trades), every trade that closes while the plugin is on (`trade.closed@1`, when
//!   `on_close` is set), and trades the owner asks for on the trades page (rpc `request`).
//! - How: [`sealpilot_core::bench`] (20 random entries within 3 days, same direction, same hold, a fixed seed per
//!   trade) over public OKX perpetual candles read through the kernel's egress (`net:www.okx.com`, no key). A
//!   trade is worked out once the candles for 3 days after it exist.
//! - Storage: the app's `trade_benchmarks` and `candle_cache`, adopted in place; the queue is the plugin's own
//!   table. Candles are kept only while a trade still waits for them.
//! - UI: `trade.panel` (one trade against its random entries) and `trial.section` (the trial's summary line).
//!
//! The arithmetic lives in [`calc`] as pure functions, so it can be checked against frozen fixtures.

pub mod calc;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use schemars::JsonSchema;
use sealpilot_core::Trip;
use sealpilot_kernel::events::TradeClosed;
use sealpilot_kernel::{
    BenchResult, BoxFuture, Ctx, KernelError, Manifest, Migration, Plugin, Result, TradeBench,
    TradeQuery,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const ID: &str = "sealpilot.bench";
/// OKX's public REST host.
pub const OKX: &str = "https://www.okx.com";
/// A queued trade that never shows up in the history is dropped after this long.
const QUEUE_TTL_MS: i64 = 14 * 86_400_000;

/// Settings shown on the plugin page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "Random-entry benchmark")]
pub struct Config {
    /// Compare every trade that closes, not only the ones a trial or the owner asks for.
    #[schemars(title = "Compare every closed trade")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "每笔平仓都对照", "description": "不只是验证期里的交易和手动要求的交易。"},
        "en": {"title": "Compare every closed trade", "description": "Not only the trial's trades and the ones asked for."}
    }))]
    pub on_close: bool,
    /// Minutes between passes.
    #[schemars(range(min = 1, max = 120), title = "Minutes between passes")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "每隔几分钟处理一次", "description": "每次最多处理下面的笔数，OKX K 线读得很慢。"},
        "en": {"title": "Minutes between passes", "description": "Each pass works out at most the number below; candles are read slowly."}
    }))]
    pub every_min: u32,
    /// Trades worked out per pass.
    #[schemars(range(min = 1, max = 100), title = "Trades per pass")]
    #[schemars(extend("x-i18n" = {
        "zh": {"title": "每次处理的笔数"},
        "en": {"title": "Trades per pass"}
    }))]
    pub per_pass: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            on_close: true,
            every_min: 5,
            per_pass: 15,
        }
    }
}

pub struct BenchPlugin;

sealpilot_kernel::builtin!(|| Box::new(BenchPlugin));

/// Makes sure this crate is linked, so its `BUILTIN` entry exists. Call once at start-up.
pub fn link() -> usize {
    let ctor: fn() -> Box<dyn Plugin> = plugin;
    std::hint::black_box(ctor);
    1
}

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(BenchPlugin)
}

fn migrations(prefix: &str) -> Vec<Migration> {
    vec![Migration::new(
        1,
        "queue",
        format!(
            "CREATE TABLE {prefix}queue (id INTEGER PRIMARY KEY, account INTEGER NOT NULL, key TEXT NOT NULL, \
             inst TEXT, dir TEXT, opened_ms INTEGER, added_at INTEGER NOT NULL);\n\
             CREATE UNIQUE INDEX {prefix}queue_key ON {prefix}queue (account, key);"
        ),
    )]
}

impl Plugin for BenchPlugin {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn config_schema(&self) -> Option<Value> {
        serde_json::to_value(schemars::schema_for!(Config)).ok()
    }

    fn apply<'a>(&'a self, ctx: Ctx, config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let cfg: Config = if config.as_object().is_none_or(|o| o.is_empty()) {
                Config::default()
            } else {
                serde_json::from_value(config)?
            };
            ctx.db().migrate(&migrations(ctx.db().prefix())).await?;
            let svc: Arc<dyn TradeBench> = Arc::new(Service { ctx: ctx.clone() });
            ctx.provide::<dyn TradeBench>("default", svc)?;
            if cfg.on_close {
                ctx.on::<TradeClosed>(|ctx, ev| {
                    Box::pin(async move {
                        if let Err(e) = queue_closed(&ctx, &ev).await {
                            tracing::warn!(plugin = ID, "queueing a closed trade: {e:#}");
                        }
                    })
                })?;
            }
            let per_pass = cfg.per_pass as usize;
            ctx.every(
                Duration::from_secs(cfg.every_min.max(1) as u64 * 60),
                move |ctx| {
                    Box::pin(async move {
                        if let Err(e) = pass(&ctx, ctx.now_ms(), per_pass).await {
                            tracing::warn!(plugin = ID, "benchmark pass: {e:#}");
                        }
                    })
                },
            );
            ctx.rpc("trade", |ctx: Ctx, args| async move {
                trade_view(&ctx, &args).await
            })?;
            ctx.rpc("request", |ctx: Ctx, args| async move {
                let (account, key) = trade_arg(&args)?;
                enqueue(&ctx, account, &key, None).await?;
                trade_view(&ctx, &args).await
            })?;
            ctx.rpc("status", |ctx: Ctx, _| async move { status(&ctx).await })?;
            // "Compare now": one pass at once, as the background job would run it.
            ctx.rpc("pass", move |ctx: Ctx, _| async move {
                let worked = pass(&ctx, ctx.now_ms(), per_pass).await?;
                Ok(json!({ "worked": worked }))
            })?;
            Ok(())
        })
    }
}

struct Service {
    ctx: Ctx,
}

#[async_trait]
impl TradeBench for Service {
    async fn results(&self, keys: &[(i64, String)]) -> Result<Vec<BenchResult>> {
        let all = load(&self.ctx).await?;
        Ok(if keys.is_empty() {
            all
        } else {
            all.into_iter()
                .filter(|r| keys.iter().any(|(a, k)| *a == r.account && *k == r.key))
                .collect()
        })
    }

    async fn want(&self, keys: &[(i64, String)]) -> Result<()> {
        let done = load(&self.ctx).await?;
        for (a, k) in keys {
            if !done.iter().any(|r| r.account == *a && r.key == *k) {
                enqueue(&self.ctx, *a, k, None).await?;
            }
        }
        Ok(())
    }
}

/// Where a closed position was, for matching it to the synced trip later.
struct Hint {
    inst: String,
    dir: String,
    opened_ms: i64,
}

async fn enqueue(ctx: &Ctx, account: i64, key: &str, hint: Option<Hint>) -> Result<()> {
    let p = ctx.db().prefix().to_string();
    let (inst, dir, opened) = match hint {
        Some(h) => (json!(h.inst), json!(h.dir), json!(h.opened_ms)),
        None => (Value::Null, Value::Null, Value::Null),
    };
    ctx.db()
        .execute(
            &format!("INSERT OR IGNORE INTO {p}queue (account, key, inst, dir, opened_ms, added_at) VALUES (?, ?, ?, ?, ?, ?)"),
            &[json!(account), json!(key), inst, dir, opened, json!(ctx.now_ms())],
        )
        .await?;
    Ok(())
}

async fn queue_closed(ctx: &Ctx, ev: &TradeClosed) -> Result<()> {
    match &ev.history_key {
        Some(k) => enqueue(ctx, ev.account, k, None).await,
        None => {
            let dir = serde_json::to_value(ev.trip.dir)?
                .as_str()
                .unwrap_or("long")
                .to_string();
            enqueue(
                ctx,
                ev.account,
                &ev.key,
                Some(Hint {
                    inst: ev.trip.inst.clone(),
                    dir,
                    opened_ms: ev.trip.opened_ms,
                }),
            )
            .await
        }
    }
}

/// Every stored result.
async fn load(ctx: &Ctx) -> Result<Vec<BenchResult>> {
    let rows = ctx
        .db()
        .fetch_all(
            "SELECT account_id, trip_key, control, bar_ms, note, computed_at FROM trade_benchmarks",
            &[],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| BenchResult {
            account: r["account_id"].as_i64().unwrap_or(0),
            key: r["trip_key"].as_str().unwrap_or("").to_string(),
            control: r["control"].as_f64(),
            bar_ms: r["bar_ms"].as_i64().unwrap_or(0),
            note: r["note"].as_str().unwrap_or("").to_string(),
            computed_at: r["computed_at"].as_i64().unwrap_or(0),
        })
        .collect())
}

async fn store(ctx: &Ctx, account: i64, key: &str, r: &calc::Outcome, now: i64) -> Result<()> {
    ctx.db()
        .execute(
            "INSERT OR REPLACE INTO trade_benchmarks (account_id, trip_key, control, bar_ms, note, computed_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[json!(account), json!(key), json!(r.control), json!(r.bar_ms), json!(r.note), json!(now)],
        )
        .await?;
    Ok(())
}

struct Queued {
    id: i64,
    account: i64,
    key: String,
    inst: Option<String>,
    dir: Option<String>,
    opened_ms: Option<i64>,
    added_at: i64,
}

async fn queued(ctx: &Ctx) -> Result<Vec<Queued>> {
    let p = ctx.db().prefix().to_string();
    let rows = ctx
        .db()
        .fetch_all(
            &format!(
                "SELECT id, account, key, inst, dir, opened_ms, added_at FROM {p}queue ORDER BY id"
            ),
            &[],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| Queued {
            id: r["id"].as_i64().unwrap_or(0),
            account: r["account"].as_i64().unwrap_or(0),
            key: r["key"].as_str().unwrap_or("").to_string(),
            inst: r["inst"].as_str().map(str::to_string),
            dir: r["dir"].as_str().map(str::to_string),
            opened_ms: r["opened_ms"].as_i64(),
            added_at: r["added_at"].as_i64().unwrap_or(0),
        })
        .collect())
}

async fn unqueue(ctx: &Ctx, id: i64) -> Result<()> {
    let p = ctx.db().prefix().to_string();
    ctx.db()
        .execute(&format!("DELETE FROM {p}queue WHERE id = ?"), &[json!(id)])
        .await?;
    Ok(())
}

/// Closed trips of these accounts that closed at or after `from_ms`, as the core type.
async fn trips(ctx: &Ctx, from_ms: Option<i64>) -> Result<Vec<(i64, Trip)>> {
    let rows = ctx
        .trades()
        .trips_json(TradeQuery {
            from_ms,
            ..Default::default()
        })
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(a, v)| serde_json::from_value::<Trip>(v).ok().map(|t| (a, t)))
        .collect())
}

/// Finds a queued trade in the history: its own key, or a trip of the same position.
fn resolve<'a>(q: &Queued, trips: &'a [(i64, Trip)]) -> Option<&'a Trip> {
    trips
        .iter()
        .filter(|(a, _)| *a == q.account)
        .map(|(_, t)| t)
        .find(|t| t.key == q.key)
        .or_else(|| {
            let (inst, dir, opened) = (q.inst.as_deref()?, q.dir.as_deref()?, q.opened_ms?);
            calc::match_position(
                trips
                    .iter()
                    .filter(|(a, _)| *a == q.account)
                    .map(|(_, t)| t),
                inst,
                dir,
                opened,
            )
        })
}

/// Reads the candles of `[start, end)`: from the cache when it holds the window, else from OKX (and kept).
async fn candles(
    ctx: &Ctx,
    inst: &str,
    bar: i64,
    start: i64,
    end: i64,
) -> std::result::Result<Vec<[f64; 6]>, calc::FetchError> {
    let cached = ctx
        .db()
        .fetch_all(
            "SELECT ts, open, high, low, close FROM candle_cache WHERE inst = ? AND bar_ms = ? AND ts >= ? AND ts < ? ORDER BY ts",
            &[json!(inst), json!(bar), json!(start), json!(end)],
        )
        .await
        .unwrap_or_default();
    if calc::cache_covers(cached.len(), bar, start, end) {
        return Ok(cached
            .iter()
            .map(|r| {
                let f = |k: &str| r[k].as_f64().unwrap_or(f64::NAN);
                [f("ts"), f("open"), f("high"), f("low"), f("close"), 0.0]
            })
            .collect());
    }
    let http = ctx.http();
    let rows = calc::fetch_range(inst, bar, start, end, |url| {
        let http = http.clone();
        async move {
            let r = http.get(&url).await.map_err(|e| format!("{e:#}"))?;
            if r.status != 200 {
                return Err(format!("HTTP {}", r.status));
            }
            r.json::<Value>().map_err(|e| format!("{e:#}"))
        }
    })
    .await?;
    for r in &rows {
        let _ = ctx
            .db()
            .execute(
                "INSERT OR IGNORE INTO candle_cache (inst, bar_ms, ts, open, high, low, close) VALUES (?, ?, ?, ?, ?, ?, ?)",
                &[json!(inst), json!(bar), json!(r[0] as i64), json!(r[1]), json!(r[2]), json!(r[3]), json!(r[4])],
            )
            .await;
    }
    Ok(rows)
}

/// One pass: work out up to `per_pass` queued trades that are ready, then drop candles nobody waits for.
pub async fn pass(ctx: &Ctx, now: i64, per_pass: usize) -> Result<usize> {
    let q = queued(ctx).await?;
    if q.is_empty() {
        ctx.db().execute("DELETE FROM candle_cache", &[]).await?;
        return Ok(0);
    }
    // Trades asked for by key can be of any age: read them all. Positions the monitor saw close are recent, so
    // when only those wait, read from a little before the oldest one.
    let from = if q.iter().any(|x| x.opened_ms.is_none()) {
        None
    } else {
        q.iter().filter_map(|x| x.opened_ms).min()
    };
    let all = trips(ctx, from).await?;
    let done = load(ctx).await?;
    let mut worked = 0;
    let mut waiting: Vec<i64> = Vec::new();
    for item in &q {
        let Some(t) = resolve(item, &all) else {
            if now - item.added_at > QUEUE_TTL_MS {
                unqueue(ctx, item.id).await?;
            }
            continue;
        };
        if done
            .iter()
            .any(|r| r.account == item.account && r.key == t.key)
        {
            unqueue(ctx, item.id).await?;
            continue;
        }
        if !calc::ready(t, now) || worked >= per_pass {
            waiting.push(t.opened_ms);
            continue;
        }
        let bar = sealpilot_core::bench::bar_for(t);
        let (start, end) = sealpilot_core::bench::window(t, now);
        let inst = calc::okx_inst(t);
        match candles(ctx, &inst, bar, start, end).await {
            Ok(rows) => {
                let out = calc::work_out(item.account, t, &rows, bar);
                store(ctx, item.account, &t.key, &out, now).await?;
                unqueue(ctx, item.id).await?;
                worked += 1;
            }
            Err(calc::FetchError::NoMarket) => {
                let out = calc::Outcome {
                    control: None,
                    bar_ms: bar,
                    note: format!("no OKX market {inst}"),
                };
                store(ctx, item.account, &t.key, &out, now).await?;
                unqueue(ctx, item.id).await?;
                worked += 1;
            }
            // Network trouble: try again next pass.
            Err(calc::FetchError::Other(e)) => {
                tracing::warn!(plugin = ID, "candles for {inst}: {e}");
                waiting.push(t.opened_ms);
            }
        }
    }
    let oldest = waiting
        .iter()
        .map(|o| o - sealpilot_core::bench::SPREAD_MS - 900_000)
        .min()
        .unwrap_or(now);
    ctx.db()
        .execute("DELETE FROM candle_cache WHERE ts < ?", &[json!(oldest)])
        .await?;
    Ok(worked)
}

fn trade_arg(args: &Value) -> Result<(i64, String)> {
    let account = args.get("account").and_then(Value::as_i64);
    let key = args.get("key").and_then(Value::as_str);
    match (account, key) {
        (Some(a), Some(k)) if !k.is_empty() && k.len() <= 200 => Ok((a, k.to_string())),
        _ => Err(KernelError::InvalidConfig(vec!["need account and key".into()]).into()),
    }
}

/// One trade against its random entries, for the trade panel.
async fn trade_view(ctx: &Ctx, args: &Value) -> Result<Value> {
    let (account, key) = trade_arg(args)?;
    let result = load(ctx)
        .await?
        .into_iter()
        .find(|r| r.account == account && r.key == key);
    let trip = trips(ctx, None)
        .await?
        .into_iter()
        .find(|(a, t)| *a == account && t.key == key)
        .map(|(_, t)| t);
    let queued = queued(ctx)
        .await?
        .iter()
        .any(|q| q.account == account && q.key == key);
    Ok(calc::view(
        trip.as_ref(),
        result.as_ref(),
        queued,
        ctx.now_ms(),
    ))
}

async fn status(ctx: &Ctx) -> Result<Value> {
    let done = load(ctx).await?;
    let q = queued(ctx).await?;
    Ok(json!({
        "compared": done.iter().filter(|r| r.control.is_some()).count(),
        "no_prices": done.iter().filter(|r| r.control.is_none()).count(),
        "queued": q.len(),
    }))
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
