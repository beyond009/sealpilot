//! The watchdog's rules, its record across restarts, the public heartbeat, and the self-test: every stage runs,
//! the channels are reported, and nothing persistent changes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use sealpilot_kernel::testing::{eventually, FakeTransport, Reply};
use sealpilot_kernel::NotifyChannel;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::*;
use crate::{crypto, AppState};

const KEY: [u8; 32] = [9; 32];
const MIN: i64 = 60_000;

// ---------- the watchdog's rules (pure) ----------

fn health_at(ops: &Ops, now: i64) -> Health {
    ops.health(now)
}

#[test]
fn no_progress_for_five_minutes_with_accounts_is_a_stall() {
    let ops = Ops::default();
    let t0 = ops.started;
    ops.pass_done(t0, &[1, 2], &[1, 2]);
    assert_eq!(health_at(&ops, t0 + 4 * MIN).state, "ok");
    assert_eq!(health_at(&ops, t0 + 5 * MIN + 1000).state, "stalled");
    assert_eq!(health_at(&ops, t0 + 5 * MIN + 1000).monitor_age_s, 301);
    // One account still read is progress; both failing is not.
    ops.pass_done(t0 + 6 * MIN, &[1, 2], &[2]);
    assert_eq!(health_at(&ops, t0 + 6 * MIN).state, "ok");
    ops.pass_done(t0 + 12 * MIN, &[1, 2], &[]);
    assert_eq!(health_at(&ops, t0 + 12 * MIN).state, "stalled");
    // No accounts: nothing to watch.
    ops.pass_done(t0 + 13 * MIN, &[], &[]);
    assert_eq!(health_at(&ops, t0 + 13 * MIN).state, "idle");
}

#[test]
fn a_monitor_that_never_completes_stalls_from_the_start() {
    let ops = Ops::default();
    ops.set_has_accounts(true);
    let t0 = ops.started;
    assert_eq!(health_at(&ops, t0 + MIN).state, "ok");
    assert_eq!(health_at(&ops, t0 + 6 * MIN).state, "stalled");
}

#[test]
fn streams_are_down_until_they_connect_and_count_from_the_first_drop() {
    let ops = Ops::default();
    let t0 = ops.started;
    ops.pass_done(t0, &[1], &[1]);
    ops.stream_connecting(1, 0, t0);
    ops.stream_connecting(1, 1, t0);
    let h = health_at(&ops, t0);
    assert_eq!(h.accounts[0].stream, StreamState::Down);
    ops.stream_up(1, 0, t0 + 1000);
    ops.stream_up(1, 1, t0 + 1000);
    assert_eq!(
        health_at(&ops, t0 + 2000).accounts[0].stream,
        StreamState::Up
    );
    // Drops, reconnect attempts that fail: the outage runs from the first drop.
    ops.stream_down(1, 1, t0 + MIN);
    ops.stream_connecting(1, 1, t0 + 2 * MIN);
    ops.stream_down(1, 1, t0 + 3 * MIN);
    let h = health_at(&ops, t0 + 3 * MIN);
    assert_eq!(h.accounts[0].down_since_ms, Some(t0 + MIN));
    assert!(h.streams_down(t0 + 11 * MIN).is_empty());
    assert_eq!(h.streams_down(t0 + 11 * MIN + 1), BTreeSet::from([1]));
    // An account without streams any more is forgotten.
    ops.keep_streams(&[]);
    assert_eq!(health_at(&ops, t0).accounts[0].stream, StreamState::None);
}

fn h(state: &'static str, age_s: i64, accounts: Vec<AccountHealth>) -> Health {
    Health {
        state,
        last_pass_ms: None,
        monitor_age_s: age_s,
        accounts,
    }
}

fn acc(id: i64, stream: StreamState, down_since: Option<i64>) -> AccountHealth {
    AccountHealth {
        id,
        last_ok_ms: None,
        stream,
        down_since_ms: down_since,
    }
}

#[test]
fn the_owner_is_told_once_per_change() {
    let now = 100 * MIN;
    let a = Alerted::default();
    // Stalled: told once.
    let (n, a) = transitions(&a, &h("stalled", 360, vec![]), now);
    assert_eq!(n, vec![Notice::Stalled { minutes: 6 }]);
    let (n, a) = transitions(&a, &h("stalled", 900, vec![]), now);
    assert!(n.is_empty(), "unchanged state, no repeat: {n:?}");
    // Recovery: told once.
    let (n, a) = transitions(&a, &h("ok", 10, vec![]), now);
    assert_eq!(n, vec![Notice::Recovered]);
    let (n, a) = transitions(&a, &h("ok", 10, vec![]), now);
    assert!(n.is_empty());
    // A stream down 9 minutes: nothing yet; 11 minutes: told once; back up: told once.
    let down = |since| vec![acc(3, StreamState::Down, Some(since))];
    let (n, a) = transitions(&a, &h("ok", 10, down(now - 9 * MIN)), now);
    assert!(n.is_empty());
    let (n, a) = transitions(&a, &h("ok", 10, down(now - 11 * MIN)), now);
    assert_eq!(
        n,
        vec![Notice::StreamDown {
            account: 3,
            minutes: 11
        }]
    );
    let (n, a) = transitions(&a, &h("ok", 10, down(now - 30 * MIN)), now);
    assert!(n.is_empty());
    let (n, a) = transitions(&a, &h("ok", 10, vec![acc(3, StreamState::Up, None)]), now);
    assert_eq!(n, vec![Notice::StreamUp { account: 3 }]);
    assert!(a.streams.is_empty());
    // An account removed while told, or every account removed while stalled: forgotten without a message.
    let told = Alerted {
        stalled: true,
        streams: BTreeSet::from([4]),
    };
    let (n, a) = transitions(&told, &h("idle", 0, vec![]), now);
    assert!(n.is_empty(), "{n:?}");
    assert_eq!(a, Alerted::default());
}

#[test]
fn notices_read_in_both_languages() {
    let labels = BTreeMap::from([(3, "Main".to_string())]);
    for n in [
        Notice::Stalled { minutes: 6 },
        Notice::Recovered,
        Notice::StreamDown {
            account: 3,
            minutes: 12,
        },
        Notice::StreamUp { account: 3 },
    ] {
        let en = notice_text(&n, "en", &labels);
        let zh = notice_text(&n, "zh", &labels);
        assert!(
            en.is_ascii() || en.starts_with('⚠') || en.starts_with('✅'),
            "{en}"
        );
        assert!(
            zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{zh}"
        );
        if matches!(n, Notice::StreamDown { .. } | Notice::StreamUp { .. }) {
            assert!(en.contains("Main") && zh.contains("Main"));
        }
    }
    assert!(notice_text(&Notice::Stalled { minutes: 6 }, "en", &labels).contains("6 min"));
}

// ---------- the app ----------

struct App {
    state: Arc<AppState>,
    router: axum::Router,
    transport: Arc<FakeTransport>,
    dir: tempfile::TempDir,
}

async fn seed_channel(db: &sqlx::SqlitePool, cfg: Value, label: &str) -> i64 {
    let sealer = crypto::Sealer::new(&KEY);
    let id = sqlx::query(
        "INSERT INTO channels (kind, label, enabled, secret, created_at) VALUES (?, ?, 1, '', 1)",
    )
    .bind(cfg["kind"].as_str().unwrap())
    .bind(label)
    .execute(db)
    .await
    .unwrap()
    .last_insert_rowid();
    let sealed = sealer
        .seal(&format!("channel:{id}"), cfg.to_string().as_bytes())
        .unwrap();
    sqlx::query("UPDATE channels SET secret = ? WHERE id = ?")
        .bind(sealed)
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    id
}

/// A history the test must not touch: an account, a closed trip, a fill, an active trial, a stored alert.
async fn seed_history(db: &sqlx::SqlitePool) {
    for q in [
        "INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'Main', 'manual', '', 1)",
        "INSERT INTO trips (account_id, key, source, opened_ms, closed_ms, net, data) VALUES (1, 't1', 'fills', 1000, 2000, -12.5, '{}')",
        "INSERT INTO alerts (ts, rule, key, message, text) VALUES (5, 'loss_cap', 'loss_cap|1|x', '{}', 'old alert')",
        "INSERT INTO trial_periods (account_ids, start_ms, end_ms, target_trades, settings, status, created_at) VALUES ('[]', 0, 9999999999999, 20, '{}', 'active', 1)",
    ] {
        sqlx::query(q).execute(db).await.unwrap();
    }
}

async fn start_at(dir: tempfile::TempDir, channels: bool) -> App {
    let db = crate::open_db(&dir.path().join("t.db")).await.unwrap();
    let fresh: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels")
        .fetch_one(&db)
        .await
        .unwrap();
    if channels && fresh == 0 {
        seed_channel(
            &db,
            json!({"kind": "telegram", "bot_token": "4242:test-token", "chat_id": "-1001"}),
            "My phone",
        )
        .await;
        seed_channel(
            &db,
            json!({"kind": "discord", "webhook_url": "https://discord.com/api/webhooks/1/test-hook"}),
            "Desk",
        )
        .await;
        seed_history(&db).await;
    }
    let (transport, _smtp) = crate::plug::tests_net::fake_notify_net();
    let state = crate::build_state(
        db,
        crypto::Sealer::new(&KEY),
        false,
        Some("tok".into()),
        dir.path().to_path_buf(),
    )
    .await
    .unwrap();
    crate::plug::ready(&state).await;
    let router = crate::router(state.clone());
    let app = App {
        state,
        router,
        transport,
        dir,
    };
    if channels {
        let s = app.state.clone();
        assert!(
            eventually(Duration::from_secs(5), || s
                .kernel
                .services_of::<dyn NotifyChannel>()
                .len()
                == 2)
            .await
        );
    }
    app
}

async fn start(channels: bool) -> App {
    start_at(tempfile::tempdir().unwrap(), channels).await
}

impl App {
    async fn call(
        &self,
        method: &str,
        uri: &str,
        body: Value,
        cookie: Option<&str>,
    ) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let set_cookie = res
            .headers()
            .get("set-cookie")
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            set_cookie,
        )
    }

    async fn login(&self) -> String {
        let (_, _, c) = self
            .call(
                "POST",
                "/api/setup",
                json!({"setup_token": "tok", "password": "long enough pw"}),
                None,
            )
            .await;
        c.unwrap()
    }
}

/// Every row of every table, as text. Left out: the audit log (it records the self-test's reads as it records
/// every plugin call), the login's sessions, and the channels' delivery status (`p_notify_<kind>__status`: a
/// real message really went out, and the Channels page shows how that went).
async fn dump(db: &sqlx::SqlitePool) -> BTreeMap<String, Vec<String>> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let mut out = BTreeMap::new();
    for t in tables {
        if t == "kernel_audit"
            || t == "sessions"
            || (t.starts_with("p_notify_") && t.ends_with("__status"))
        {
            continue;
        }
        let cols: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{t}')"
        )))
        .fetch_all(db)
        .await
        .unwrap();
        let expr = cols
            .iter()
            .map(|c| format!("quote(\"{c}\")"))
            .collect::<Vec<_>>()
            .join(" || '|' || ");
        let mut rows: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {expr} FROM \"{t}\"")))
                .fetch_all(db)
                .await
                .unwrap();
        rows.sort();
        out.insert(t, rows);
    }
    out
}

#[tokio::test]
async fn the_self_test_runs_every_stage_and_changes_nothing() {
    let app = start(true).await;
    let c = app.login().await;
    // Discord refuses: the report says so, the other channel still gets it.
    app.transport.reply(
        "discord.com",
        Reply {
            status: 500,
            ..Default::default()
        },
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = dump(&app.state.db).await;
    let events_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM kernel_event_log")
        .fetch_one(&app.state.db)
        .await
        .unwrap();

    let (st, r, _) = app
        .call("POST", "/api/ops/selftest", json!({}), Some(&c))
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let stages: Vec<(&str, bool)> = r["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap(), s["ok"].as_bool().unwrap()))
        .collect();
    assert_eq!(
        stages,
        vec![
            ("event", true),
            ("engines", true),
            ("sink", true),
            ("notify", true),
            ("report", true)
        ],
        "{r:#}"
    );
    assert_eq!(r["ok"], true);
    // The loss-cap rule fired on the synthetic trade (1.5 × the default per-trade limit).
    assert_eq!(r["rules"], json!(["loss_cap"]));
    let msg = r["message"].as_str().unwrap();
    assert!(msg.lines().all(|l| l.starts_with("[TEST] ")), "{msg}");
    assert!(msg.contains("Test account"), "{msg}");
    assert!(r["report"]
        .as_str()
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .all(|l| l.starts_with("[TEST] ")));
    let channels = r["channels"].as_array().unwrap();
    let ok: Vec<&str> = channels
        .iter()
        .filter(|c| c["ok"] == true)
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    let failed: Vec<&str> = channels
        .iter()
        .filter(|c| c["ok"] == false)
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    assert_eq!((ok, failed), (vec!["My phone"], vec!["Desk"]));
    // What went on the wire is the test message.
    let tg = app.transport.sent_to("api.telegram.org");
    assert_eq!(tg.len(), 1);
    assert!(String::from_utf8_lossy(&tg[0].body).contains("[TEST]"));

    // Nothing persistent changed: no trade, stat, alert, trial, benchmark, rule memory or logged event.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after = dump(&app.state.db).await;
    for (t, rows) in &before {
        assert_eq!(rows, &after[t], "table {t} changed");
    }
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    let events_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM kernel_event_log")
        .fetch_one(&app.state.db)
        .await
        .unwrap();
    assert_eq!(events_before, events_after);

    // A second run gives the same answer: the engine did not remember the first.
    let (_, r2, _) = app
        .call("POST", "/api/ops/selftest", json!({}), Some(&c))
        .await;
    assert_eq!(r2["rules"], json!(["loss_cap"]));
    // The status shows the last run.
    let (_, s, _) = app
        .call("GET", "/api/ops/status", json!({}), Some(&c))
        .await;
    assert_eq!(s["selftest"]["last"]["ok"], true);
    assert_eq!(s["selftest"]["weekly"], false);
}

#[tokio::test]
async fn the_self_test_answers_in_chinese_and_without_rules_or_channels() {
    let app = start(false).await;
    let c = app.login().await;
    // Chinese alerts, close rules off.
    let (_, mut rules, _) = app
        .call("GET", "/api/settings/rules", json!({}), Some(&c))
        .await;
    rules["alert_lang"] = json!("zh");
    rules["enabled"]["loss_cap"] = json!(false);
    rules["enabled"]["liquidation"] = json!(false);
    let (st, v, _) = app
        .call("PUT", "/api/settings/rules", rules, Some(&c))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, r, _) = app
        .call("POST", "/api/ops/selftest", json!({}), Some(&c))
        .await;
    let by: BTreeMap<&str, bool> = r["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap(), s["ok"].as_bool().unwrap()))
        .collect();
    // The engine heard it (it answers `self_test`); no channel is on, so the notify stage fails.
    assert!(
        by["event"] && by["engines"] && by["sink"] && by["report"],
        "{r:#}"
    );
    assert!(!by["notify"]);
    assert_eq!(r["ok"], false);
    assert_eq!(r["rules"], json!([]));
    let msg = r["message"].as_str().unwrap();
    assert!(msg.lines().all(|l| l.starts_with("[测试] ")), "{msg}");
    assert!(msg.contains("规则引擎收到了测试交易"), "{msg}");
}

#[tokio::test]
async fn the_self_test_needs_a_session_and_the_weekly_run_is_opt_in() {
    let app = start(false).await;
    let (st, _, _) = app.call("POST", "/api/ops/selftest", json!({}), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = app.call("GET", "/api/ops/status", json!({}), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let c = app.login().await;
    let now = crate::now_ms();
    // Off by default: never due.
    assert!(maybe_weekly(&app.state, now + 30 * 86_400_000)
        .await
        .is_none());
    let (_, v, _) = app
        .call(
            "PUT",
            "/api/ops/selftest",
            json!({"weekly": true}),
            Some(&c),
        )
        .await;
    assert_eq!(v["weekly"], true);
    let next = v["next_ms"].as_i64().unwrap();
    assert!(next >= now + WEEK_MS - 5_000 && next <= now + WEEK_MS + 5_000);
    assert!(maybe_weekly(&app.state, next - 1).await.is_none());
    let r = maybe_weekly(&app.state, next).await.expect("due");
    assert_eq!(r.trigger, selftest::Trigger::Weekly);
    // Ran: the next is a week on.
    assert!(maybe_weekly(&app.state, next + 1).await.is_none());
    let (_, v, _) = app
        .call(
            "PUT",
            "/api/ops/selftest",
            json!({"weekly": false}),
            Some(&c),
        )
        .await;
    assert_eq!(v["next_ms"], Value::Null);
}

#[tokio::test]
async fn the_heartbeat_is_public_and_says_only_ok_and_age() {
    let app = start(true).await;
    let (st, v, _) = app.call("GET", "/api/health", json!({}), None).await;
    assert_eq!(st, StatusCode::OK);
    let keys: BTreeSet<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, BTreeSet::from(["ok", "monitor_age_s", "version"]));
    assert_eq!(v["ok"], true);
    assert!(v["monitor_age_s"].as_i64().unwrap() < 60);
    // Accounts exist and nothing has been read for six minutes: not ok.
    let s = &app.state;
    s.ops.set_has_accounts(true);
    s.ops.pass_done(crate::now_ms() - 6 * MIN, &[1], &[1]);
    let (_, v, _) = app.call("GET", "/api/health", json!({}), None).await;
    assert_eq!(v["ok"], false);
    assert!(v["monitor_age_s"].as_i64().unwrap() >= 360);
    assert!(!v.to_string().contains("Main"));
}

async fn alerted(db: &sqlx::SqlitePool) -> Alerted {
    let v: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'watchdog_alerted'")
        .fetch_one(db)
        .await
        .unwrap();
    serde_json::from_str(&v).unwrap()
}

#[tokio::test]
async fn the_watchdog_tells_the_channels_once_and_remembers_across_a_restart() {
    let app = start(true).await;
    let s = app.state.clone();
    let t0 = crate::now_ms();
    s.ops.pass_done(t0, &[1], &[1]);
    s.ops.stream_connecting(1, 0, t0);
    assert!(tick(&s, t0 + MIN).await.is_empty());
    // Six minutes without progress, the stream down for eleven.
    let later = t0 + 11 * MIN;
    let n = tick(&s, later).await;
    assert_eq!(
        n,
        vec![
            Notice::Stalled { minutes: 11 },
            Notice::StreamDown {
                account: 1,
                minutes: 11
            }
        ]
    );
    let sent: Vec<String> = app
        .transport
        .sent_to("api.telegram.org")
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).to_string())
        .collect();
    assert_eq!(sent.len(), 2);
    assert!(sent[0].contains("monitoring stalled"), "{}", sent[0]);
    assert!(sent[1].contains("Main"), "{}", sent[1]);
    assert!(tick(&s, later + MIN).await.is_empty(), "no repeat");
    assert_eq!(
        alerted(&s.db).await,
        Alerted {
            stalled: true,
            streams: BTreeSet::from([1])
        }
    );

    // Restart on the same database: still stalled, nothing new is said.
    let dir = {
        let App { dir, state, .. } = app;
        state.kernel.shutdown().await;
        dir
    };
    let app = start_at(dir, true).await;
    let s = app.state.clone();
    let t1 = crate::now_ms();
    s.ops.pass_done(t1 - 6 * MIN, &[1], &[1]);
    assert!(
        tick(&s, t1).await.is_empty(),
        "the restart remembers what was told"
    );
    // The monitor reads again and the stream connects: recovery, once each.
    s.ops.pass_done(t1, &[1], &[1]);
    s.ops.stream_up(1, 0, t1);
    let n = tick(&s, t1 + 1000).await;
    assert_eq!(n, vec![Notice::Recovered, Notice::StreamUp { account: 1 }]);
    assert!(tick(&s, t1 + 2000).await.is_empty());
    assert_eq!(alerted(&s.db).await, Alerted::default());
}
