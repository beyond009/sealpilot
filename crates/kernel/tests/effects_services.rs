//! Ctx effects (effect, spawn, every, child scopes) and typed services.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FakeNotify, FnPlugin};
use sealpilot_kernel::{KernelError, NotifyChannel, Service, DEFAULT_NAME};

trait Greeter: Send + Sync {
    fn greet(&self) -> String;
}
impl Service for dyn Greeter {
    const NAME: &'static str = "greeter";
}
struct G(&'static str);
impl Greeter for G {
    fn greet(&self) -> String {
        self.0.into()
    }
}

#[tokio::test]
async fn effects_spawn_and_every_are_undone_on_disable() {
    let ticks = Arc::new(AtomicUsize::new(0));
    let stopped = Arc::new(Mutex::new(Vec::new()));
    let (t, s) = (ticks.clone(), stopped.clone());
    let p = FnPlugin::new(&manifest_toml("acme.fx", ""), move |ctx, _| {
        let (t, s) = (t.clone(), s.clone());
        Box::pin(async move {
            let s1 = s.clone();
            ctx.effect(|| Ok("first"), move |v| s1.lock().unwrap().push(v))?;
            ctx.spawn(std::future::pending());
            ctx.every(Duration::from_millis(5), move |_| {
                let t = t.clone();
                Box::pin(async move {
                    t.fetch_add(1, Ordering::SeqCst);
                })
            });
            let child = ctx.child()?;
            let s2 = s.clone();
            child.effect(|| Ok("child"), move |v| s2.lock().unwrap().push(v))?;
            let s3 = s.clone();
            ctx.effect(|| Ok("last"), move |v| s3.lock().unwrap().push(v))?;
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.fx").await.unwrap();
    assert_eq!(
        tk.effects("acme.fx"),
        vec![
            "in-flight tasks",
            "effect",
            "task",
            "task",
            "child/effect",
            "effect"
        ]
    );
    assert_eq!(tk.live_tasks("acme.fx"), 2);
    assert!(eventually(Duration::from_secs(1), || ticks.load(Ordering::SeqCst) >= 3).await);

    tk.disable("acme.fx").await.unwrap();
    assert_eq!(
        *stopped.lock().unwrap(),
        vec!["child", "last", "first"],
        "children first, then LIFO"
    );
    assert!(tk.settle().await);
    assert!(tk.footprint("acme.fx").is_empty());
    let n = ticks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(ticks.load(Ordering::SeqCst), n, "the scheduler stopped");
}

#[tokio::test]
async fn finished_tasks_leave_the_scope() {
    let p = FnPlugin::new(&manifest_toml("acme.t", ""), |ctx, _| {
        Box::pin(async move {
            for _ in 0..5 {
                ctx.spawn(async {});
            }
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.t").await.unwrap();
    let k = tk.kernel.clone();
    assert!(
        eventually(Duration::from_secs(1), || k.live_tasks("acme.t") == 0
            && k.live_effects("acme.t") == 1)
        .await
    );
}

#[tokio::test]
async fn task_panics_count_as_failures() {
    let p = FnPlugin::new(&manifest_toml("acme.tp", ""), |ctx, _| {
        Box::pin(async move {
            ctx.spawn(async { panic!("task bug") });
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.tp").await.unwrap();
    let k = tk.kernel.clone();
    assert!(
        eventually(Duration::from_secs(1), || {
            k.status()
                .iter()
                .any(|s| s.id == "acme.tp" && s.recent_failures == 1)
        })
        .await
    );
}

#[tokio::test]
async fn child_ctx_disposes_alone() {
    let hold: Arc<Mutex<Option<sealpilot_kernel::Ctx>>> = Arc::default();
    let h = hold.clone();
    let p = FnPlugin::new(&manifest_toml("acme.c", ""), move |ctx, _| {
        let h = h.clone();
        Box::pin(async move {
            let child = ctx.child()?;
            child.spawn(std::future::pending());
            *h.lock().unwrap() = Some(child);
            Ok(())
        })
    });
    let tk = test_kernel().plugin(p).start().await.unwrap();
    tk.enable("acme.c").await.unwrap();
    assert_eq!(tk.live_tasks("acme.c"), 1);
    let child = hold.lock().unwrap().take().unwrap();
    child.dispose();
    assert!(child.is_disposed());
    let k = tk.kernel.clone();
    assert!(eventually(Duration::from_secs(1), || k.live_tasks("acme.c") == 0).await);
    assert_eq!(tk.effects("acme.c"), vec!["in-flight tasks"]);
    // Registering on a disposed scope undoes at once.
    let ran = Arc::new(AtomicUsize::new(0));
    let r = ran.clone();
    let err = child.effect(
        || Ok(()),
        move |_| {
            r.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(matches!(
        err.unwrap_err().downcast_ref::<KernelError>(),
        Some(KernelError::Disposed)
    ));
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn services_by_type_and_name_with_default() {
    let provider = |id: &str, name: &'static str, text: &'static str| {
        FnPlugin::new(
            &manifest_toml(id, "[provides]\nservices = [\"greeter\"]"),
            move |ctx, _| {
                Box::pin(async move { ctx.provide::<dyn Greeter>(name, Arc::new(G(text))) })
            },
        )
    };
    let out = Arc::new(Mutex::new(Vec::new()));
    let o = out.clone();
    let consumer = FnPlugin::new(
        &manifest_toml("acme.use", "[inject]\noptional = [\"greeter\"]"),
        move |ctx, _| {
            let o = o.clone();
            Box::pin(async move {
                let mut o = o.lock().unwrap();
                o.push(
                    ctx.get::<dyn Greeter>()
                        .map(|g| g.greet())
                        .unwrap_or_default(),
                );
                o.push(
                    ctx.get_named::<dyn Greeter>("en")
                        .map(|g| g.greet())
                        .unwrap_or_default(),
                );
                o.push(
                    ctx.all::<dyn Greeter>()
                        .into_iter()
                        .map(|(n, _)| n)
                        .collect::<Vec<_>>()
                        .join(","),
                );
                Ok(())
            })
        },
    );
    let tk = test_kernel()
        .plugin(provider("acme.en", "en", "hello"))
        .plugin(provider("acme.zh", "zh", "你好"))
        .plugin(provider("acme.def", DEFAULT_NAME, "hi"))
        .plugin(consumer)
        .start()
        .await
        .unwrap();
    tk.enable("acme.en").await.unwrap();
    tk.enable("acme.zh").await.unwrap();
    tk.enable("acme.use").await.unwrap();
    tk.enable("acme.def").await.unwrap();
    tk.configure("acme.use", serde_json::json!({}))
        .await
        .unwrap();
    let o = out.lock().unwrap().clone();
    assert_eq!(
        o[..3],
        ["hello".to_string(), "hello".into(), "en,zh".into()],
        "oldest is the default"
    );
    assert_eq!(
        o[3..],
        ["hi".to_string(), "hello".into(), "en,zh,default".into()],
        "`default` wins"
    );
    let infos = tk.services();
    assert!(infos.iter().any(|s| s.kind == "greeter"
        && s.name == "zh"
        && s.provider.as_deref() == Some("acme.zh")));
    tk.disable("acme.zh").await.unwrap();
    assert!(!tk.services().iter().any(|s| s.name == "zh"));
}

#[tokio::test]
async fn service_permissions() {
    let p = FnPlugin::new(
        &manifest_toml("acme.p", "[provides]\nservices = [\"greeter:only\"]"),
        |ctx, _| {
            Box::pin(async move {
                let e = ctx
                    .provide::<dyn Greeter>("other", Arc::new(G("x")))
                    .unwrap_err();
                assert!(KernelError::is_permission_denied(&e));
                ctx.provide::<dyn Greeter>("only", Arc::new(G("x")))?;
                // Not in [inject]: the lookup is refused (and audited), even though a provider exists.
                assert!(ctx.get::<dyn Greeter>().is_none());
                assert!(ctx.all::<dyn NotifyChannel>().is_empty());
                Ok(())
            })
        },
    );
    let dup = FnPlugin::new(
        &manifest_toml("acme.dup", "[provides]\nservices = [\"greeter\"]"),
        |ctx, _| Box::pin(async move { ctx.provide::<dyn Greeter>("only", Arc::new(G("y"))) }),
    );
    let tk = test_kernel().plugin(p).plugin(dup).start().await.unwrap();
    tk.enable("acme.p").await.unwrap();
    let e = tk.enable("acme.dup").await.unwrap_err();
    assert!(e.to_string().contains("already provided"), "{e}");
    let log = tk.audit_log(Some("acme.p"), 20).await.unwrap();
    let denied: Vec<&str> = log
        .iter()
        .filter(|e| !e.ok)
        .map(|e| e.permission.as_str())
        .collect();
    assert!(denied.contains(&"provide:greeter:other"));
    assert!(denied.contains(&"inject:greeter"));
    assert!(denied.contains(&"inject:notify"));
}

#[tokio::test]
async fn app_services_and_notify_channels() {
    let tk = test_kernel().start().await.unwrap();
    let ch = Arc::new(FakeNotify::default());
    tk.provide::<dyn NotifyChannel>("fake", ch.clone()).unwrap();
    assert!(tk.service::<dyn NotifyChannel>().is_some());
    assert!(
        tk.provide::<dyn NotifyChannel>("fake", ch).is_err(),
        "names are unique per type"
    );
}

#[tokio::test]
async fn nothing_restarts_after_shutdown() {
    let starts = Arc::new(AtomicUsize::new(0));
    let provider = FnPlugin::new(
        &manifest_toml("acme.p", "[provides]\nservices = [\"greeter\"]"),
        |ctx, _| Box::pin(async move { ctx.provide::<dyn Greeter>("p", Arc::new(G("x"))) }),
    );
    let s = starts.clone();
    let consumer = FnPlugin::new(
        &manifest_toml("acme.c", "[inject]\nrequired = [\"greeter\"]"),
        move |_, _| {
            s.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        },
    );
    let tk = test_kernel()
        .plugin(provider)
        .plugin(consumer)
        .start()
        .await
        .unwrap();
    tk.enable("acme.p").await.unwrap();
    tk.enable("acme.c").await.unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    // Stopping the provider takes its service away, which signals a reconcile: it must not start anything again.
    tk.shutdown().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        tk.state_of("acme.p"),
        Some(sealpilot_kernel::PluginState::Stopped)
    );
    assert_eq!(
        tk.state_of("acme.c"),
        Some(sealpilot_kernel::PluginState::Stopped)
    );
    assert_eq!(tk.live_effects("acme.p"), 0);
}
