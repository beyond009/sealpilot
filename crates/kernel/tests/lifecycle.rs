//! Lifecycle: registration, enable/disable/configure, dependency gating, failure isolation and auto-disable.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin};
use sealpilot_kernel::{
    builtin, manifest, BoxFuture, Ctx, Kernel, KernelConfig, KernelError, Manifest, Plugin,
    PluginState, Service, Trust,
};
use serde_json::{json, Value};

trait Clock: Send + Sync {
    fn now(&self) -> i64;
}
impl Service for dyn Clock {
    const NAME: &'static str = "clock";
}
struct Fixed(i64);
impl Clock for Fixed {
    fn now(&self) -> i64 {
        self.0
    }
}

// A built-in registered through linkme, with its manifest embedded by `manifest!`.
struct Fixture;
impl Plugin for Fixture {
    fn manifest(&self) -> &'static Manifest {
        manifest!("tests/fixtures/plugin.toml")
    }
    fn apply<'a>(
        &'a self,
        ctx: Ctx,
        _config: Value,
    ) -> BoxFuture<'a, sealpilot_kernel::Result<()>> {
        Box::pin(async move {
            ctx.on::<sealpilot_kernel::events::DayClosed>(|_, _| Box::pin(async {}))?;
            Ok(())
        })
    }
}
builtin!(|| Box::new(Fixture));

sealpilot_kernel::assert_manifest!("tests/fixtures/plugin.toml");

fn noop(id: &str, extra: &str) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), |_, _| Box::pin(async { Ok(()) }))
}

#[tokio::test]
async fn builtin_slice_and_manifest_macro() {
    let (pool, path) = sealpilot_kernel::testing::temp_pool().await.unwrap();
    let mut cfg = KernelConfig::new(pool);
    cfg.include_builtin = true;
    let k = Kernel::start(cfg).await.unwrap();
    let st = k.status();
    let f = st
        .iter()
        .find(|s| s.id == "kernel.fixture")
        .expect("built-in registered");
    assert_eq!(f.name.get("zh"), "测试插件");
    assert_eq!(f.state, PluginState::Active, "default = on starts it");
    assert_eq!(f.trust, Trust::Official);
    assert_eq!(k.handlers("kernel.fixture"), 1);
    k.shutdown().await;
    assert_eq!(k.live_effects("kernel.fixture"), 0);
    drop(k);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn enable_disable_and_states() {
    let tk = test_kernel()
        .plugin(noop("acme.a", ""))
        .start()
        .await
        .unwrap();
    assert_eq!(
        tk.state_of("acme.a"),
        Some(PluginState::Resolved),
        "default off"
    );
    tk.enable("acme.a").await.unwrap();
    assert_eq!(tk.state_of("acme.a"), Some(PluginState::Active));
    tk.disable("acme.a").await.unwrap();
    assert_eq!(tk.state_of("acme.a"), Some(PluginState::Stopped));
    let err = tk.enable("acme.nope").await.unwrap_err();
    assert!(matches!(
        KernelError::of(&err),
        Some(KernelError::UnknownPlugin(_))
    ));
}

#[tokio::test]
async fn enabled_state_and_config_persist_across_restart() {
    let (pool, path) = sealpilot_kernel::testing::temp_pool().await.unwrap();
    let start = |pool| async move {
        let mut cfg = KernelConfig::new(pool);
        cfg.include_builtin = false;
        cfg.plugins = vec![noop("acme.a", ""), noop("acme.b", "default = \"on\"")];
        Kernel::start(cfg).await.unwrap()
    };
    let k = start(pool.clone()).await;
    assert_eq!(k.state_of("acme.b"), Some(PluginState::Active));
    k.enable("acme.a").await.unwrap();
    k.configure("acme.a", json!({"x": 1})).await.unwrap();
    k.disable("acme.b").await.unwrap();
    k.shutdown().await;
    drop(k);
    let k = start(pool).await;
    assert_eq!(k.state_of("acme.a"), Some(PluginState::Active));
    assert_eq!(k.config("acme.a"), Some(json!({"x": 1})));
    assert_eq!(
        k.state_of("acme.b"),
        Some(PluginState::Resolved),
        "disabled stays disabled"
    );
    drop(k);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn configure_reapplies_on_a_fresh_scope() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let s = seen.clone();
    let p = FnPlugin::new(&manifest_toml("acme.c", ""), move |ctx, cfg| {
        let s = s.clone();
        Box::pin(async move {
            s.lock().unwrap().push(cfg.clone());
            let s2 = s.clone();
            ctx.effect(|| Ok(()), move |_| s2.lock().unwrap().push(json!("undone")))?;
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.c").await.unwrap();
    tk.configure("acme.c", json!({"v": 2})).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![json!({}), json!("undone"), json!({"v": 2})]
    );
    assert_eq!(tk.live_effects("acme.c"), 2, "in-flight guard + one effect");
    // Not running: stored only.
    tk.disable("acme.c").await.unwrap();
    tk.configure("acme.c", json!({"v": 3})).await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), 4);
    assert_eq!(tk.config("acme.c"), Some(json!({"v": 3})));
}

fn clock_provider(id: &str) -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml(id, "[provides]\nservices = [\"clock\"]"),
        |ctx, _| Box::pin(async move { ctx.provide::<dyn Clock>("main", Arc::new(Fixed(7))) }),
    )
}

fn clock_user(id: &str, applies: Arc<AtomicUsize>) -> Box<dyn Plugin> {
    FnPlugin::new(
        &manifest_toml(id, "[inject]\nrequired = [\"clock\"]"),
        move |ctx, _| {
            let applies = applies.clone();
            Box::pin(async move {
                let clock = ctx.get::<dyn Clock>().expect("gated on clock");
                assert_eq!(clock.now(), 7);
                applies.fetch_add(1, Ordering::SeqCst);
                ctx.spawn(std::future::pending());
                Ok(())
            })
        },
    )
}

#[tokio::test]
async fn dependency_gating_and_provider_loss() {
    let applies = Arc::new(AtomicUsize::new(0));
    let tk = test_kernel()
        .plugin(clock_provider("acme.clock"))
        .plugin(clock_user("acme.user", applies.clone()))
        .start()
        .await
        .unwrap();
    tk.enable("acme.user").await.unwrap();
    assert_eq!(
        tk.state_of("acme.user"),
        Some(PluginState::Waiting {
            missing: vec!["clock".into()]
        })
    );
    assert_eq!(applies.load(Ordering::SeqCst), 0);

    tk.enable("acme.clock").await.unwrap();
    assert_eq!(tk.state_of("acme.user"), Some(PluginState::Active));
    assert_eq!(applies.load(Ordering::SeqCst), 1);
    assert_eq!(tk.live_tasks("acme.user"), 1);

    tk.disable("acme.clock").await.unwrap();
    assert!(matches!(
        tk.state_of("acme.user"),
        Some(PluginState::Waiting { .. })
    ));
    assert!(tk.settle().await, "the dependent's task was aborted");
    assert_eq!(tk.footprint("acme.user").effects, 0);

    tk.enable("acme.clock").await.unwrap();
    assert_eq!(tk.state_of("acme.user"), Some(PluginState::Active));
    assert_eq!(
        applies.load(Ordering::SeqCst),
        2,
        "re-applied when the provider returned"
    );
}

#[tokio::test]
async fn app_provided_services_gate_too() {
    let applies = Arc::new(AtomicUsize::new(0));
    let tk = test_kernel()
        .plugin(clock_user("acme.user", applies.clone()))
        .start()
        .await
        .unwrap();
    tk.enable("acme.user").await.unwrap();
    tk.provide::<dyn Clock>("app", Arc::new(Fixed(7))).unwrap();
    tk.settle().await;
    assert_eq!(tk.state_of("acme.user"), Some(PluginState::Active));
    assert!(tk.withdraw::<dyn Clock>("app").await);
    assert!(matches!(
        tk.state_of("acme.user"),
        Some(PluginState::Waiting { .. })
    ));
    assert!(tk.settle().await);
    assert_eq!(tk.live_tasks("acme.user"), 0);
}

#[tokio::test]
async fn apply_panic_and_error_are_contained() {
    let panicky = FnPlugin::new(&manifest_toml("acme.panic", ""), |ctx, _| {
        Box::pin(async move {
            ctx.effect(|| Ok(()), |_| {})?;
            ctx.spawn(std::future::pending());
            panic!("boom in apply");
        })
    });
    let failing = FnPlugin::new(&manifest_toml("acme.err", ""), |_, _| {
        Box::pin(async { anyhow::bail!("no config") })
    });
    let tk = test_kernel()
        .plugin(panicky)
        .plugin(failing)
        .start()
        .await
        .unwrap();
    let err = tk.enable("acme.panic").await.unwrap_err();
    assert!(err.to_string().contains("boom in apply"), "{err}");
    assert!(matches!(
        tk.state_of("acme.panic"),
        Some(PluginState::Failed { .. })
    ));
    assert!(tk.settle().await);
    assert!(
        tk.footprint("acme.panic").is_empty(),
        "{:?}",
        tk.footprint("acme.panic")
    );
    let err = tk.enable("acme.err").await.unwrap_err();
    assert!(err.to_string().contains("no config"));
}

#[tokio::test]
async fn apply_timeout_fails_the_plugin() {
    let slow = FnPlugin::new(&manifest_toml("acme.slow", ""), |_, _| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(())
        })
    });
    let tk = test_kernel()
        .plugin(slow)
        .limits(|l| l.apply_timeout = Duration::from_millis(50))
        .start()
        .await
        .unwrap();
    let err = tk.enable("acme.slow").await.unwrap_err();
    assert!(err.to_string().contains("timed out"));
}

#[tokio::test]
async fn failed_apply_is_retried_until_three_failures_auto_disable() {
    let tries = Arc::new(AtomicUsize::new(0));
    let t = tries.clone();
    let p = FnPlugin::new(&manifest_toml("acme.flaky", ""), move |_, _| {
        t.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { anyhow::bail!("nope") })
    });
    let tk = test_kernel()
        .plugin(p)
        .limits(|l| l.retry_delay = Duration::from_millis(20))
        .start()
        .await
        .unwrap();
    assert!(tk.enable("acme.flaky").await.is_err());
    let k = tk.kernel.clone();
    assert!(
        sealpilot_kernel::testing::eventually(Duration::from_secs(3), || {
            k.status()
                .iter()
                .any(|s| s.id == "acme.flaky" && s.auto_disabled)
        })
        .await
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        tries.load(Ordering::SeqCst),
        3,
        "retried twice, then disabled"
    );
    let st = tk
        .status()
        .into_iter()
        .find(|s| s.id == "acme.flaky")
        .unwrap();
    assert!(!st.enabled);
    assert_eq!(st.recent_failures, 3);
    // A manual enable starts a fresh window.
    assert!(tk.enable("acme.flaky").await.is_err());
    let st = tk
        .status()
        .into_iter()
        .find(|s| s.id == "acme.flaky")
        .unwrap();
    assert!(st.enabled && !st.auto_disabled && st.recent_failures == 1);
    tk.disable("acme.flaky").await.unwrap();
}

#[tokio::test]
async fn listener_panics_auto_disable_after_three() {
    let p = FnPlugin::new(
        &manifest_toml("acme.bad", "[events]\nlisten = [\"day.closed@1\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.on::<sealpilot_kernel::events::DayClosed>(|_, _| {
                    Box::pin(async { panic!("listener bug") })
                })?;
                Ok(())
            })
        },
    );
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.bad").await.unwrap();
    let ev = || sealpilot_kernel::events::DayClosed {
        day: "2026-12-19".into(),
        tz: "UTC".into(),
    };
    tk.parallel(ev()).await.unwrap();
    tk.parallel(ev()).await.unwrap();
    let k = tk.kernel.clone();
    assert!(
        sealpilot_kernel::testing::eventually(Duration::from_secs(2), || {
            k.status()
                .iter()
                .any(|s| s.id == "acme.bad" && s.recent_failures == 2)
        })
        .await
    );
    assert_eq!(
        tk.state_of("acme.bad"),
        Some(PluginState::Active),
        "two failures are tolerated"
    );
    tk.parallel(ev()).await.unwrap();
    assert!(
        sealpilot_kernel::testing::eventually(Duration::from_secs(2), || {
            k.status()
                .iter()
                .any(|s| s.id == "acme.bad" && s.auto_disabled)
        })
        .await
    );
    let st = tk
        .status()
        .into_iter()
        .find(|s| s.id == "acme.bad")
        .unwrap();
    assert!(!st.enabled);
    assert!(
        matches!(st.state, PluginState::Failed { ref reason } if reason.contains("auto-disabled"))
    );
    assert!(tk.footprint("acme.bad").is_empty());
    // The owner can turn it back on.
    tk.enable("acme.bad").await.unwrap();
    assert_eq!(tk.state_of("acme.bad"), Some(PluginState::Active));
}

#[tokio::test]
async fn failures_outside_the_window_do_not_count() {
    let p = FnPlugin::new(
        &manifest_toml("acme.bad", "[events]\nlisten = [\"day.closed@1\"]"),
        |ctx, _| {
            Box::pin(async move {
                ctx.on::<sealpilot_kernel::events::DayClosed>(|_, _| {
                    Box::pin(async { panic!("listener bug") })
                })?;
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .plugin(p)
        .limits(|l| l.failure_window = Duration::from_millis(100))
        .start()
        .await
        .unwrap();
    tk.enable("acme.bad").await.unwrap();
    let k = tk.kernel.clone();
    for i in 1..=4 {
        tk.parallel(sealpilot_kernel::events::DayClosed {
            day: "d".into(),
            tz: "UTC".into(),
        })
        .await
        .unwrap();
        assert!(
            sealpilot_kernel::testing::eventually(Duration::from_secs(2), || {
                k.status()
                    .iter()
                    .any(|s| s.id == "acme.bad" && s.last_error.is_some())
            })
            .await
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            tk.state_of("acme.bad"),
            Some(PluginState::Active),
            "failure {i} is alone in its window"
        );
    }
}

#[tokio::test]
async fn registration_rules() {
    let tk = test_kernel()
        .plugin(noop("acme.a-b", ""))
        .plugin(noop("acme.a.b", ""))
        .start()
        .await
        .unwrap();
    assert_eq!(tk.status().len(), 1, "same table prefix refused");
    assert_eq!(tk.rejected().len(), 1);

    // Reserved prefixes are for official plugins only; non-official plugins are not built-ins.
    let wasm = |id: &str| {
        FnPlugin::new(&manifest_toml(id, "").replace("builtin", "wasm"), |_, _| {
            Box::pin(async { Ok(()) })
        })
    };
    let err = tk
        .register(wasm("ai.thief"), Trust::Reviewed)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("reserved"), "{err}");
    let err = tk
        .register(noop("acme.fake-builtin", ""), Trust::Reviewed)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("built in"), "{err}");
    tk.register(wasm("acme.ok"), Trust::Reviewed).await.unwrap();
    let err = tk
        .register(wasm("acme.ok"), Trust::Reviewed)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("twice"));
}

#[tokio::test]
async fn uninstall_drops_everything() {
    let p = FnPlugin::new(&manifest_toml("acme.u", "default = \"on\""), |ctx, _| {
        Box::pin(async move {
            ctx.db()
                .migrate(&[sealpilot_kernel::Migration::new(
                    1,
                    "init",
                    "CREATE TABLE p_acme_u__t (id INTEGER)",
                )])
                .await?;
            ctx.kv().set("k", &1).await?;
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    assert_eq!(tk.state_of("acme.u"), Some(PluginState::Active));
    let dropped = tk.uninstall("acme.u", true).await.unwrap();
    assert_eq!(dropped, vec!["p_acme_u__t".to_string()]);
    assert!(tk.state_of("acme.u").is_none());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel_kv WHERE plugin = 'acme.u'")
        .fetch_one(tk.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
}
