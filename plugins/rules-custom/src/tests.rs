use super::*;
use sealpilot_kernel::events::{Dir, LiveTrip};
use sealpilot_kernel::journal::{
    AlertQuery, AlertRecord, JournalStore, LiveView, NoteRecord, StopRecord,
};
use sealpilot_kernel::stores::{
    AccountInfo, AccountStore, FillQuery, FillRecord, LivePosition, TradeStore, TripRecord,
};
use sealpilot_kernel::testing::{test_kernel, TestKernel};
use std::time::Duration;

sealpilot_kernel::assert_manifest!("plugin.toml");

struct Stores;

#[async_trait]
impl JournalStore for Stores {
    async fn notes(&self) -> Result<Vec<NoteRecord>> {
        Ok(Vec::new())
    }
    async fn stops(&self) -> Result<Vec<StopRecord>> {
        Ok(Vec::new())
    }
    async fn rules(&self) -> Result<Value> {
        Ok(json!({"alert_lang": "zh"}))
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

#[async_trait]
impl TradeStore for Stores {
    async fn trips(&self, _: &TradeQuery) -> Result<Vec<TripRecord>> {
        Ok(Vec::new())
    }
    async fn fills(&self, _: &FillQuery) -> Result<Vec<FillRecord>> {
        Ok(Vec::new())
    }
    async fn live(&self, _: &[i64]) -> Result<Vec<LivePosition>> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl AccountStore for Stores {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![AccountInfo {
            id: 1,
            exchange: "okx".into(),
            kind: "okx".into(),
            label: "Main".into(),
        }])
    }
}

async fn kernel() -> TestKernel {
    let s = Arc::new(Stores);
    let tk = test_kernel()
        .plugin(plugin())
        .journal(s.clone())
        .trades(s.clone())
        .accounts(s)
        .start()
        .await
        .unwrap();
    sqlx_like_create(&tk).await;
    tk
}

/// The app's table (migration 0006).
async fn sqlx_like_create(tk: &TestKernel) {
    let sql = include_str!("../../../crates/sealpilot/migrations/0006_custom_rules.sql");
    let sql: String = sql
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    for stmt in sql.split(';').filter(|s| s.contains("CREATE")) {
        sqlx::query(stmt).execute(tk.pool()).await.unwrap();
    }
}

async fn add(tk: &TestKernel, id: i64, source: &str) {
    sqlx::query("INSERT INTO custom_rules (id, name, source, enabled, created_at, updated_at) VALUES (?, ?, ?, 1, 0, 0)")
        .bind(id)
        .bind(format!("rule {id}"))
        .bind(source)
        .execute(tk.pool())
        .await
        .unwrap();
}

fn pass(ts: i64) -> LivePass {
    let t = LiveTrip {
        key: "1|BTC-USDT-SWAP|long".into(),
        account: 1,
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        first_seen: 0,
        opened_ms: 0,
        entry: 100.0,
        mark: 100.0,
        qty: 2.0,
        upl: 0.0,
        notional: 200.0,
        last_qty: 2.0,
        last_upl: 0.0,
        max_qty: 2.0,
        max_notional: 200.0,
        stop_frac: 0.0,
        stop_loss: 0.0,
        closed_ms: None,
        first_full_ms: None,
        first_stop: None,
    };
    LivePass {
        ts,
        trips: [(t.key.clone(), t)].into(),
        ..Default::default()
    }
}

async fn broken_after(tk: &TestKernel, p: LivePass) -> Vec<Value> {
    let mut rx = tk.subscribe();
    tk.parallel(p).await.unwrap();
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if e.event == "rule.broken" {
            out.push(e.payload);
        }
    }
    out
}

#[tokio::test]
async fn runs_the_owners_rules_on_each_pass() {
    let tk = kernel().await;
    add(
        &tk,
        1,
        "export default { name: 'Big', check(ctx) { for (const p of ctx.positions) if (p.qty > 1) ctx.alert(`big ${p.symbol} ${p.accountLabel}`, { key: p.symbol }) } }",
    )
    .await;
    tk.enable(ID).await.unwrap();
    let e = broken_after(&tk, pass(1_000)).await;
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0]["rule_id"], "custom");
    assert_eq!(e[0]["alert_key"], "custom:1:BTC-USDT-SWAP");
    assert_eq!(e[0]["msg_key"], "custom");
    assert_eq!(e[0]["params"]["text"], "big BTC-USDT-SWAP Main");
    // Once per key.
    assert!(broken_after(&tk, pass(2_000)).await.is_empty());
    let engines = tk.services_of::<dyn RuleEngine>();
    assert_eq!(engines[0].1.rules()[0].name, "rule 1");
    // Off: nothing runs.
    tk.disable(ID).await.unwrap();
    assert!(broken_after(&tk, pass(9_000_000)).await.is_empty());
}

#[tokio::test]
async fn a_failing_rule_is_turned_off() {
    let tk = kernel().await;
    add(&tk, 2, "export default { check(ctx) { ctx.nope.x } }").await;
    sqlx::query("UPDATE custom_rules SET failures = 9")
        .execute(tk.pool())
        .await
        .unwrap();
    tk.enable(ID).await.unwrap();
    let e = broken_after(&tk, pass(5)).await;
    assert_eq!(e.len(), 1);
    assert!(e[0]["params"]["text"].as_str().unwrap().contains("已停用"));
    let on: i64 = sqlx::query_scalar("SELECT enabled FROM custom_rules WHERE id = 2")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(on, 0);
}
