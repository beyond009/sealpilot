//! Event bus: broadcast, waterfall, ask, durability and replay, JSON bridging, permission checks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sealpilot_kernel::events::{
    AlertRender, CheckinSaved, DayClosed, Dir, SettingsChanged, TradeStopPrice,
};
use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FnPlugin};
use sealpilot_kernel::{KernelError, Plugin};
use serde_json::json;

fn day(d: &str) -> DayClosed {
    DayClosed {
        day: d.into(),
        tz: "UTC".into(),
    }
}

fn recorder(id: &str, seen: Arc<Mutex<Vec<String>>>) -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml(id, "[events]\nlisten = [\"day.closed@1\"]"),
        move |ctx, _| {
            let seen = seen.clone();
            Box::pin(async move {
                ctx.on::<DayClosed>(move |ctx, ev| {
                    let seen = seen.clone();
                    Box::pin(async move {
                        seen.lock()
                            .unwrap()
                            .push(format!("{}:{}", ctx.id(), ev.day))
                    })
                })?;
                Ok(())
            })
        },
    )
}

#[tokio::test]
async fn parallel_reaches_every_listener_and_stops_after_disable() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tk = test_kernel()
        .plugin(recorder("acme.a", seen.clone()))
        .plugin(recorder("acme.b", seen.clone()))
        .start()
        .await
        .unwrap();
    tk.enable("acme.a").await.unwrap();
    tk.enable("acme.b").await.unwrap();
    tk.parallel(day("d1")).await.unwrap();
    let mut got = seen.lock().unwrap().clone();
    got.sort();
    assert_eq!(got, vec!["acme.a:d1", "acme.b:d1"]);
    tk.disable("acme.a").await.unwrap();
    tk.parallel(day("d2")).await.unwrap();
    assert_eq!(seen.lock().unwrap().last().unwrap(), "acme.b:d2");
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn emit_returns_before_slow_listeners_and_timeouts_are_isolated() {
    let done = Arc::new(AtomicUsize::new(0));
    let d = done.clone();
    let p = FnPlugin::new(
        &manifest_toml("acme.slow", "[events]\nlisten = [\"day.closed@1\"]"),
        move |ctx, _| {
            let d = d.clone();
            Box::pin(async move {
                ctx.on::<DayClosed>(move |_, ev| {
                    let d = d.clone();
                    Box::pin(async move {
                        if ev.day == "hang" {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                        }
                        d.fetch_add(1, Ordering::SeqCst);
                    })
                })?;
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .plugin(p)
        .limits(|l| l.listener_timeout = Duration::from_millis(50))
        .start()
        .await
        .unwrap();
    tk.enable("acme.slow").await.unwrap();
    let t = std::time::Instant::now();
    tk.emit(day("hang")).await.unwrap();
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "emit does not wait for the 60 s listener"
    );
    tk.parallel(day("hang")).await.unwrap();
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "parallel waits only up to the timeout"
    );
    tk.parallel(day("ok")).await.unwrap();
    assert_eq!(done.load(Ordering::SeqCst), 1);
    let k = tk.kernel.clone();
    assert!(eventually(Duration::from_secs(1), || k.live_tasks("acme.slow") == 0).await);
}

#[tokio::test]
async fn waterfall_runs_by_prio_with_stop_and_failure_fallback() {
    let step = |id: &str, prio: i32, tag: &'static str, mode: &'static str| {
        FnPlugin::new(
            &manifest_toml(id, "[events]\nwaterfall = [\"alert.render@1\"]"),
            move |ctx, _| {
                Box::pin(async move {
                    ctx.waterfall::<AlertRender>(prio, move |_, mut v, next| {
                        Box::pin(async move {
                            match mode {
                                "panic" => panic!("step bug"),
                                "error" => anyhow::bail!("step error"),
                                _ => {}
                            }
                            v.text.push_str(tag);
                            Ok(if mode == "stop" {
                                next.stop(v)
                            } else {
                                next.pass(v)
                            })
                        })
                    })?;
                    Ok(())
                })
            },
        )
    };
    let tk = test_kernel()
        .plugin(step("acme.late", 30, "C", "pass"))
        .plugin(step("acme.early", 10, "A", "pass"))
        .plugin(step("acme.mid", 20, "B", "pass"))
        .plugin(step("acme.broken", 15, "X", "panic"))
        .plugin(step("acme.erring", 16, "Y", "error"))
        .plugin(step("acme.stopper", 25, "S", "stop"))
        .start()
        .await
        .unwrap();
    for id in [
        "acme.late",
        "acme.early",
        "acme.mid",
        "acme.broken",
        "acme.erring",
    ] {
        tk.enable(id).await.unwrap();
    }
    let ev = || AlertRender {
        text: String::new(),
        lang: "en".into(),
        context: json!({}),
    };
    assert_eq!(
        tk.run_waterfall(ev()).await.unwrap().text,
        "ABC",
        "failed steps are skipped"
    );
    tk.enable("acme.stopper").await.unwrap();
    assert_eq!(
        tk.run_waterfall(ev()).await.unwrap().text,
        "ABS",
        "stop ends the waterfall"
    );
    tk.disable("acme.early").await.unwrap();
    assert_eq!(tk.run_waterfall(ev()).await.unwrap().text, "BS");
}

#[tokio::test]
async fn ask_takes_the_first_answer_by_prio() {
    let answerer = |id: &str, prio: i32, ans: Option<f64>| {
        FnPlugin::new(
            &manifest_toml(id, "[events]\nanswer = [\"trade.stop_price@1\"]"),
            move |ctx, _| {
                Box::pin(async move {
                    ctx.answer::<TradeStopPrice>(prio, move |_, _| Box::pin(async move { ans }))
                })
            },
        )
    };
    let asker = FnPlugin::new(
        &manifest_toml("acme.asker", "[events]\nemit = [\"trade.stop_price@1\"]"),
        |ctx, _| {
            Box::pin(async move {
                let q = TradeStopPrice {
                    account: 1,
                    key: "k".into(),
                    opened_ms: 0,
                    base: Some("BTC".into()),
                    dir: Some(Dir::Long),
                };
                assert_eq!(ctx.ask(q).await?, Some(42.0));
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .plugin(answerer("acme.cover", 30, Some(99.0)))
        .plugin(answerer("acme.journal", 10, None))
        .plugin(answerer("acme.plans", 20, Some(42.0)))
        .plugin(asker)
        .start()
        .await
        .unwrap();
    let q = || TradeStopPrice {
        account: 1,
        key: "k".into(),
        opened_ms: 0,
        base: None,
        dir: None,
    };
    assert_eq!(tk.ask(q()).await.unwrap(), None);
    for id in ["acme.cover", "acme.journal", "acme.plans"] {
        tk.enable(id).await.unwrap();
    }
    assert_eq!(tk.ask(q()).await.unwrap(), Some(42.0));
    tk.enable("acme.asker").await.unwrap();
    tk.disable("acme.plans").await.unwrap();
    assert_eq!(tk.ask(q()).await.unwrap(), Some(99.0));
}

#[tokio::test]
async fn durable_events_are_logged_and_replayed_from_the_cursor() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let p = FnPlugin::new(
        &manifest_toml("acme.d", "[events]\nlisten = [\"checkin.saved@1\"]"),
        move |ctx, _| {
            let s = s.clone();
            Box::pin(async move {
                ctx.on::<CheckinSaved>(move |_, ev| {
                    let s = s.clone();
                    Box::pin(async move { s.lock().unwrap().push(ev.day.clone()) })
                })?;
                Ok(())
            })
        },
    );
    let tk = test_kernel().plugin(p).start().await.unwrap();
    // Emitted while the plugin is off: only logged.
    tk.emit(CheckinSaved { day: "d1".into() }).await.unwrap();
    tk.emit(CheckinSaved { day: "d2".into() }).await.unwrap();
    let logged: Vec<(i64, String, i64)> =
        sqlx::query_as("SELECT seq, type, version FROM kernel_event_log ORDER BY seq")
            .fetch_all(tk.pool())
            .await
            .unwrap();
    assert_eq!(logged.len(), 2);
    assert_eq!((logged[0].1.as_str(), logged[0].2), ("checkin.saved", 1));

    tk.enable("acme.d").await.unwrap();
    tk.parallel(CheckinSaved { day: "d3".into() })
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec!["d3"]);
    let cursor: i64 =
        sqlx::query_scalar("SELECT seq FROM kernel_event_cursor WHERE plugin = 'acme.d'")
            .fetch_one(tk.pool())
            .await
            .unwrap();
    assert_eq!(cursor, 3);

    // Replay from 0 delivers the history in order; from the cursor delivers nothing new.
    let ctx_seen = seen.clone();
    ctx_seen.lock().unwrap().clear();
    let replayer = FnPlugin::new(
        &manifest_toml("acme.r", "[events]\nlisten = [\"checkin.saved@1\"]"),
        move |ctx, _| {
            let s = ctx_seen.clone();
            Box::pin(async move {
                let s2 = s.clone();
                ctx.on::<CheckinSaved>(move |_, ev| {
                    let s = s2.clone();
                    Box::pin(async move { s.lock().unwrap().push(format!("r:{}", ev.day)) })
                })?;
                assert_eq!(ctx.replay::<CheckinSaved>(Some(0)).await?, 3);
                assert_eq!(ctx.replay::<CheckinSaved>(None).await?, 0);
                Ok(())
            })
        },
    );
    tk.register(replayer, sealpilot_kernel::Trust::Official)
        .await
        .unwrap();
    tk.enable("acme.r").await.unwrap();
    assert_eq!(*seen.lock().unwrap(), vec!["r:d1", "r:d2", "r:d3"]);
}

#[tokio::test]
async fn emitting_or_listening_without_the_manifest_is_denied_and_audited() {
    let p = FnPlugin::new(&manifest_toml("acme.rogue", ""), |ctx, _| {
        Box::pin(async move {
            let e = ctx
                .emit(CheckinSaved { day: "x".into() })
                .await
                .unwrap_err();
            assert!(KernelError::is_permission_denied(&e));
            let e = ctx.on::<DayClosed>(|_, _| Box::pin(async {})).unwrap_err();
            assert!(KernelError::is_permission_denied(&e));
            let e = ctx
                .waterfall::<AlertRender>(0, |_, v, next| Box::pin(async move { Ok(next.pass(v)) }))
                .unwrap_err();
            assert!(KernelError::is_permission_denied(&e));
            let e = ctx
                .answer::<TradeStopPrice>(0, |_, _| Box::pin(async { None }))
                .unwrap_err();
            assert!(KernelError::is_permission_denied(&e));
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.rogue").await.unwrap();
    let log = tk.audit_log(Some("acme.rogue"), 10).await.unwrap();
    let perms: Vec<&str> = log
        .iter()
        .filter(|e| !e.ok)
        .map(|e| e.permission.as_str())
        .collect();
    for want in [
        "emit:checkin.saved@1",
        "listen:day.closed@1",
        "waterfall:alert.render@1",
        "answer:trade.stop_price@1",
    ] {
        assert!(perms.contains(&want), "missing {want} in {perms:?}");
    }
}

#[tokio::test]
async fn json_listeners_and_emitters_bridge_with_typed_ones() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let json_listener = FnPlugin::new(
        &manifest_toml("acme.json", "[events]\nlisten = [\"day.closed@1\"]"),
        move |ctx, _| {
            let s = s.clone();
            Box::pin(async move {
                ctx.on_json("day.closed", 1, move |_, v| {
                    let s = s.clone();
                    Box::pin(async move { s.lock().unwrap().push(format!("json:{}", v["day"])) })
                })?;
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .plugin(json_listener)
        .plugin(recorder("acme.typed", seen.clone()))
        .start()
        .await
        .unwrap();
    tk.enable("acme.json").await.unwrap();
    tk.enable("acme.typed").await.unwrap();
    tk.parallel(day("t1")).await.unwrap();
    tk.emit_json("day.closed", 1, false, json!({"day": "j1", "tz": "UTC"}))
        .await
        .unwrap();
    let k = tk.kernel.clone();
    assert!(
        eventually(Duration::from_secs(1), || seen.lock().unwrap().len() == 4
            && k.live_tasks("acme.json") == 0)
        .await
    );
    let mut got = seen.lock().unwrap().clone();
    got.sort();
    assert_eq!(
        got,
        vec![
            "acme.typed:j1",
            "acme.typed:t1",
            "json:\"j1\"",
            "json:\"t1\""
        ]
    );
}

#[tokio::test]
async fn configure_emits_settings_changed() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let watcher = FnPlugin::new(
        &manifest_toml("acme.w", "[events]\nlisten = [\"settings.changed@1\"]"),
        move |ctx, _| {
            let s = s.clone();
            Box::pin(async move {
                ctx.on::<SettingsChanged>(move |_, ev| {
                    let s = s.clone();
                    Box::pin(async move { s.lock().unwrap().push(ev.plugin.clone()) })
                })
            })
        },
    );
    let tk = test_kernel()
        .plugin(watcher)
        .plugin(recorder("acme.x", Default::default()))
        .start()
        .await
        .unwrap();
    tk.enable("acme.w").await.unwrap();
    tk.configure("acme.x", json!({"a": 1})).await.unwrap();
    assert!(
        eventually(Duration::from_secs(1), || seen.lock().unwrap().as_slice()
            == ["acme.x"])
        .await
    );
}

#[tokio::test]
async fn waterfall_values_flow_between_plugins() {
    let tk = test_kernel()
        .plugin(FnPlugin::new(
            &manifest_toml("acme.up", "[events]\nwaterfall = [\"alert.render@1\"]"),
            |ctx, _| {
                Box::pin(async move {
                    ctx.waterfall::<AlertRender>(0, |_, mut v, next| {
                        Box::pin(async move {
                            v.text = v.text.to_uppercase();
                            Ok(next.pass(v))
                        })
                    })
                })
            },
        ))
        .start()
        .await
        .unwrap();
    tk.enable("acme.up").await.unwrap();
    let out = tk
        .run_waterfall(AlertRender {
            text: "stop hit".into(),
            lang: "en".into(),
            context: json!({}),
        })
        .await;
    assert_eq!(out.unwrap().text, "STOP HIT");
}

#[tokio::test]
async fn subscribers_see_every_event_as_json() {
    let tk = test_kernel().start().await.unwrap();
    let mut rx = tk.subscribe();
    tk.emit(day("s1")).await.unwrap();
    tk.emit(CheckinSaved { day: "c1".into() }).await.unwrap();
    let wait = Duration::from_secs(5);
    let a = tokio::time::timeout(wait, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((a.event.as_str(), a.version), ("day.closed", 1));
    assert_eq!(a.payload, json!({"day": "s1", "tz": "UTC"}));
    assert!(a.seq.is_some(), "durable events carry their log seq");
    let b = tokio::time::timeout(wait, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b.event, "checkin.saved");
    tk.emit(sealpilot_kernel::events::SettingsChanged {
        plugin: "x.y".into(),
    })
    .await
    .unwrap();
    let c = tokio::time::timeout(wait, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((c.event.as_str(), c.seq), ("settings.changed", None));
}
