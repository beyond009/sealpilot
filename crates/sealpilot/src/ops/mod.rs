//! Is the monitoring itself working? Three checks, from the inside out:
//!
//! - **Pipeline self-test** ([`selftest`]): the owner (or an opt-in weekly schedule) sends a synthetic closed
//!   trade, marked `test`, through the real path: `trade.closed@1` → rules engines → alert sink → notification
//!   channels, plus a preview of the daily report's lines. Nothing is stored, and no plugin but the official rules
//!   engines ever hears it (the kernel's `TEST_HEARS`).
//! - **Watchdog** ([`run`]): remembers when each account was last read in a completed monitor pass and whether
//!   its private streams are connected. No progress for 5 minutes while accounts exist, or a stream down for
//!   more than 10 minutes, is told to the owner once (and the recovery once), in the alert language. What was
//!   told is kept in `settings.watchdog_alerted`, so a restart never repeats it.
//! - **Heartbeat** ([`health`]): `GET /api/health`, public, `{"ok", "monitor_age_s", "version"}` only, for an
//!   outside checker (the repository's `heartbeat.yml` workflow) that notices when the process is gone.

pub mod selftest;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};

/// No account read in a completed pass for this long, while accounts exist: monitoring has stalled.
pub const STALL_MS: i64 = 5 * 60_000;
/// A private stream down for longer than this is told to the owner.
pub const STREAM_DOWN_MS: i64 = 10 * 60_000;
/// A stream that has stayed open this long (or delivered an event) counts as connected.
pub const STREAM_UP_AFTER: Duration = Duration::from_secs(20);
/// How often the watchdog looks.
const TICK: Duration = Duration::from_secs(30);
/// The weekly self-test's period.
pub const WEEK_MS: i64 = 7 * 86_400_000;

const ALERTED_KEY: &str = "watchdog_alerted";
const SELFTEST_KEY: &str = "selftest";

/// One private-stream connection of an account (an adapter may keep several).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link {
    up: bool,
    /// Since when it has been in that state (ms).
    since: i64,
}

#[derive(Debug, Clone, Copy, Default)]
struct AccState {
    /// First seen by the monitor (or the process start).
    first_seen: i64,
    /// Last read successfully in a completed pass.
    last_ok: Option<i64>,
}

#[derive(Debug, Default)]
struct Inner {
    last_pass: Option<i64>,
    has_accounts: bool,
    accounts: BTreeMap<i64, AccState>,
    links: HashMap<(i64, usize), Link>,
    last_selftest: Option<selftest::Report>,
}

/// What the monitor and its streams tell the watchdog.
pub struct Ops {
    started: i64,
    inner: std::sync::Mutex<Inner>,
    /// One self-test at a time.
    pub(crate) running: tokio::sync::Mutex<()>,
}

impl Default for Ops {
    fn default() -> Self {
        Ops {
            started: now_ms(),
            inner: Default::default(),
            running: Default::default(),
        }
    }
}

/// A stream's state as the status shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamState {
    Up,
    Down,
    /// No stream (the adapter keeps none, or its plugin is off).
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccountHealth {
    pub id: i64,
    pub last_ok_ms: Option<i64>,
    pub stream: StreamState,
    pub down_since_ms: Option<i64>,
}

/// The watchdog's view at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Health {
    /// `ok`, `stalled`, or `idle` (no account to watch).
    pub state: &'static str,
    pub last_pass_ms: Option<i64>,
    /// Seconds since the monitor last made progress: an account read in a completed pass (with no account, a
    /// completed pass), or since the start before the first.
    pub monitor_age_s: i64,
    pub accounts: Vec<AccountHealth>,
}

impl Health {
    pub fn stalled(&self) -> bool {
        self.state == "stalled"
    }
    /// Accounts whose stream has been down for longer than [`STREAM_DOWN_MS`].
    pub fn streams_down(&self, now: i64) -> BTreeSet<i64> {
        self.accounts
            .iter()
            .filter(|a| a.stream == StreamState::Down)
            .filter(|a| a.down_since_ms.is_some_and(|s| now - s > STREAM_DOWN_MS))
            .map(|a| a.id)
            .collect()
    }
}

fn lock(m: &std::sync::Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Ops {
    /// A monitor pass completed at `now` over `all` accounts; `ok` were read.
    pub fn pass_done(&self, now: i64, all: &[i64], ok: &[i64]) {
        let mut g = lock(&self.inner);
        g.last_pass = Some(now);
        g.has_accounts = !all.is_empty();
        g.accounts.retain(|id, _| all.contains(id));
        for id in all {
            let a = g.accounts.entry(*id).or_insert(AccState {
                first_seen: now,
                last_ok: None,
            });
            if ok.contains(id) {
                a.last_ok = Some(now);
            }
        }
        g.links.retain(|(id, _), _| all.contains(id));
    }

    /// Whether accounts exist, as the watchdog last counted them (the monitor may be the one that hangs).
    pub fn set_has_accounts(&self, yes: bool) {
        lock(&self.inner).has_accounts = yes;
    }

    /// A stream task starts connecting: down until it proves itself.
    pub fn stream_connecting(&self, account: i64, index: usize, now: i64) {
        let mut g = lock(&self.inner);
        g.links.entry((account, index)).or_insert(Link {
            up: false,
            since: now,
        });
    }

    pub fn stream_up(&self, account: i64, index: usize, now: i64) {
        let mut g = lock(&self.inner);
        let l = g.links.entry((account, index)).or_insert(Link {
            up: true,
            since: now,
        });
        if !l.up {
            *l = Link {
                up: true,
                since: now,
            };
        }
    }

    pub fn stream_down(&self, account: i64, index: usize, now: i64) {
        let mut g = lock(&self.inner);
        let l = g.links.entry((account, index)).or_insert(Link {
            up: false,
            since: now,
        });
        if l.up {
            *l = Link {
                up: false,
                since: now,
            };
        }
    }

    /// Forget the streams of accounts that have none any more (removed, or the exchange plugin is off).
    pub fn keep_streams(&self, accounts: &[i64]) {
        lock(&self.inner)
            .links
            .retain(|(id, _), _| accounts.contains(id));
    }

    pub fn health(&self, now: i64) -> Health {
        let g = lock(&self.inner);
        let progress = if g.accounts.is_empty() {
            g.last_pass.unwrap_or(self.started)
        } else {
            g.accounts
                .values()
                .map(|a| a.last_ok.unwrap_or(a.first_seen))
                .max()
                .unwrap_or(self.started)
        };
        let age_ms = (now - progress).max(0);
        let state = if !g.has_accounts {
            "idle"
        } else if age_ms > STALL_MS {
            "stalled"
        } else {
            "ok"
        };
        let mut ids: BTreeSet<i64> = g.accounts.keys().copied().collect();
        ids.extend(g.links.keys().map(|(id, _)| *id));
        let accounts = ids
            .into_iter()
            .map(|id| {
                let links: Vec<&Link> = g
                    .links
                    .iter()
                    .filter(|((a, _), _)| *a == id)
                    .map(|(_, l)| l)
                    .collect();
                let down = links.iter().filter(|l| !l.up).map(|l| l.since).min();
                AccountHealth {
                    id,
                    last_ok_ms: g.accounts.get(&id).and_then(|a| a.last_ok),
                    stream: if links.is_empty() {
                        StreamState::None
                    } else if down.is_some() {
                        StreamState::Down
                    } else {
                        StreamState::Up
                    },
                    down_since_ms: down,
                }
            })
            .collect();
        Health {
            state,
            last_pass_ms: g.last_pass,
            monitor_age_s: age_ms / 1000,
            accounts,
        }
    }

    pub(crate) fn set_last_selftest(&self, r: selftest::Report) {
        lock(&self.inner).last_selftest = Some(r);
    }

    pub(crate) fn last_selftest(&self) -> Option<selftest::Report> {
        lock(&self.inner).last_selftest.clone()
    }
}

/// What the watchdog has told the owner, kept across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Alerted {
    pub stalled: bool,
    /// Accounts whose stream outage was told.
    pub streams: BTreeSet<i64>,
}

/// One message the watchdog sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Stalled { minutes: i64 },
    Recovered,
    StreamDown { account: i64, minutes: i64 },
    StreamUp { account: i64 },
}

/// What changed since the last look: the notices to send and the new record. An unchanged state sends nothing.
/// Accounts that went away, or every account going away, are forgotten without a message.
pub fn transitions(prev: &Alerted, h: &Health, now: i64) -> (Vec<Notice>, Alerted) {
    let mut out = Vec::new();
    let mut next = prev.clone();
    match (prev.stalled, h.stalled()) {
        (false, true) => {
            out.push(Notice::Stalled {
                minutes: h.monitor_age_s / 60,
            });
            next.stalled = true;
        }
        (true, false) => {
            if h.state == "ok" {
                out.push(Notice::Recovered);
            }
            next.stalled = false;
        }
        _ => {}
    }
    let known: BTreeSet<i64> = h.accounts.iter().map(|a| a.id).collect();
    let down = h.streams_down(now);
    for id in &down {
        if !prev.streams.contains(id) {
            let since = h
                .accounts
                .iter()
                .find(|a| a.id == *id)
                .and_then(|a| a.down_since_ms)
                .unwrap_or(now);
            out.push(Notice::StreamDown {
                account: *id,
                minutes: (now - since) / 60_000,
            });
        }
    }
    let mut keep = down.clone();
    for id in &prev.streams {
        if down.contains(id) || !known.contains(id) {
            // Still down, or the account went away (forgotten without a message).
            continue;
        }
        match h.accounts.iter().find(|a| a.id == *id).map(|a| a.stream) {
            Some(StreamState::Up) => out.push(Notice::StreamUp { account: *id }),
            // No stream yet (just restarted, or the plugin is off): keep what was told until one connects.
            Some(StreamState::None) => {
                keep.insert(*id);
            }
            // Down again, but not for long enough yet: the outage was told and goes on.
            _ => {
                keep.insert(*id);
            }
        }
    }
    next.streams = keep;
    (out, next)
}

/// A notice as text in the alert language.
pub fn notice_text(n: &Notice, lang: &str, labels: &BTreeMap<i64, String>) -> String {
    let zh = lang == "zh";
    let label = |id: &i64| labels.get(id).cloned().unwrap_or_else(|| format!("#{id}"));
    match n {
        Notice::Stalled { minutes } => {
            if zh {
                format!("⚠️ SealPilot 监控已停滞：{minutes} 分钟没有完成检查，提醒可能发不出去。请检查服务器与网络。")
            } else {
                format!("⚠️ SealPilot monitoring stalled: no check has completed for {minutes} min, so alerts may not go out. Check the server and its network.")
            }
        }
        Notice::Recovered => {
            if zh {
                "✅ SealPilot 监控已恢复：检查重新正常运行。".into()
            } else {
                "✅ SealPilot monitoring recovered: checks are running again.".into()
            }
        }
        Notice::StreamDown { account, minutes } => {
            let name = label(account);
            if zh {
                format!("⚠️ {name}：交易所实时推送（WebSocket）已断开 {minutes} 分钟。持仓仍每分钟检查一次，但成交和强平预警可能延迟。")
            } else {
                format!("⚠️ {name}: the exchange stream (WebSocket) has been down for {minutes} min. Positions are still checked every minute, but fills and liquidation warnings may arrive late.")
            }
        }
        Notice::StreamUp { account } => {
            let name = label(account);
            if zh {
                format!("✅ {name}：交易所实时推送已恢复。")
            } else {
                format!("✅ {name}: the exchange stream is connected again.")
            }
        }
    }
}

async fn setting<T: serde::de::DeserializeOwned + Default>(s: &AppState, key: &str) -> T {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten();
    v.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

async fn set_setting<T: Serialize>(s: &AppState, key: &str, v: &T) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(serde_json::to_string(v).unwrap_or_default())
        .execute(&s.db)
        .await
        .map(|_| ())
}

/// The owner's alert language (the kernel's Locale, i.e. the Rules page's choice).
pub(crate) async fn alert_lang(s: &AppState) -> String {
    if let Some(l) = s.kernel.service::<dyn sealpilot_kernel::Locale>() {
        return l.lang().await;
    }
    crate::api::load_rules(s)
        .await
        .map(|r| r.alert_lang)
        .unwrap_or_else(|_| "en".into())
}

/// One look: count the accounts, compare with what was told, tell what changed. Returns the notices sent.
pub async fn tick(s: &Arc<AppState>, now: i64) -> Vec<Notice> {
    let labels: BTreeMap<i64, String> =
        match sqlx::query_as::<_, (i64, String)>("SELECT id, label FROM accounts")
            .fetch_all(&s.db)
            .await
        {
            Ok(v) => v.into_iter().collect(),
            Err(e) => {
                tracing::warn!("watchdog cannot read accounts: {e}");
                return Vec::new();
            }
        };
    s.ops.set_has_accounts(!labels.is_empty());
    let h = s.ops.health(now);
    let prev: Alerted = setting(s, ALERTED_KEY).await;
    let (notices, next) = transitions(&prev, &h, now);
    if next != prev {
        // Recorded first: a failed send is not retried every tick, and a restart does not repeat it.
        if let Err(e) = set_setting(s, ALERTED_KEY, &next).await {
            tracing::warn!("watchdog state not saved: {e}");
            return Vec::new();
        }
    }
    if !notices.is_empty() {
        let lang = alert_lang(s).await;
        for n in &notices {
            let text = notice_text(n, &lang, &labels);
            tracing::warn!("watchdog: {n:?}");
            crate::alert_sink::deliver(s, "SealPilot", &text).await;
        }
    }
    notices
}

/// The self-test's schedule and its last weekly run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SelftestSettings {
    /// Run the self-test once a week (off unless the owner turns it on).
    pub weekly: bool,
    /// When the weekly schedule last ran (or was turned on): the next run is a week later.
    pub last_ms: Option<i64>,
}

impl SelftestSettings {
    pub fn next_ms(&self) -> Option<i64> {
        self.weekly.then(|| self.last_ms.unwrap_or(0) + WEEK_MS)
    }
}

/// Runs the weekly self-test when it is due.
pub async fn maybe_weekly(s: &Arc<AppState>, now: i64) -> Option<selftest::Report> {
    let mut st: SelftestSettings = setting(s, SELFTEST_KEY).await;
    if !st.next_ms().is_some_and(|n| now >= n) {
        return None;
    }
    st.last_ms = Some(now);
    if let Err(e) = set_setting(s, SELFTEST_KEY, &st).await {
        tracing::warn!("self-test schedule not saved: {e}");
        return None;
    }
    let r = selftest::run(s, selftest::Trigger::Weekly).await;
    if let Some(r) = &r {
        tracing::info!("weekly self-test: ok={} in {} ms", r.ok, r.total_ms);
    }
    r
}

/// The watchdog: every 30 s, independent of the monitor's loop (so a stuck pass is noticed).
pub async fn run(s: Arc<AppState>) {
    loop {
        tokio::time::sleep(TICK).await;
        let now = now_ms();
        tick(&s, now).await;
        maybe_weekly(&s, now).await;
    }
}

// ---------- HTTP ----------

/// GET /api/health: public, for an outside heartbeat. Only whether monitoring is fine and how long ago it last
/// made progress (and the version): no accounts, no counts.
pub async fn health(State(s): State<Arc<AppState>>) -> Json<Value> {
    let h = s.ops.health(now_ms());
    Json(json!({
        "ok": !h.stalled(),
        "monitor_age_s": h.monitor_age_s,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// GET /api/ops/status: the watchdog's view and the self-test's schedule, for the sidebar pill and the
/// self-test card.
pub async fn status(_: Authed, State(s): State<Arc<AppState>>) -> Json<Value> {
    let now = now_ms();
    let h = s.ops.health(now);
    let st: SelftestSettings = setting(&s, SELFTEST_KEY).await;
    let alerted: Alerted = setting(&s, ALERTED_KEY).await;
    Json(json!({
        "now_ms": now,
        "monitor": h,
        "streams_down": h.streams_down(now),
        "alerted": alerted,
        "selftest": {
            "weekly": st.weekly,
            "next_ms": st.next_ms(),
            "last": s.ops.last_selftest(),
        },
    }))
}

#[derive(Debug, Deserialize)]
pub struct SelftestPut {
    pub weekly: bool,
}

/// PUT /api/ops/selftest: turn the weekly self-test on or off. The first run is a week after it is turned on.
pub async fn put_selftest(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Json(b): Json<SelftestPut>,
) -> Result<Json<Value>, ApiError> {
    let mut st: SelftestSettings = setting(&s, SELFTEST_KEY).await;
    if b.weekly && !st.weekly {
        st.last_ms = Some(now_ms());
    }
    st.weekly = b.weekly;
    set_setting(&s, SELFTEST_KEY, &st).await?;
    Ok(Json(json!({"weekly": st.weekly, "next_ms": st.next_ms()})))
}

/// POST /api/ops/selftest: run the self-test now and return its report. Nothing is stored.
pub async fn run_selftest(
    _: Authed,
    State(s): State<Arc<AppState>>,
) -> Result<Json<selftest::Report>, ApiError> {
    selftest::run(&s, selftest::Trigger::Manual)
        .await
        .map(Json)
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::CONFLICT,
                "a self-test is already running",
            )
        })
}

#[cfg(test)]
mod tests;
