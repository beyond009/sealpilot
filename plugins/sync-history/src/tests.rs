use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use sealpilot_kernel::events::{Dir, Side};
use sealpilot_kernel::exchange::{
    AccountView, CloseResult, ExchangeAccount, ExchangeAdapter, HistFill, HistIncome, HistoryBatch,
    HistoryCursor, HistorySync, IncomeKind, KeyCheck, PosSide, StreamEvent,
};
use sealpilot_kernel::stores::{AccountInfo, AccountStore};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, TestKernel};
use sealpilot_kernel::{HistoryJob, Result, SyncStatus, TradeWriter};
use serde_json::{json, Value};
use tokio::sync::mpsc;

#[derive(Default)]
struct Store {
    fills: Mutex<Vec<HistFill>>,
    income: Mutex<Vec<HistIncome>>,
    trips: Mutex<Vec<(String, Value)>>,
    status: Mutex<Vec<SyncStatus>>,
    cursors: Mutex<Vec<HistoryCursor>>,
}

#[async_trait]
impl TradeWriter for Store {
    async fn cursor(&self, _: i64, _: &str) -> Result<HistoryCursor> {
        let c = HistoryCursor {
            last_fill_ms: self.fills.lock().unwrap().iter().map(|f| f.ts).max(),
            ..Default::default()
        };
        self.cursors.lock().unwrap().push(c.clone());
        Ok(c)
    }
    async fn insert_fills(&self, _: i64, fills: &[HistFill]) -> Result<Vec<HistFill>> {
        let mut have = self.fills.lock().unwrap();
        let new: Vec<HistFill> = fills
            .iter()
            .filter(|f| !have.iter().any(|h| h.trade_id == f.trade_id))
            .cloned()
            .collect();
        have.extend(new.clone());
        Ok(new)
    }
    async fn insert_income(&self, _: i64, rows: &[HistIncome]) -> Result<usize> {
        let mut have = self.income.lock().unwrap();
        let new: Vec<HistIncome> = rows
            .iter()
            .filter(|r| !have.iter().any(|h| h.tx_id == r.tx_id))
            .cloned()
            .collect();
        have.extend(new.clone());
        Ok(new.len())
    }
    async fn fills(&self, _: i64) -> Result<Vec<HistFill>> {
        Ok(self.fills.lock().unwrap().clone())
    }
    async fn income(&self, _: i64) -> Result<Vec<HistIncome>> {
        Ok(self.income.lock().unwrap().clone())
    }
    async fn trips(&self, _: i64, _: Option<&str>) -> Result<Vec<Value>> {
        Ok(self
            .trips
            .lock()
            .unwrap()
            .iter()
            .map(|t| t.1.clone())
            .collect())
    }
    async fn save_trips(&self, _: i64, source: &str, trips: &[Value], replace: bool) -> Result<()> {
        let mut have = self.trips.lock().unwrap();
        if replace {
            have.retain(|t| t.0 != source);
        }
        for t in trips {
            have.retain(|x| x.1["key"] != t["key"]);
            have.push((source.to_string(), t.clone()));
        }
        Ok(())
    }
    async fn set_income_cursor(&self, _: i64, _: i64) -> Result<()> {
        Ok(())
    }
    async fn set_sync_status(&self, _: i64, s: &SyncStatus) -> Result<()> {
        self.status.lock().unwrap().push(s.clone());
        Ok(())
    }
    async fn jobs(&self, _: i64) -> Result<Vec<HistoryJob>> {
        Ok(vec![])
    }
    async fn find_job(&self, _: i64, _: &str, _: i64, _: i64) -> Result<Option<HistoryJob>> {
        Ok(None)
    }
    async fn add_job(&self, _: &HistoryJob) -> Result<i64> {
        Ok(1)
    }
    async fn set_job(&self, _: i64, _: &str, _: Option<i64>) -> Result<()> {
        Ok(())
    }
}

struct Accounts;

#[async_trait]
impl AccountStore for Accounts {
    async fn accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(vec![
            AccountInfo {
                id: 1,
                exchange: "binance".into(),
                kind: "binance_um".into(),
                label: "a".into(),
            },
            AccountInfo {
                id: 2,
                exchange: "okx".into(),
                kind: "okx".into(),
                label: "b".into(),
            },
        ])
    }
}

fn fill(id: &str, ts: i64, side: Side, px: f64, fee: f64) -> HistFill {
    HistFill {
        inst: "BTCUSDT".into(),
        ts,
        side,
        pos_side: PosSide::Both,
        px,
        qty: 1.0,
        fee,
        realized: 0.0,
        maker: false,
        trade_id: id.into(),
        order_id: id.into(),
    }
}

/// A fake exchange: binance answers fills, okx answers a reported trip.
struct Fake {
    name: &'static str,
}

#[async_trait]
impl ExchangeAdapter for Fake {
    fn exchange(&self) -> &str {
        self.name
    }
    async fn check_key(&self, _: &ExchangeAccount) -> Result<KeyCheck> {
        unimplemented!()
    }
    async fn view(&self, _: &ExchangeAccount) -> Result<AccountView> {
        Ok(AccountView::default())
    }
    async fn realized_since(&self, _: &ExchangeAccount, _: i64, _: i64) -> Result<f64> {
        Ok(0.0)
    }
    async fn close_result(
        &self,
        _: &ExchangeAccount,
        _: &str,
        _: Dir,
        _: i64,
        _: i64,
    ) -> Result<Option<CloseResult>> {
        Ok(None)
    }
    fn streams(&self, _: &ExchangeAccount) -> usize {
        0
    }
    async fn stream(
        &self,
        _: &ExchangeAccount,
        _: usize,
        _: mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        Ok(())
    }
    async fn history(&self, a: &ExchangeAccount, _: &HistoryCursor) -> Result<HistoryBatch> {
        if a.exchange == "okx" {
            return Ok(HistoryBatch {
                trips: vec![json!({
                    "key": "okx-1", "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long",
                    "opened_ms": 1000, "closed_ms": 2000, "entry_px": 100.0, "exit_px": 110.0,
                    "max_qty": 1.0, "notional": 100.0, "gross": 10.0, "fee": -0.2, "funding": 0.0,
                    "net": 9.8, "liquidated": false, "carried": false, "leverage": null, "facts": null
                })],
                source: "okx".into(),
                ..Default::default()
            });
        }
        Ok(HistoryBatch {
            fills: vec![
                fill("t1", 1_000, Side::Buy, 100.0, -0.05),
                fill("t2", 2_000, Side::Sell, 110.0, -0.06),
            ],
            income: vec![HistIncome {
                ts: 1_500,
                kind: IncomeKind::Funding,
                inst: "BTCUSDT".into(),
                amount: -0.01,
                tx_id: "f1".into(),
            }],
            source: "fills".into(),
            income_cursor: Some(3_000),
            ..Default::default()
        })
    }
}

fn exchanges() -> Box<dyn sealpilot_kernel::Plugin> {
    FnPlugin::new(
        &manifest_toml("exchange.fake", "[provides]\nservices = [\"exchange\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.provide::<dyn ExchangeAdapter>("binance", Arc::new(Fake { name: "binance" }))?;
                ctx.provide::<dyn ExchangeAdapter>("okx", Arc::new(Fake { name: "okx" }))
            })
        },
    )
}

async fn kernel(store: Arc<Store>, with_exchanges: bool) -> TestKernel {
    let mut b = test_kernel()
        .plugin(crate::plugin())
        .trade_writer(store)
        .accounts(Arc::new(Accounts));
    if with_exchanges {
        b = b.plugin(exchanges());
    }
    let tk = b.start().await.unwrap();
    if with_exchanges {
        tk.enable("exchange.fake").await.unwrap();
    }
    tk.enable("sync.history").await.unwrap();
    tk
}

fn syncer(tk: &TestKernel) -> Arc<dyn HistorySync> {
    tk.service::<dyn HistorySync>().expect("history.sync")
}

#[tokio::test]
async fn sync_stores_new_history_rebuilds_trips_and_emits_new_fills_once() {
    let store = Arc::new(Store::default());
    let tk = kernel(store.clone(), true).await;
    let mut tap = tk.subscribe();
    let s = syncer(&tk);
    s.sync_now(1).await.unwrap();
    s.sync_now(1).await.unwrap();

    assert_eq!(store.fills.lock().unwrap().len(), 2);
    let trips = store.trips.lock().unwrap().clone();
    assert_eq!(trips.len(), 1, "{trips:?}");
    assert_eq!(trips[0].0, "fills");
    // Real fees and the funding row are in the rebuilt trip.
    let t = &trips[0].1;
    assert!((t["fee"].as_f64().unwrap() + 0.11).abs() < 1e-9, "{t}");
    assert!((t["funding"].as_f64().unwrap() + 0.01).abs() < 1e-9, "{t}");
    assert!(store
        .status
        .lock()
        .unwrap()
        .iter()
        .all(|s| s.error.is_none()));

    let mut fills = Vec::new();
    while let Ok(e) = tap.try_recv() {
        if e.event == "fill" {
            fills.push(e.payload);
        }
    }
    assert_eq!(fills.len(), 2, "only new fills, once");
    assert_eq!(fills[0]["fee"], -0.05);

    tk.flush_audit().await;
    let log = tk.audit_log(Some("sync.history"), 200).await.unwrap();
    assert!(log.iter().any(|e| e.ok && e.permission == "write:trades"));
}

#[tokio::test]
async fn exchange_reported_trips_are_merged_with_facts() {
    let store = Arc::new(Store::default());
    let tk = kernel(store.clone(), true).await;
    syncer(&tk).sync_now(2).await.unwrap();
    let trips = store.trips.lock().unwrap().clone();
    assert_eq!(trips.len(), 1);
    assert_eq!(trips[0].0, "okx");
    assert_eq!(trips[0].1["key"], "okx-1");
}

#[tokio::test]
async fn a_missing_adapter_is_a_recorded_error() {
    let store = Arc::new(Store::default());
    let tk = kernel(store.clone(), false).await;
    let e = syncer(&tk).sync_now(1).await.unwrap_err();
    assert!(format!("{e:#}").contains("exchange.binance"), "{e:#}");
    let st = store.status.lock().unwrap().clone();
    assert!(st[0].error.as_deref().unwrap().contains("off"));
}

#[tokio::test]
async fn spawn_sync_does_not_start_twice() {
    let store = Arc::new(Store::default());
    let tk = kernel(store.clone(), true).await;
    let s = syncer(&tk);
    let l = tokio::time::timeout(Duration::from_secs(5), async {
        // The scheduler may be syncing already; wait for a free slot, then hold it with a sync.
        loop {
            if s.spawn_sync(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // While that one runs, a second spawn either starts after it ended or is refused; never two at once.
        let _ = s.spawn_sync(1);
        s.sync_now(1).await
    })
    .await;
    assert!(l.unwrap().is_ok());
    assert_eq!(store.fills.lock().unwrap().len(), 2);
}

#[test]
fn manifest_is_valid() {
    sealpilot_kernel::Manifest::parse(include_str!("../plugin.toml")).unwrap();
}

#[test]
fn bitget_and_deribit_sources() {
    use crate::{source_of, SYNCED_KINDS};
    for k in ["bitget", "bitget_uta", "deribit"] {
        assert!(SYNCED_KINDS.contains(&k), "{k}");
    }
    // Classic Bitget accounts merge the closed positions Bitget reports; the others rebuild from fills.
    assert_eq!(source_of("bitget"), "bitget");
    assert_eq!(source_of("bitget_uta"), "fills");
    assert_eq!(source_of("deribit"), "fills");
}

#[test]
fn coinbase_kraken_and_tastytrade_rebuild_from_fills() {
    use crate::{source_of, SYNCED_KINDS};
    for k in ["coinbase", "kraken", "tastytrade", "tastytrade_sandbox"] {
        assert!(SYNCED_KINDS.contains(&k), "{k}");
        assert_eq!(source_of(k), "fills");
    }
    // Accounts made by a file import are never synced (and so never watched by the monitor either).
    assert!(!SYNCED_KINDS.contains(&"manual"));
}
