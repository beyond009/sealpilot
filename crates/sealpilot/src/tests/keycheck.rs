//! Key re-checks (`crate::keycheck`): fake adapters walk every state change, the accounts API shows the state,
//! the manual route works, and no secret reaches the logs, the audit log, the stored result or an alert.

use super::*;
use crate::keycheck::{self, classify, KeyState, Outcome};
use async_trait::async_trait;
use sealpilot_kernel::exchange::{
    AccountView, AdapterError, CloseResult, ExchangeAccount, ExchangeAdapter, HistoryBatch,
    HistoryCursor, KeyCheck, KeyIssue, StreamEvent,
};
use sealpilot_kernel::{Notification, NotifyChannel};
use std::collections::VecDeque;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

/// What the fake exchange answers to the next check.
#[derive(Clone)]
enum Answer {
    ReadOnly,
    CanTrade,
    /// Problems as text only, like an adapter that predates codes.
    TextOnly,
    Revoked,
    Network,
    RateLimited,
}

/// An adapter for the made-up exchange `fakex`: answers checks from a script (the last answer repeats).
struct Fake {
    script: StdMutex<VecDeque<Answer>>,
    calls: StdMutex<usize>,
}

impl Fake {
    fn new(script: &[Answer]) -> Arc<Self> {
        Arc::new(Self {
            script: StdMutex::new(script.iter().cloned().collect()),
            calls: StdMutex::new(0),
        })
    }
    fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

#[async_trait]
impl ExchangeAdapter for Fake {
    fn exchange(&self) -> &str {
        "fakex"
    }
    async fn check_key(&self, _: &ExchangeAccount) -> anyhow::Result<KeyCheck> {
        *self.calls.lock().unwrap() += 1;
        let a = {
            let mut s = self.script.lock().unwrap();
            if s.len() > 1 {
                s.pop_front().unwrap()
            } else {
                s.front().cloned().unwrap()
            }
        };
        let ok = |read_only: bool, problems: Vec<String>, issues: Vec<KeyIssue>| KeyCheck {
            read_only,
            problems,
            issues,
            account_kind: "okx".into(),
            ip_restricted: Some(true),
        };
        match a {
            Answer::ReadOnly => Ok(ok(true, vec![], vec![])),
            Answer::CanTrade => Ok(ok(
                false,
                vec!["the key can trade (perm: read_only,trade)".into()],
                vec![KeyIssue {
                    code: "extra_permissions".into(),
                    venue: "okx".into(),
                    detail: Some("read_only,trade".into()),
                    text: "the key can trade (perm: read_only,trade)".into(),
                }],
            )),
            Answer::TextOnly => Ok(ok(false, vec!["withdrawals are on".into()], vec![])),
            Answer::Revoked => {
                Err(AdapterError::Refused("OKX 50111 Invalid OK-ACCESS-KEY".into()).into())
            }
            Answer::Network => Err(AdapterError::Network("connection reset".into()).into()),
            Answer::RateLimited => {
                Err(AdapterError::Refused("OKX 50011 Too Many Requests".into()).into())
            }
        }
    }
    async fn view(&self, _: &ExchangeAccount) -> anyhow::Result<AccountView> {
        Ok(AccountView::default())
    }
    async fn realized_since(&self, _: &ExchangeAccount, _: i64, _: i64) -> anyhow::Result<f64> {
        Ok(0.0)
    }
    async fn close_result(
        &self,
        _: &ExchangeAccount,
        _: &str,
        _: sealpilot_kernel::events::Dir,
        _: i64,
        _: i64,
    ) -> anyhow::Result<Option<CloseResult>> {
        Ok(None)
    }
    async fn equity(&self, _: &ExchangeAccount) -> anyhow::Result<Option<f64>> {
        Ok(None)
    }
    fn streams(&self, _: &ExchangeAccount) -> usize {
        0
    }
    async fn stream(
        &self,
        _: &ExchangeAccount,
        _: usize,
        _: tokio::sync::mpsc::Sender<StreamEvent>,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    async fn history(
        &self,
        _: &ExchangeAccount,
        _: &HistoryCursor,
    ) -> anyhow::Result<HistoryBatch> {
        anyhow::bail!("not used")
    }
}

/// A notification channel that keeps what it is sent.
#[derive(Default)]
struct Inbox(StdMutex<Vec<Notification>>);

#[async_trait]
impl NotifyChannel for Inbox {
    async fn send(&self, n: &Notification) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(n.clone());
        Ok(())
    }
}

impl Inbox {
    fn texts(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|n| n.body.clone())
            .collect()
    }
}

const KEY: &str = "PUBKEY-KC-111";
const SECRET: &str = "TOPSECRET-KC-777";
const PASS: &str = "PASSPHRASE-KC-999";

/// Stores an account as `store_account` leaves it after a passed check.
async fn stored(state: &AppState, exchange: &str, label: &str) -> i64 {
    let creds = sealpilot_exchange::Credentials {
        key: KEY.into(),
        secret: SECRET.into(),
        passphrase: Some(PASS.into()),
        ..Default::default()
    };
    let id = sqlx::query("INSERT INTO accounts (exchange, label, account_kind, secret, created_at) VALUES (?, ?, 'okx', '', 1)")
        .bind(exchange)
        .bind(label)
        .execute(&state.db)
        .await
        .unwrap()
        .last_insert_rowid();
    let sealed = state
        .sealer
        .seal(
            &format!("account:{id}"),
            &serde_json::to_vec(&creds).unwrap(),
        )
        .unwrap();
    sqlx::query("UPDATE accounts SET secret = ? WHERE id = ?")
        .bind(sealed)
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
    id
}

struct Env {
    app: Router,
    state: Arc<AppState>,
    cookie: String,
    inbox: Arc<Inbox>,
    _dir: tempfile::TempDir,
}

async fn env(script: &[Answer]) -> (Env, Arc<Fake>, i64) {
    let (app, state, dir) = app().await;
    let (_, _, cookie) = call(
        &app,
        "POST",
        "/api/setup",
        json!({"setup_token": "tok", "password": "long enough pw"}),
        None,
    )
    .await;
    state.keycheck.set_gap(Duration::ZERO);
    let fake = Fake::new(script);
    state
        .kernel
        .provide::<dyn ExchangeAdapter>("fakex", fake.clone())
        .unwrap();
    let inbox = Arc::new(Inbox::default());
    state
        .kernel
        .provide::<dyn NotifyChannel>("notify.test", inbox.clone())
        .unwrap();
    let id = stored(&state, "fakex", "Main").await;
    (
        Env {
            app,
            state,
            cookie: cookie.unwrap(),
            inbox,
            _dir: dir,
        },
        fake,
        id,
    )
}

impl Env {
    async fn account(&self, id: i64) -> Value {
        let (st, v, _) = call(
            &self.app,
            "GET",
            "/api/accounts",
            json!({}),
            Some(&self.cookie),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        v.as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .cloned()
            .unwrap()
    }
}

#[tokio::test]
async fn ok_then_unsafe_alerts_once() {
    let (e, _fake, id) = env(&[Answer::ReadOnly, Answer::CanTrade]).await;
    assert!(
        e.account(id).await.get("key_check").is_none(),
        "never re-checked: no key_check"
    );

    let o = keycheck::check_now(&e.state, id).await.unwrap();
    assert_eq!(
        o,
        Outcome::Checked {
            state: KeyState::Ok,
            problems: vec![],
            issues: vec![]
        }
    );
    assert!(e.inbox.texts().is_empty());
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "ok");
    assert!(a["key_check"]["checked_at"].as_i64().is_some());

    let o = keycheck::check_now(&e.state, id).await.unwrap();
    assert!(matches!(
        o,
        Outcome::Checked {
            state: KeyState::Unsafe,
            ..
        }
    ));
    let texts = e.inbox.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains("Key gained trading permission: create a new read-only key"),
        "{}",
        texts[0]
    );
    assert!(texts[0].contains("\"Main\""));
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "unsafe");
    assert_eq!(
        a["key_check"]["problems"][0],
        "the key can trade (perm: read_only,trade)"
    );
    assert_eq!(
        a["key_check"]["issues"][0],
        json!({"code": "extra_permissions", "venue": "okx", "detail": "read_only,trade", "text": "the key can trade (perm: read_only,trade)"})
    );

    // Unchanged: no second alert, however many checks.
    for _ in 0..3 {
        keycheck::check_now(&e.state, id).await.unwrap();
    }
    assert_eq!(e.inbox.texts().len(), 1);
}

#[tokio::test]
async fn ok_then_invalid_alerts_once_in_the_alert_language() {
    let (e, _fake, id) = env(&[Answer::ReadOnly, Answer::Revoked]).await;
    let mut rules = crate::api::load_rules(&e.state).await.unwrap();
    rules.alert_lang = "zh".into();
    sqlx::query("INSERT INTO settings (key, value) VALUES ('rules', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(&rules).unwrap())
        .execute(&e.state.db)
        .await
        .unwrap();

    keycheck::check_now(&e.state, id).await.unwrap();
    let o = keycheck::check_now(&e.state, id).await.unwrap();
    assert!(matches!(
        o,
        Outcome::Checked {
            state: KeyState::Invalid,
            ..
        }
    ));
    keycheck::check_now(&e.state, id).await.unwrap();
    let texts = e.inbox.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("API Key 已失效"), "{}", texts[0]);
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "invalid");
    assert!(a["key_check"]["problems"][0]
        .as_str()
        .unwrap()
        .contains("50111"));
    assert_eq!(a["key_check"]["issues"][0]["code"], "rejected");
    assert_eq!(
        a["key_check"]["issues"][0]["detail"],
        "OKX 50111 Invalid OK-ACCESS-KEY"
    );
    assert!(
        texts[0].contains("交易所拒绝了这个 Key（OKX 50111 Invalid OK-ACCESS-KEY）"),
        "{}",
        texts[0]
    );
}

#[tokio::test]
async fn an_unsafe_alert_lists_the_problems_in_the_alert_language() {
    let (e, _fake, id) = env(&[Answer::CanTrade]).await;
    let mut rules = crate::api::load_rules(&e.state).await.unwrap();
    rules.alert_lang = "zh".into();
    sqlx::query("INSERT INTO settings (key, value) VALUES ('rules', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(serde_json::to_string(&rules).unwrap())
        .execute(&e.state.db)
        .await
        .unwrap();
    keycheck::check_now(&e.state, id).await.unwrap();
    let texts = e.inbox.texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains(
            "Key 拥有读取以外的权限（read_only,trade）；请新建只有“读取”（Read）权限的 Key"
        ),
        "{}",
        texts[0]
    );
    assert!(!texts[0].contains("the key"), "{}", texts[0]);
}

#[tokio::test]
async fn an_adapter_without_codes_still_shows_its_text() {
    let (e, _fake, id) = env(&[Answer::TextOnly]).await;
    keycheck::check_now(&e.state, id).await.unwrap();
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "unsafe");
    assert_eq!(a["key_check"]["problems"], json!(["withdrawals are on"]));
    assert_eq!(
        a["key_check"]["issues"],
        json!([{"code": "", "text": "withdrawals are on"}])
    );
    assert!(e.inbox.texts()[0].contains("withdrawals are on"));
}

#[tokio::test]
async fn an_old_stored_row_of_plain_strings_is_shown_as_is() {
    let (e, _fake, id) = env(&[Answer::ReadOnly]).await;
    // As stored before problems had codes: a JSON array of English strings.
    sqlx::query("UPDATE accounts SET key_state = 'unsafe', key_checked_at = 5, key_problems = ? WHERE id = ?")
        .bind(r#"["the key has more than read permission (read_only,trade); create a key with only \"Read\""]"#)
        .bind(id)
        .execute(&e.state.db)
        .await
        .unwrap();
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "unsafe");
    assert_eq!(
        a["key_check"]["problems"],
        json!(["the key has more than read permission (read_only,trade); create a key with only \"Read\""])
    );
    assert_eq!(a["key_check"]["issues"][0]["code"], "");
    assert_eq!(
        a["key_check"]["issues"][0]["text"],
        a["key_check"]["problems"][0]
    );
    // A mixed or damaged array keeps what it can read.
    let mixed = keycheck::stored_issues(Some(
        r#"["plain", {"code": "can_trade", "venue": "kraken", "text": "the key can trade"}, 7]"#,
    ));
    assert_eq!(mixed.len(), 2);
    assert_eq!(mixed[0], KeyIssue::plain("plain"));
    assert_eq!(mixed[1].code, "can_trade");
    assert!(keycheck::stored_issues(Some("not json")).is_empty());
    assert!(keycheck::stored_issues(None).is_empty());
    // An old row alerts with its text, in either language.
    let zh = keycheck::message(
        "zh",
        "Main",
        "okx",
        KeyState::Unsafe,
        &keycheck::stored_issues(Some(r#"["old text"]"#)),
    );
    assert!(zh.contains("old text"));
}

#[tokio::test]
async fn network_errors_alert_nobody_and_keep_the_state() {
    let (e, _fake, id) = env(&[Answer::CanTrade, Answer::Network, Answer::RateLimited]).await;
    keycheck::check_now(&e.state, id).await.unwrap();
    assert_eq!(e.inbox.texts().len(), 1);

    let o = keycheck::check_now(&e.state, id).await.unwrap();
    assert_eq!(
        o,
        Outcome::Unreachable {
            error: "network".into()
        }
    );
    let o = keycheck::check_now(&e.state, id).await.unwrap();
    assert_eq!(
        o,
        Outcome::Unreachable {
            error: "rate_limited".into()
        }
    );
    assert_eq!(e.inbox.texts().len(), 1, "no alert for no answer");
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "unsafe", "the last answer stands");
    assert_eq!(a["key_check"]["error"], "rate_limited");
}

#[tokio::test]
async fn a_fresh_account_with_no_answer_stays_ok_and_silent() {
    let (e, _fake, id) = env(&[Answer::Network]).await;
    keycheck::check_now(&e.state, id).await.unwrap();
    assert!(e.inbox.texts().is_empty());
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "ok");
    assert!(a["key_check"]["checked_at"].is_null());
    assert_eq!(a["key_check"]["error"], "network");
}

#[tokio::test]
async fn the_sweep_retries_with_backoff() {
    let (e, fake, id) = env(&[Answer::Network, Answer::Network, Answer::ReadOnly]).await;
    keycheck::sweep(&e.state, &[Duration::ZERO; 4]).await;
    assert_eq!(fake.calls(), 3);
    let a = e.account(id).await;
    assert_eq!(a["key_check"]["state"], "ok");
    assert!(
        a["key_check"]["error"].is_null(),
        "an answer clears the error"
    );
    assert!(e.inbox.texts().is_empty());

    // Out of retries: it waits for the next run, still silent.
    let (e, fake, _) = env(&[Answer::Network]).await;
    keycheck::sweep(&e.state, &[Duration::ZERO; 2]).await;
    assert_eq!(fake.calls(), 3);
    assert!(e.inbox.texts().is_empty());
}

#[tokio::test]
async fn back_to_read_only_then_unsafe_again_alerts_again() {
    let (e, _fake, id) = env(&[Answer::CanTrade, Answer::ReadOnly, Answer::CanTrade]).await;
    for _ in 0..3 {
        keycheck::check_now(&e.state, id).await.unwrap();
    }
    assert_eq!(e.inbox.texts().len(), 2, "a new change is a new alert");
}

#[tokio::test]
async fn checks_are_spaced_out() {
    let (e, _fake, id) = env(&[Answer::ReadOnly]).await;
    e.state.keycheck.set_gap(Duration::from_millis(300));
    let t = std::time::Instant::now();
    let (a, b) = tokio::join!(
        keycheck::check_now(&e.state, id),
        keycheck::check_now(&e.state, id)
    );
    a.unwrap();
    b.unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
}

#[tokio::test]
async fn the_manual_route_checks_and_answers_the_state() {
    let (e, _fake, id) = env(&[Answer::CanTrade]).await;
    let uri = format!("/api/accounts/{id}/key-check");
    let (st, _, _) = call(&e.app, "POST", &uri, json!({}), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v, _) = call(&e.app, "POST", &uri, json!({}), Some(&e.cookie)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["outcome"]["outcome"], "checked");
    assert_eq!(v["key_check"]["state"], "unsafe");
    assert_eq!(e.inbox.texts().len(), 1);
    let (st, _, _) = call(
        &e.app,
        "POST",
        "/api/accounts/999/key-check",
        json!({}),
        Some(&e.cookie),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    e.state
        .kernel
        .withdraw::<dyn ExchangeAdapter>("fakex")
        .await;
    let (st, _, _) = call(&e.app, "POST", &uri, json!({}), Some(&e.cookie)).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

/// Writes tracing output into a buffer.
#[derive(Clone, Default)]
struct Captured(Arc<StdMutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

#[tokio::test]
async fn no_secret_in_logs_audit_results_or_alerts() {
    let logs = Captured::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let (e, _fake, fake_id) = env(&[Answer::CanTrade]).await;
    // A real OKX account: the adapter signs through the vault; tests cannot reach OKX, so it gets no answer.
    let okx = stored(&e.state, "okx", "Real").await;
    // Other tests run in parallel with no subscriber: make every callsite ask this one again.
    tracing::callsite::rebuild_interest_cache();
    let o = keycheck::check_now(&e.state, okx).await.unwrap();
    assert!(matches!(o, Outcome::Unreachable { .. }), "{o:?}");
    keycheck::check_now(&e.state, fake_id).await.unwrap();
    let (_, manual, _) = call(
        &e.app,
        "POST",
        &format!("/api/accounts/{okx}/key-check"),
        json!({}),
        Some(&e.cookie),
    )
    .await;
    let (_, list, _) = call(&e.app, "GET", "/api/accounts", json!({}), Some(&e.cookie)).await;

    e.state.kernel.flush_audit().await;
    let audit = format!("{:?}", e.state.kernel.audit_log(None, 1000).await.unwrap());
    assert!(audit.contains("exchange.okx"), "the adapter did the check");
    let stored_cols: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT key_state, key_problems, key_error FROM accounts")
            .fetch_all(&e.state.db)
            .await
            .unwrap();
    let events: Vec<String> = sqlx::query_scalar("SELECT payload FROM kernel_event_log")
        .fetch_all(&e.state.db)
        .await
        .unwrap();
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("key check"), "the check logged: {logs}");
    let all = [
        logs,
        audit,
        format!("{stored_cols:?}"),
        events.concat(),
        manual.to_string(),
        list.to_string(),
        e.inbox.texts().concat(),
    ];
    for (n, text) in all.iter().enumerate() {
        for s in [KEY, SECRET, PASS] {
            assert!(!text.contains(s), "{s} in output {n}");
        }
    }
}

#[test]
fn classify_sorts_answers() {
    let refused = |m: &str| classify(Err(AdapterError::Refused(m.into()).into()));
    assert!(matches!(
        refused("Binance Invalid API-key, IP, or permissions for action."),
        Outcome::Checked {
            state: KeyState::Invalid,
            ..
        }
    ));
    assert!(matches!(
        refused("Bybit 10003 API key is invalid."),
        Outcome::Checked {
            state: KeyState::Invalid,
            ..
        }
    ));
    assert!(matches!(
        refused("Gate INVALID_KEY Invalid key provided"),
        Outcome::Checked {
            state: KeyState::Invalid,
            ..
        }
    ));
    for m in [
        "Binance HTTP 503",
        "Bybit 10006 Too many visits",
        "Gate TOO_MANY_REQUESTS x",
        "Binance Timestamp for this request is outside of the recvWindow.",
        "Hyperliquid HTTP 502: bad gateway",
    ] {
        assert!(matches!(refused(m), Outcome::Unreachable { .. }), "{m}");
    }
    assert!(matches!(
        classify(Err(AdapterError::Restricted.into())),
        Outcome::Unreachable { .. }
    ));
    assert!(matches!(
        classify(Err(anyhow::anyhow!("vault"))),
        Outcome::Unreachable { .. }
    ));
}

#[test]
fn messages_in_both_languages() {
    let p = vec![
        KeyIssue {
            code: "can_withdraw".into(),
            venue: "kraken".into(),
            detail: Some("Withdrawal API: Funding".into()),
            text: "the key can withdraw (Withdrawal API: Funding); set Withdrawal API to \"No Access\"".into(),
        },
        KeyIssue {
            code: "from_the_future".into(),
            venue: "kraken".into(),
            detail: None,
            text: "an unknown code".into(),
        },
    ];
    let en = keycheck::message("en", "Main", "okx", KeyState::Unsafe, &p);
    assert!(
        en.contains("Key gained trading permission: create a new read-only key")
            && en.contains("OKX")
    );
    assert!(en.contains("the key can withdraw (Withdrawal API: Funding); set Withdrawal API to \"No Access\"; an unknown code"), "{en}");
    let zh = keycheck::message("zh", "Main", "okx", KeyState::Unsafe, &p);
    assert!(zh.contains("API Key 获得了交易权限：请新建只读 Key") && zh.contains("「Main」"));
    assert!(zh.contains("Key 可以提现（Withdrawal API: Funding）；请把 Withdrawal API 设为“无权限”（No Access）；an unknown code"), "{zh}");
    assert!(
        keycheck::message("en", "M", "gate", KeyState::Invalid, &[]).contains("no longer valid")
    );
}

#[tokio::test]
async fn a_refused_new_key_answers_the_codes_next_to_the_text() {
    let (e, fake, _) = env(&[Answer::CanTrade]).await;
    e.state.kernel.disable("exchange.okx").await.unwrap();
    e.state
        .kernel
        .provide::<dyn ExchangeAdapter>("okx", fake)
        .unwrap();
    let (st, v, _) = call(
        &e.app,
        "POST",
        "/api/accounts",
        json!({"exchange": "okx", "label": "New", "key": "k", "secret": "s", "passphrase": "p"}),
        Some(&e.cookie),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"], "only read-only keys are accepted");
    assert_eq!(
        v["details"],
        json!(["the key can trade (perm: read_only,trade)"])
    );
    assert_eq!(v["issues"][0]["code"], "extra_permissions");
    assert_eq!(v["issues"][0]["venue"], "okx");
}
