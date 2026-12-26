//! Kernel wiring tests for `sealpilot.pnl-calendar`: routes, timezone handling, account filtering,
//! day detail drill-down, config validation/update, and hot toggle.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use sealpilot_core::settings::RuleSettings;
use sealpilot_core::{Dir, Trip};
use sealpilot_kernel::journal::{AlertQuery, AlertRecord, JournalStore, LiveView, StopRecord};
use sealpilot_kernel::testing::{test_kernel, TestKernel};
use sealpilot_kernel::{
    FillQuery, FillRecord, LivePosition, PluginState, Result, TradeQuery, TradeStore, TripRecord,
};
use serde_json::{json, Value};
use tower::ServiceExt;

const ID: &str = "sealpilot.pnl-calendar";

fn ts(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> i64 {
    Utc.with_ymd_and_hms(y, m, d, hh, mm, 0)
        .single()
        .unwrap()
        .timestamp_millis()
}

fn trip(key: &str, opened_ms: i64, closed_ms: i64, net: f64) -> Trip {
    Trip {
        key: key.into(),
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        opened_ms,
        closed_ms,
        entry_px: 100.0,
        exit_px: 101.0,
        max_qty: 1.0,
        notional: 100.0,
        gross: net + 0.5,
        fee: -0.4,
        funding: -0.1,
        net,
        liquidated: false,
        carried: false,
        leverage: Some(5.0),
        facts: None,
    }
}

#[derive(Default)]
struct App {
    trips: Mutex<Vec<(i64, Trip)>>,
}

#[async_trait]
impl TradeStore for App {
    async fn trips(&self, _: &TradeQuery) -> Result<Vec<TripRecord>> {
        Ok(Vec::new())
    }
    async fn fills(&self, _: &FillQuery) -> Result<Vec<FillRecord>> {
        Ok(Vec::new())
    }
    async fn live(&self, _: &[i64]) -> Result<Vec<LivePosition>> {
        Ok(Vec::new())
    }
    async fn trips_json(&self, q: &TradeQuery) -> Result<Vec<(i64, Value)>> {
        Ok(self
            .trips
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, t)| {
                (q.accounts.is_empty() || q.accounts.contains(a))
                    && q.from_ms.is_none_or(|f| t.closed_ms >= f)
                    && q.to_ms.is_none_or(|to| t.closed_ms < to)
            })
            .map(|(a, t)| (*a, serde_json::to_value(t).unwrap()))
            .collect())
    }
}

#[async_trait]
impl JournalStore for App {
    async fn stops(&self) -> Result<Vec<StopRecord>> {
        Ok(Vec::new())
    }
    async fn rules(&self) -> Result<Value> {
        let r = RuleSettings {
            max_loss_usd: 50.0,
            ..Default::default()
        };
        Ok(serde_json::to_value(r)?)
    }
    async fn set_rules(&self, r: Value) -> Result<Value> {
        Ok(r)
    }
    async fn alerts(&self, _: &AlertQuery) -> Result<Vec<AlertRecord>> {
        Ok(Vec::new())
    }
    async fn set_alert_advice(&self, _: i64, _: &str) -> Result<()> {
        Ok(())
    }
    async fn live(&self) -> Result<Option<LiveView>> {
        Ok(None)
    }
}

async fn start(app: Arc<App>) -> TestKernel {
    let tk = test_kernel()
        .plugin(sealpilot_plugin_pnl_calendar::plugin())
        .trades(app.clone())
        .journal(app)
        .autostart(false)
        .start()
        .await
        .unwrap();
    tk.enable(ID).await.unwrap();
    tk.settle().await;
    assert_eq!(tk.state_of(ID), Some(PluginState::Active));
    tk
}

async fn get_json(tk: &TestKernel, uri: &str) -> (u16, Value) {
    let res = tk
        .router()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let st = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn calendar_routes_filter_timezone_config_and_toggle() {
    let app = Arc::new(App::default());
    *app.trips.lock().unwrap() = vec![
        // 2026-03-10 02:00 UTC -> 10:00 UTC+8
        (
            1,
            trip("a", ts(2026, 3, 10, 1, 0), ts(2026, 3, 10, 2, 0), 40.0),
        ),
        // 2026-03-10 18:00 UTC -> 2026-03-11 02:00 UTC+8 (breaks loss_cap)
        (
            1,
            trip("b", ts(2026, 3, 10, 17, 0), ts(2026, 3, 10, 18, 0), -80.0),
        ),
        // 2026-03-10 19:00 UTC -> 2026-03-11 03:00 UTC+8 (account 2)
        (
            2,
            trip("c", ts(2026, 3, 10, 18, 30), ts(2026, 3, 10, 19, 0), 25.0),
        ),
    ];
    let tk = start(app).await;

    // Full calendar in UTC+8 splits across 2026-03-10 and 2026-03-11.
    let (st, cal) = get_json(&tk, "/api/p/sealpilot.pnl-calendar/calendar?tz=480").await;
    assert_eq!(st, 200, "{cal}");
    assert_eq!(cal["tz"], 480);
    assert_eq!(cal["min_date"], "2026-03-10");
    assert_eq!(cal["max_date"], "2026-03-11");
    assert_eq!(cal["years"], json!([2026]));
    assert_eq!(cal["days"].as_array().unwrap().len(), 2);
    assert_eq!(cal["days"][0]["n"], 1);
    assert_eq!(cal["days"][1]["n"], 2);
    assert_eq!(cal["days"][1]["broken"], 1);
    assert_eq!(cal["config"]["week_starts_on"], "monday");
    assert_eq!(cal["config"]["default_view"], "month");
    assert_eq!(cal["config"]["show_on_dashboard"], true);

    // Filter to account 1 only.
    let (st, filtered) = get_json(
        &tk,
        "/api/p/sealpilot.pnl-calendar/calendar?tz=480&account=1",
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(filtered["days"][1]["n"], 1);
    assert_eq!(filtered["days"][1]["net"], -80.0);

    // Day detail returns newest close first with rule tags.
    let (st, day) = get_json(
        &tk,
        "/api/p/sealpilot.pnl-calendar/day?date=2026-03-11&tz=480",
    )
    .await;
    assert_eq!(st, 200, "{day}");
    assert_eq!(day["summary"]["n"], 2);
    let trades = day["trades"].as_array().unwrap();
    assert_eq!(trades.len(), 2);
    assert_eq!(trades[0]["key"], "c");
    assert_eq!(trades[1]["key"], "b");
    assert!(trades[1]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r == "loss_cap"));

    // Invalid date returns 400.
    let (st, bad) = get_json(&tk, "/api/p/sealpilot.pnl-calendar/day?date=2025-02-29").await;
    assert_eq!(st, 400, "{bad}");

    // Config validation rejects invalid value; valid update propagates into /calendar.
    assert!(tk
        .configure(ID, json!({ "week_starts_on": "friday" }))
        .await
        .is_err());
    tk.configure(
        ID,
        json!({
            "week_starts_on": "sunday",
            "default_view": "year",
            "show_on_dashboard": false
        }),
    )
    .await
    .unwrap();
    tk.settle().await;
    let (st, cal2) = get_json(&tk, "/api/p/sealpilot.pnl-calendar/calendar?tz=480").await;
    assert_eq!(st, 200);
    assert_eq!(cal2["config"]["week_starts_on"], "sunday");
    assert_eq!(cal2["config"]["default_view"], "year");
    assert_eq!(cal2["config"]["show_on_dashboard"], false);

    // Disabling removes the routes.
    tk.disable(ID).await.unwrap();
    tk.settle().await;
    let (st, _) = get_json(&tk, "/api/p/sealpilot.pnl-calendar/calendar?tz=480").await;
    assert_eq!(st, 404);
}
