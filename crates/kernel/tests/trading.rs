//! Trading additions: WebSocket egress, exchange signing, `write:trades`, the trading events and `RuleSet@1`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use sealpilot_kernel::events::{AccountEvent, LivePass, RuleBroken, Severity};
use sealpilot_kernel::exchange::{HistFill, HistIncome, HistoryCursor, StreamEvent};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, TestKernel};
use sealpilot_kernel::{
    Ctx, KernelError, Manifest, Plugin, Result, SecretRef, SyncStatus, TradeWriter, Trust,
    SECRET_PLACEHOLDER,
};

fn holder(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

async fn with_ctx(id: &str, extra: &str) -> (TestKernel, Ctx) {
    let slot = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder(id, extra, slot.clone()))
        .start()
        .await
        .unwrap();
    tk.enable(id).await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    (tk, ctx)
}

fn kerr(e: &anyhow::Error) -> KernelError {
    KernelError::of(e)
        .cloned()
        .unwrap_or_else(|| panic!("not a kernel error: {e:#}"))
}

// ---- WebSocket egress ---------------------------------------------------------------------------------------

#[tokio::test]
async fn ws_egress_checks_scheme_host_and_addresses() {
    let (tk, ctx) = with_ctx("exchange.wstest", "[permissions]\nnet = [\"ws.okx.com\"]").await;
    tk.resolver.set("ws.okx.com", &["93.184.216.34"]);
    tk.resolver.set("evil.example.net", &["93.184.216.34"]);
    let ws = ctx.ws();

    let conn = ws
        .connect("wss://ws.okx.com:8443/ws/v5/private")
        .await
        .unwrap();
    assert_eq!(conn.host(), "ws.okx.com");
    let opened = tk.ws.opened();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].addrs[0].to_string(), "93.184.216.34:8443");
    drop(conn);

    for (url, want_denied) in [
        ("ws://ws.okx.com/ws", false),
        ("https://ws.okx.com/ws", false),
        ("wss://user:pw@ws.okx.com/ws", false),
        ("wss://evil.example.net/ws", true),
        ("wss://93.184.216.34/ws", true),
        ("wss://[::1]/ws", true),
    ] {
        let e = ws.connect(url).await.unwrap_err();
        match kerr(&e) {
            KernelError::PermissionDenied { .. } => assert!(want_denied, "{url}: {e}"),
            KernelError::EgressRefused(_) => assert!(!want_denied, "{url}: {e}"),
            other => panic!("{url}: {other}"),
        }
    }

    // A listed host that resolves to a private address is refused (DNS rebinding).
    tk.resolver.set("ws.okx.com", &["10.0.0.5"]);
    let e = ws.connect("wss://ws.okx.com/ws").await.unwrap_err();
    assert!(matches!(kerr(&e), KernelError::EgressRefused(_)));
    tk.resolver
        .set("ws.okx.com", &["93.184.216.34", "127.0.0.1"]);
    assert!(ws.connect("wss://ws.okx.com/ws").await.is_err());
    assert_eq!(
        tk.ws.opened().len(),
        1,
        "nothing refused reached the transport"
    );

    tk.flush_audit().await;
    let log = tk.audit_log(Some("exchange.wstest"), 50).await.unwrap();
    assert!(log.iter().any(|e| e.ok && e.permission == "net:ws.okx.com"));
    assert!(log
        .iter()
        .any(|e| !e.ok && e.permission == "net:evil.example.net"));
}

#[tokio::test]
async fn ws_login_frame_gets_the_passphrase_the_plugin_never_sees() {
    let (tk, ctx) = with_ctx(
        "exchange.wslogin",
        "[permissions]\nnet = [\"ws.okx.com\"]\nsecrets = [\"sign:exchange\"]",
    )
    .await;
    tk.resolver.set("ws.okx.com", &["93.184.216.34"]);
    tk.secrets.insert("exchange/7/passphrase", b"pa\"ss");
    tk.secrets.insert("exchange/7/key", b"PUBLICKEY\n");
    tk.secrets.insert("exchange/7/secret", b"TOPSECRET");
    tk.ws.script("ws.okx.com", |frame| {
        if frame.contains("login") {
            vec![r#"{"event":"login","code":"0"}"#.to_string()]
        } else {
            vec![]
        }
    });
    let vault = ctx.vault();
    assert_eq!(vault.exchange_key(7).await.unwrap(), "PUBLICKEY");
    let sig = vault
        .sign_hmac_sha256(&SecretRef::exchange(7, "secret"), b"msg")
        .await
        .unwrap();
    assert_eq!(sig, sealpilot_kernel::hmac_sha256(b"TOPSECRET", b"msg"));
    let sig512 = vault
        .sign_hmac_sha512(&SecretRef::exchange(7, "secret"), b"msg")
        .await
        .unwrap();
    assert_eq!(sig512.len(), 64);

    let mut conn = ctx
        .ws()
        .connect("wss://ws.okx.com/ws/v5/private")
        .await
        .unwrap();
    let template = format!(r#"{{"op":"login","args":[{{"passphrase":"{SECRET_PLACEHOLDER}"}}]}}"#);
    conn.send_with_secret(&template, &SecretRef::exchange(7, "passphrase"))
        .await
        .unwrap();
    let reply = conn.recv().await.unwrap().unwrap();
    assert!(
        format!("{reply:?}").starts_with("Text(["),
        "frames are never printed"
    );
    let frames = tk.ws.frames();
    assert_eq!(
        frames[0].1,
        r#"{"op":"login","args":[{"passphrase":"pa\"ss"}]}"#
    );

    // Only the placeholder, exactly once.
    assert!(conn
        .send_with_secret("{}", &SecretRef::exchange(7, "passphrase"))
        .await
        .is_err());
    // Another account's secret by path, or an LLM key, is refused for a plugin without the grant for it.
    assert!(conn
        .send_with_secret(&template, &SecretRef::llm("openai"))
        .await
        .is_err());

    tk.flush_audit().await;
    let log = tk.audit_log(Some("exchange.wslogin"), 50).await.unwrap();
    let text = format!("{log:?}");
    assert!(!text.contains("TOPSECRET") && !text.contains("pa\\\"ss") && !text.contains("pa\"ss"));
}

#[tokio::test]
async fn adapters_cannot_sign_or_read_keys_without_the_grant() {
    let (tk, ctx) = with_ctx("exchange.nogrant", "[permissions]\nnet = [\"ws.okx.com\"]").await;
    tk.resolver.set("ws.okx.com", &["93.184.216.34"]);
    tk.secrets.insert("exchange/1/secret", b"S");
    tk.secrets.insert("exchange/1/key", b"K");
    tk.secrets.insert("exchange/1/passphrase", b"P");
    let v = ctx.vault();
    for e in [
        v.sign_hmac_sha512(&SecretRef::exchange(1, "secret"), b"m")
            .await
            .map(|_| ())
            .unwrap_err(),
        v.exchange_key(1).await.map(|_| ()).unwrap_err(),
    ] {
        assert!(
            matches!(kerr(&e), KernelError::PermissionDenied { .. }),
            "{e}"
        );
    }
    let mut conn = ctx.ws().connect("wss://ws.okx.com/ws").await.unwrap();
    let e = conn
        .send_with_secret(SECRET_PLACEHOLDER, &SecretRef::exchange(1, "passphrase"))
        .await
        .unwrap_err();
    assert!(matches!(kerr(&e), KernelError::PermissionDenied { .. }));
    assert!(tk.ws.frames().is_empty());
}

// ---- write:trades -------------------------------------------------------------------------------------------

#[test]
fn write_trades_is_for_the_official_history_sync_only() {
    let toml = |id: &str| manifest_toml(id, "[permissions]\nwrite = [\"trades\"]");
    let sync = Manifest::parse(&toml("sync.history")).unwrap();
    assert!(sync.check_trust(Trust::Official).is_ok());
    // The official file import is the only other writer.
    let import = Manifest::parse(&toml("import.csv")).unwrap();
    assert!(import.check_trust(Trust::Official).is_ok());
    assert!(Manifest::parse(&toml("export.reports"))
        .unwrap()
        .check_trust(Trust::Official)
        .is_err());
    let other = Manifest::parse(&toml("sealpilot.importer")).unwrap();
    assert!(other.check_trust(Trust::Official).is_err());
    let mut dev = toml("acme.history");
    dev = dev.replace("kind = \"builtin\"", "kind = \"wasm\"");
    if let Ok(m) = Manifest::parse(&dev) {
        assert!(m.check_trust(Trust::Developer).is_err());
        assert!(m.check_trust(Trust::Reviewed).is_err());
    }
    // The prefixes are reserved too.
    for id in ["sync.history", "import.csv", "export.mine"] {
        let fake = Manifest::parse(&manifest_toml(id, "").replace("builtin", "wasm"));
        if let Ok(m) = fake {
            assert!(m.check_trust(Trust::Developer).is_err(), "{id}");
        }
    }
}

#[derive(Default)]
struct MemWriter {
    fills: Mutex<Vec<HistFill>>,
}

#[async_trait]
impl TradeWriter for MemWriter {
    async fn cursor(&self, _: i64, _: &str) -> Result<HistoryCursor> {
        Ok(HistoryCursor::default())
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
        Ok(rows.len())
    }
    async fn fills(&self, _: i64) -> Result<Vec<HistFill>> {
        Ok(self.fills.lock().unwrap().clone())
    }
    async fn income(&self, _: i64) -> Result<Vec<HistIncome>> {
        Ok(vec![])
    }
    async fn trips(&self, _: i64, _: Option<&str>) -> Result<Vec<serde_json::Value>> {
        Ok(vec![])
    }
    async fn save_trips(&self, _: i64, _: &str, _: &[serde_json::Value], _: bool) -> Result<()> {
        Ok(())
    }
    async fn set_income_cursor(&self, _: i64, _: i64) -> Result<()> {
        Ok(())
    }
    async fn set_sync_status(&self, _: i64, _: &SyncStatus) -> Result<()> {
        Ok(())
    }
    async fn jobs(&self, _: i64) -> Result<Vec<sealpilot_kernel::HistoryJob>> {
        Ok(vec![])
    }
    async fn find_job(
        &self,
        _: i64,
        _: &str,
        _: i64,
        _: i64,
    ) -> Result<Option<sealpilot_kernel::HistoryJob>> {
        Ok(None)
    }
    async fn add_job(&self, _: &sealpilot_kernel::HistoryJob) -> Result<i64> {
        Ok(1)
    }
    async fn set_job(&self, _: i64, _: &str, _: Option<i64>) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn trade_writes_need_the_grant_and_are_audited() {
    let w = Arc::new(MemWriter::default());
    let a = Arc::new(Mutex::new(None));
    let b = Arc::new(Mutex::new(None));
    let tk = test_kernel()
        .plugin(holder(
            "sync.history",
            "[permissions]\nwrite = [\"trades\"]",
            a.clone(),
        ))
        .plugin(holder(
            "sealpilot.reader",
            "[permissions]\nread = [\"trades\"]",
            b.clone(),
        ))
        .trade_writer(w.clone())
        .start()
        .await
        .unwrap();
    tk.enable("sync.history").await.unwrap();
    tk.enable("sealpilot.reader").await.unwrap();
    let sync = a.lock().unwrap().clone().unwrap();
    let reader = b.lock().unwrap().clone().unwrap();
    let fill = HistFill {
        inst: "BTC-USDT-SWAP".into(),
        ts: 1,
        side: sealpilot_kernel::events::Side::Buy,
        pos_side: sealpilot_kernel::exchange::PosSide::Both,
        px: 100.0,
        qty: 1.0,
        fee: -0.05,
        realized: 0.0,
        maker: false,
        trade_id: "t1".into(),
        order_id: "o1".into(),
    };
    let new = sync
        .trade_writer()
        .insert_fills(1, std::slice::from_ref(&fill))
        .await
        .unwrap();
    assert_eq!(new.len(), 1);
    assert!(sync
        .trade_writer()
        .insert_fills(1, std::slice::from_ref(&fill))
        .await
        .unwrap()
        .is_empty());
    let e = reader
        .trade_writer()
        .insert_fills(1, &[fill])
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { ref permission, .. } if permission == "write:trades")
    );
    tk.flush_audit().await;
    let log = tk.audit_log(None, 50).await.unwrap();
    assert!(log
        .iter()
        .any(|e| e.ok && e.plugin == "sync.history" && e.permission == "write:trades"));
    assert!(log
        .iter()
        .any(|e| !e.ok && e.plugin == "sealpilot.reader" && e.permission == "write:trades"));
}

// ---- events -------------------------------------------------------------------------------------------------

#[tokio::test]
async fn trading_events_need_read_trades() {
    let heard = Arc::new(Mutex::new(Vec::<String>::new()));
    let h = heard.clone();
    let listener = FnPlugin::new(
        &manifest_toml(
            "rules.test",
            "[permissions]\nread = [\"trades\"]\n[events]\nlisten = [\"live.pass@1\", \"account.event@1\"]\nemit = [\"rule.broken@1\"]",
        ),
        move |ctx, _| {
            let h = h.clone();
            Box::pin(async move {
                let h1 = h.clone();
                ctx.on::<LivePass>(move |ctx, p| {
                    let h1 = h1.clone();
                    Box::pin(async move {
                        h1.lock().unwrap().push(format!("pass {}", p.ts));
                        let _ = ctx.emit(RuleBroken {
                            account: 1,
                            key: None,
                            rule_id: "daily_limit".into(),
                            severity: Severity::Breach,
                            message: "stop".into(),
                            alert_key: Some("daily_limit|1".into()),
                            ts: Some(p.ts),
                            detail: None,
                            msg_key: None,
                            params: None,
                            test: false,
                        })
                        .await;
                    })
                })?;
                ctx.on::<AccountEvent>(move |_, e| {
                    let h = h.clone();
                    Box::pin(async move {
                        h.lock().unwrap().push(format!("acct {}", e.account));
                    })
                })?;
                Ok(())
            })
        },
    );
    let deaf = FnPlugin::new(
        &manifest_toml("acme.deaf", "[events]\nlisten = [\"live.pass@1\"]"),
        |ctx, _| Box::pin(async move { ctx.on::<LivePass>(|_, _| Box::pin(async {})) }),
    );
    let tk = test_kernel()
        .plugin(listener)
        .plugin(deaf)
        .start()
        .await
        .unwrap();
    tk.enable("rules.test").await.unwrap();
    assert!(
        tk.enable("acme.deaf").await.is_err(),
        "live.pass needs read:trades"
    );
    let mut broken = tk.subscribe();
    tk.parallel(LivePass {
        ts: 42,
        ..Default::default()
    })
    .await
    .unwrap();
    tk.parallel(AccountEvent {
        account: 3,
        ts: 1,
        event: StreamEvent::RiskLevel {
            level: "MARGIN_CALL".into(),
        },
    })
    .await
    .unwrap();
    assert_eq!(*heard.lock().unwrap(), vec!["pass 42", "acct 3"]);
    let mut saw = false;
    while let Ok(e) = broken.try_recv() {
        if e.event == "rule.broken" {
            assert_eq!(e.payload["alert_key"], "daily_limit|1");
            saw = true;
        }
    }
    assert!(saw);
}

#[test]
fn old_events_still_parse() {
    let v = serde_json::json!({
        "account": 1, "key": null, "rule_id": "no_stop", "severity": "warn", "message": "m"
    });
    let r: RuleBroken = serde_json::from_value(v).unwrap();
    assert!(r.alert_key.is_none() && r.detail.is_none());
    let back = serde_json::to_value(&r).unwrap();
    assert!(back.get("alert_key").is_none());
}
