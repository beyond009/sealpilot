use super::*;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FnPlugin, TestKernel};
use sealpilot_kernel::{AccountInfo, AccountStore, JournalStatus, PluginState, StopSource};
use std::sync::Mutex;
use std::time::Duration;
use tower::ServiceExt;

struct Accounts;

#[async_trait]
impl AccountStore for Accounts {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![AccountInfo {
            id: 1,
            exchange: "okx".into(),
            kind: "okx".into(),
            label: "MY-LABEL".into(),
        }])
    }
}

const TABLE: &str = "CREATE TABLE position_plans (account_id INTEGER NOT NULL, inst TEXT NOT NULL, base TEXT NOT NULL, \
    dir TEXT NOT NULL, opened_ms INTEGER NOT NULL, reason TEXT NOT NULL DEFAULT '', stop REAL, target REAL, \
    updated_at INTEGER NOT NULL, PRIMARY KEY (account_id, base, dir, opened_ms))";

async fn kernel(reader: Arc<Mutex<Option<Ctx>>>, heard: Arc<Mutex<Vec<PlanSaved>>>) -> TestKernel {
    let holder = FnPlugin::new(
        &manifest_toml(
            "ai.reader",
            "[permissions]\nread = [\"trades\", \"plans\"]\n[events]\nlisten = [\"plan.saved@1\"]",
        ),
        move |ctx, _| {
            let (reader, heard) = (reader.clone(), heard.clone());
            Box::pin(async move {
                ctx.on::<PlanSaved>(move |_, ev| {
                    heard.lock().unwrap().push((*ev).clone());
                    Box::pin(async {})
                })?;
                *reader.lock().unwrap() = Some(ctx);
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .autostart(false)
        .plugin(plugin())
        .plugin(holder)
        .accounts(Arc::new(Accounts))
        .labels(&["MY-LABEL"])
        .start()
        .await
        .unwrap();
    sqlx::query(TABLE).execute(tk.pool()).await.unwrap();
    tk.enable(ID).await.unwrap();
    tk.enable("ai.reader").await.unwrap();
    tk.settle().await;
    assert_eq!(tk.state_of(ID), Some(PluginState::Active));
    tk
}

async fn call(app: &axum::Router, method: &str, body: Value) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(format!("/api/p/{ID}/plans"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let st = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn plans_round_trip_toggle_and_facade() {
    let r = Arc::new(Mutex::new(None));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let tk = kernel(r.clone(), heard.clone()).await;
    let app = tk.router();
    let plan = json!({"account_id": 1, "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long", "opened_ms": 5,
        "reason": "MY-LABEL range low  ", "stop": 95.0, "target": 120.0});
    let (st, v) = call(&app, "PUT", plan).await;
    assert_eq!(
        (st, &v["stop"], &v["reason"]),
        (StatusCode::OK, &json!(95.0), &json!("MY-LABEL range low"))
    );
    assert!(eventually(Duration::from_secs(2), || heard.lock().unwrap().len() == 1).await);
    assert_eq!(heard.lock().unwrap()[0].dir, Dir::Long);
    let (st, _) = call(
        &app,
        "PUT",
        json!({"account_id": 1, "base": "BTC", "dir": "up", "opened_ms": 5}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        &app,
        "PUT",
        json!({"account_id": 1, "base": "BTC", "dir": "long", "opened_ms": 6, "target": 0.0}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        &app,
        "PUT",
        json!({"account_id": 7, "base": "BTC", "dir": "long", "opened_ms": 6, "reason": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, v) = call(&app, "GET", json!({})).await;
    assert_eq!(v[0]["reason"], "MY-LABEL range low");

    // Through the facade: labels masked, the planned stop among the stops.
    let reader = r.lock().unwrap().clone().unwrap();
    let j = reader.journal();
    assert_eq!(
        j.status(),
        JournalStatus {
            notes: false,
            plans: true
        }
    );
    assert_eq!(j.plans().await.unwrap()[0].reason, "[account] range low");
    let stops = j.stops().await.unwrap();
    assert_eq!(
        (stops.len(), stops[0].stop, stops[0].source),
        (1, 95.0, StopSource::Plan)
    );

    // Off: no route, the facade is empty, the row stays. On again: back as it was.
    tk.disable(ID).await.unwrap();
    assert_eq!(call(&app, "GET", json!({})).await.0, StatusCode::NOT_FOUND);
    let j = reader.journal();
    assert!(!j.status().plans);
    assert!(j.plans().await.unwrap().is_empty() && j.stops().await.unwrap().is_empty());
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM position_plans")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(n, 1);
    tk.enable(ID).await.unwrap();
    tk.settle().await;
    assert_eq!(reader.journal().plans().await.unwrap().len(), 1);

    // Clearing a plan removes it.
    call(
        &app,
        "PUT",
        json!({"account_id": 1, "base": "BTC", "dir": "long", "opened_ms": 5, "reason": " "}),
    )
    .await;
    let (_, v) = call(&app, "GET", json!({})).await;
    assert_eq!(v.as_array().unwrap().len(), 0);
}
