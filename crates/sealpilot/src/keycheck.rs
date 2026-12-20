//! Re-checks every stored key's permissions: on start (once the kernel has settled) and every 24 h with jitter,
//! and on demand from an account card. The check is the exchange adapter's `check_key`, the same one run when the
//! account was added.
//!
//! - The key can trade or withdraw (`read_only == false`): the account becomes `unsafe`. SealPilot keeps only
//!   reading with it (its clients have no order or withdrawal endpoint) and the owner is alerted to replace it.
//! - The exchange rejects the key (revoked, deleted, wrong signature): `invalid`, alerted once.
//! - No answer (network, rate limit, server error, location block): not a failure. The state is kept, the kind
//!   of error is noted, the periodic run retries with backoff, and nobody is alerted.
//!
//! An alert goes out only when the state changes to `unsafe` or `invalid` (`key_alerted` remembers the last one
//! sent), so an unchanged state never alerts twice. Checks run one at a time, spaced out, so the exchanges'
//! rate limits are respected. Nothing here logs or stores key material: errors are kept as their kind, and the
//! problems are codes plus the exchange's own words about permissions.
//!
//! `key_problems` holds a JSON array of problems: objects with a code ([`KeyIssue`]) since codes were added,
//! plain English strings before. Both are read; a plain string is shown as is.

use crate::{now_ms, AppState};
use sealpilot_kernel::exchange::{AdapterError, ExchangeAccount, KeyCheck, KeyIssue};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Between two periodic runs.
const PERIOD: Duration = Duration::from_secs(24 * 3600);
/// Plus or minus this much, so many instances do not hit an exchange at the same moment.
const JITTER: Duration = Duration::from_secs(3600);
/// After the kernel settles on start, before the first run (the monitor's first pass goes first).
const START_DELAY: Duration = Duration::from_secs(60);
/// Waits before retrying the accounts whose check got no answer.
pub const BACKOFF: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
    Duration::from_secs(1800),
];
/// Default spacing between two checks.
const GAP: Duration = Duration::from_secs(3);
/// A check that takes longer than this got no answer.
const TIMEOUT: Duration = Duration::from_secs(60);

/// One check at a time, at least `gap` apart.
pub struct Checker {
    lock: tokio::sync::Mutex<Option<Instant>>,
    gap_ms: AtomicU64,
}

impl Default for Checker {
    fn default() -> Self {
        Self {
            lock: tokio::sync::Mutex::new(None),
            gap_ms: AtomicU64::new(GAP.as_millis() as u64),
        }
    }
}

impl Checker {
    /// Changes the spacing (tests).
    #[cfg(test)]
    pub fn set_gap(&self, gap: Duration) {
        self.gap_ms.store(gap.as_millis() as u64, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyState {
    Ok,
    Unsafe,
    Invalid,
}

impl KeyState {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyState::Ok => "ok",
            KeyState::Unsafe => "unsafe",
            KeyState::Invalid => "invalid",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "unsafe" => KeyState::Unsafe,
            "invalid" => KeyState::Invalid,
            _ => KeyState::Ok,
        }
    }
}

/// What one check found.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum Outcome {
    /// The exchange answered.
    Checked {
        state: KeyState,
        /// In English, for older clients.
        problems: Vec<String>,
        /// The same with their codes.
        issues: Vec<KeyIssue>,
    },
    /// No answer; retry later. `error` is a kind (`network`, `rate_limited`, …), never a message.
    Unreachable { error: String },
    /// Not checked (the exchange's plugin is off, or the account is gone).
    Skipped { reason: String },
}

/// Refusals that say nothing about the key: rate limits, server trouble, clock skew.
fn transient_refusal(m: &str) -> Option<&'static str> {
    let m = m.to_ascii_lowercase();
    const RATE: [&str; 8] = [
        "429",
        "418",
        "too many",
        "too_many",
        "rate limit",
        "50011", // OKX: rate limit
        "10006", // Bybit: rate limit
        "-1003", // Binance: too many requests
    ];
    const SERVER: [&str; 6] = [
        "http 5",
        "system busy",
        "server_error",
        "service unavailable",
        "50013", // OKX: system busy
        "10016", // Bybit: server error
    ];
    const CLOCK: [&str; 5] = [
        "timestamp",
        "recvwindow",
        "-1021", // Binance: timestamp outside recvWindow
        "50102", // OKX: timestamp expired
        "10002", // Bybit: request time exceeds the window
    ];
    if RATE.iter().any(|p| m.contains(p)) {
        Some("rate_limited")
    } else if SERVER.iter().any(|p| m.contains(p)) {
        Some("server_error")
    } else if CLOCK.iter().any(|p| m.contains(p)) {
        Some("clock")
    } else {
        None
    }
}

/// An adapter's problems with their codes; an adapter that gave only text gets them as plain problems.
pub fn issues_of(c: &KeyCheck) -> Vec<KeyIssue> {
    if c.issues.is_empty() {
        c.problems.iter().map(KeyIssue::plain).collect()
    } else {
        c.issues.clone()
    }
}

fn checked(state: KeyState, issues: Vec<KeyIssue>) -> Outcome {
    Outcome::Checked {
        state,
        problems: issues.iter().map(|i| i.text.clone()).collect(),
        issues,
    }
}

/// The exchange rejected the key: its answer is the detail.
fn rejected(m: &str) -> KeyIssue {
    let m = short(m);
    KeyIssue {
        code: "rejected".into(),
        venue: String::new(),
        text: sealpilot_exchange::keyproblem::render("en", "", "rejected", Some(&m))
            .unwrap_or_else(|| m.clone()),
        detail: Some(m),
    }
}

/// Sorts an adapter's answer into the three states, or no answer.
pub fn classify(r: anyhow::Result<KeyCheck>) -> Outcome {
    match r {
        Ok(c) if c.read_only => checked(KeyState::Ok, Vec::new()),
        Ok(c) => checked(KeyState::Unsafe, issues_of(&c)),
        Err(e) => match e.downcast_ref::<AdapterError>() {
            Some(AdapterError::Refused(m)) => match transient_refusal(m) {
                Some(kind) => Outcome::Unreachable { error: kind.into() },
                None => checked(KeyState::Invalid, vec![rejected(m)]),
            },
            Some(AdapterError::Network(_)) => Outcome::Unreachable {
                error: "network".into(),
            },
            Some(AdapterError::Restricted) => Outcome::Unreachable {
                error: "restricted".into(),
            },
            Some(AdapterError::Missing(_)) | Some(AdapterError::Unsupported(_)) => {
                Outcome::Unreachable {
                    error: "unexpected_answer".into(),
                }
            }
            // The vault could not load the key, or another kernel error: not the exchange's verdict.
            None => Outcome::Unreachable {
                error: "internal".into(),
            },
        },
    }
}

fn short(m: &str) -> String {
    m.chars().take(160).collect()
}

/// id, exchange, label, account_kind, key_state, key_alerted
type Row = (i64, String, String, String, String, Option<String>);

async fn row(state: &AppState, id: i64) -> sqlx::Result<Option<Row>> {
    sqlx::query_as("SELECT id, exchange, label, account_kind, key_state, key_alerted FROM accounts WHERE id = ? AND account_kind NOT IN ('pending', 'manual')")
        .bind(id)
        .fetch_optional(&state.db)
        .await
}

/// Checks one account now (waiting for any check in progress, and for the spacing), stores the result and
/// alerts on a change to `unsafe` or `invalid`.
pub async fn check_now(state: &Arc<AppState>, id: i64) -> anyhow::Result<Outcome> {
    let mut last = state.keycheck.lock.lock().await;
    let gap = Duration::from_millis(state.keycheck.gap_ms.load(Ordering::Relaxed));
    if let Some(at) = *last {
        let since = at.elapsed();
        if since < gap {
            tokio::time::sleep(gap - since).await;
        }
    }
    let r = check_locked(state, id).await;
    *last = Some(Instant::now());
    r
}

async fn check_locked(state: &Arc<AppState>, id: i64) -> anyhow::Result<Outcome> {
    let Some((id, exchange, label, kind, old, alerted)) = row(state, id).await? else {
        return Ok(Outcome::Skipped {
            reason: "no_account".into(),
        });
    };
    let Some(adapter) = crate::api::adapter(state, &exchange) else {
        return Ok(Outcome::Skipped {
            reason: "plugin_off".into(),
        });
    };
    let acct = ExchangeAccount {
        id,
        exchange: exchange.clone(),
        kind,
    };
    let outcome = match tokio::time::timeout(TIMEOUT, adapter.check_key(&acct)).await {
        Ok(r) => classify(r),
        Err(_) => Outcome::Unreachable {
            error: "timeout".into(),
        },
    };
    let now = now_ms();
    match &outcome {
        Outcome::Checked {
            state: st, issues, ..
        } => {
            sqlx::query("UPDATE accounts SET key_state = ?, key_checked_at = ?, key_problems = ?, key_error = NULL, key_error_at = NULL WHERE id = ?")
                .bind(st.as_str())
                .bind(now)
                .bind(serde_json::to_string(issues)?)
                .bind(id)
                .execute(&state.db)
                .await?;
            let old = KeyState::parse(&old);
            if *st != old {
                tracing::warn!(
                    "key check: account {id} ({exchange}) is now {} (was {})",
                    st.as_str(),
                    old.as_str()
                );
            }
            match st {
                KeyState::Ok => {
                    sqlx::query("UPDATE accounts SET key_alerted = NULL WHERE id = ?")
                        .bind(id)
                        .execute(&state.db)
                        .await?;
                }
                bad if alerted.as_deref() != Some(bad.as_str()) => {
                    alert(state, &label, &exchange, *bad, issues).await;
                    sqlx::query("UPDATE accounts SET key_alerted = ? WHERE id = ?")
                        .bind(bad.as_str())
                        .bind(id)
                        .execute(&state.db)
                        .await?;
                }
                _ => {}
            }
        }
        Outcome::Unreachable { error } => {
            tracing::info!("key check: account {id} ({exchange}): no answer ({error})");
            sqlx::query("UPDATE accounts SET key_error = ?, key_error_at = ? WHERE id = ?")
                .bind(error)
                .bind(now)
                .bind(id)
                .execute(&state.db)
                .await?;
        }
        Outcome::Skipped { .. } => {}
    }
    Ok(outcome)
}

/// A problem in `lang`: its code translated, or its text for a code this version does not know.
pub fn issue_text(lang: &str, i: &KeyIssue) -> String {
    sealpilot_exchange::keyproblem::render(lang, &i.venue, &i.code, i.detail.as_deref())
        .unwrap_or_else(|| i.text.clone())
}

/// The alert text, in the owner's alert language (problems included).
pub fn message(
    lang: &str,
    label: &str,
    exchange: &str,
    st: KeyState,
    problems: &[KeyIssue],
) -> String {
    let ex = exchange_name(exchange);
    let detail = if problems.is_empty() {
        String::new()
    } else {
        let texts: Vec<String> = problems.iter().map(|p| issue_text(lang, p)).collect();
        format!("\n{}", texts.join(if lang == "zh" { "；" } else { "; " }))
    };
    match (lang, st) {
        ("zh", KeyState::Unsafe) => format!(
            "⚠️ API Key 获得了交易权限：请新建只读 Key\n账户「{label}」（{ex}）的 API Key 现在可以交易或提现。SealPilot 只用它读取数据，但这样的 Key 一旦泄露就能动你的资金。请到 {ex} 新建一个只读 Key，在 SealPilot 添加后删除此账户，并在交易所删除旧 Key。{detail}"
        ),
        ("zh", _) => format!(
            "API Key 已失效：账户「{label}」（{ex}）\n交易所拒绝了这个 Key（可能已被删除或停用）。在添加新的只读 Key 之前，此账户的持仓和历史都无法读取。{detail}"
        ),
        (_, KeyState::Unsafe) => format!(
            "⚠️ Key gained trading permission: create a new read-only key\nThe API key of account \"{label}\" ({ex}) can now trade or withdraw. SealPilot only reads with it, but a leaked key like this can move your funds. Create a new read-only key on {ex}, add it to SealPilot, remove this account, and delete the old key on the exchange.{detail}"
        ),
        _ => format!(
            "API key no longer valid: account \"{label}\" ({ex})\nThe exchange rejected this key (it may have been deleted or disabled). Positions and history of this account cannot be read until you add a new read-only key.{detail}"
        ),
    }
}

fn exchange_name(ex: &str) -> &str {
    match ex {
        "okx" => "OKX",
        "binance" => "Binance",
        "bybit" => "Bybit",
        "gate" => "Gate",
        "hyperliquid" => "Hyperliquid",
        "coinbase" => "Coinbase",
        "kraken" => "Kraken",
        "bitget" => "Bitget",
        "deribit" => "Deribit",
        "tastytrade" => "tastytrade",
        other => other,
    }
}

async fn alert(
    state: &Arc<AppState>,
    label: &str,
    exchange: &str,
    st: KeyState,
    problems: &[KeyIssue],
) {
    let lang = crate::api::load_rules(state)
        .await
        .map(|r| r.alert_lang)
        .unwrap_or_default();
    let text = message(&lang, label, exchange, st, problems);
    let n = crate::alert_sink::deliver(state, "SealPilot", &text).await;
    tracing::info!(
        "key check alert ({}) delivered to {n} channel(s)",
        st.as_str()
    );
}

/// Every account that has a key, oldest first (accounts made for imported history have none).
async fn account_ids(state: &AppState) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar(
        "SELECT id FROM accounts WHERE account_kind NOT IN ('pending', 'manual') ORDER BY id",
    )
    .fetch_all(&state.db)
    .await
}

/// One run over every account. The accounts that got no answer are retried after each wait in `backoff`;
/// those still unanswered wait for the next run.
pub async fn sweep(state: &Arc<AppState>, backoff: &[Duration]) {
    let mut pending = match account_ids(state).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("key check: accounts not read: {e}");
            return;
        }
    };
    let mut attempt = 0;
    loop {
        let mut again = Vec::new();
        for id in pending {
            match check_now(state, id).await {
                Ok(Outcome::Unreachable { .. }) => again.push(id),
                Ok(_) => {}
                Err(e) => tracing::warn!("key check: account {id}: {e}"),
            }
        }
        let Some(wait) = backoff.get(attempt) else {
            if !again.is_empty() {
                tracing::info!(
                    "key check: {} account(s) unanswered until the next run",
                    again.len()
                );
            }
            return;
        };
        if again.is_empty() {
            return;
        }
        attempt += 1;
        tokio::time::sleep(*wait).await;
        pending = again;
    }
}

fn jittered(period: Duration, jitter: Duration) -> Duration {
    use rand::Rng;
    let j = jitter.as_secs() as i64;
    let d = rand::thread_rng().gen_range(-j..=j);
    Duration::from_secs((period.as_secs() as i64 + d).max(60) as u64)
}

/// The periodic task: first run shortly after the kernel settles, then every 24 h ± 1 h.
pub async fn run(state: Arc<AppState>) {
    state.kernel.settle().await;
    tokio::time::sleep(START_DELAY).await;
    loop {
        sweep(&state, &BACKOFF).await;
        tokio::time::sleep(jittered(PERIOD, JITTER)).await;
    }
}

/// The account's key check for the API: `None` before the first re-check (the key was checked read-only when it
/// was added). Never contains key material.
pub fn api_view(
    state: &str,
    checked_at: Option<i64>,
    problems: Option<&str>,
    error: Option<&str>,
    error_at: Option<i64>,
) -> Option<Value> {
    if checked_at.is_none() && error_at.is_none() && state == "ok" {
        return None;
    }
    let issues = stored_issues(problems);
    let problems: Vec<&str> = issues.iter().map(|i| i.text.as_str()).collect();
    Some(json!({
        "state": state,
        "checked_at": checked_at,
        "problems": problems,
        "issues": issues,
        "error": error,
        "error_at": error_at,
    }))
}

/// The stored problems (`key_problems`): objects with codes, or plain strings from before codes existed.
pub fn stored_issues(stored: Option<&str>) -> Vec<KeyIssue> {
    let items: Vec<Value> = stored
        .and_then(|p| serde_json::from_str(p).ok())
        .unwrap_or_default();
    items
        .into_iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(KeyIssue::plain(s)),
            v => serde_json::from_value(v).ok(),
        })
        .collect()
}
