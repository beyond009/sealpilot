//! Hostile-plugin suite: each misbehaviour is contained, typed, counted, and
//! the host keeps serving good plugins afterwards.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use sealpilot_wasm_host::{
    inspect, Call, FailurePolicy, HostConfig, HostError, InspectError, Limits, PluginSpec, Reply,
    RouteKind, World,
};

fn short_deadline() -> Limits {
    Limits {
        deadline: Duration::from_millis(300),
        ..Limits::default()
    }
}

#[tokio::test]
async fn infinite_loop_hits_the_deadline() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let started = Instant::now();
    let err = analyze(&host, "test.hostile", "loop").await.unwrap_err();
    let took = started.elapsed();
    assert!(
        matches!(err, HostError::DeadlineExceeded(d) if d == Duration::from_secs(2)),
        "{err:?}"
    );
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(4),
        "{took:?}"
    );
    assert!(err.is_failure());
    assert_healthy(&host).await;
    assert_eq!(host.status("test.hostile").unwrap().failures, 1);
}

/// The loop runs on a current-thread runtime and still does not starve
/// other tasks: guest code yields to the executor on every epoch tick.
#[tokio::test(flavor = "current_thread")]
async fn a_busy_guest_does_not_block_the_executor() {
    let (host, _) = host();
    host.load(
        PluginSpec::new("test.hostile").limits(Limits {
            deadline: Duration::from_secs(1),
            ..Limits::default()
        }),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
    let ticks = Arc::new(AtomicU32::new(0));
    let ticker = {
        let ticks = ticks.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                ticks.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    let err = analyze(&host, "test.hostile", "loop").await.unwrap_err();
    ticker.abort();
    assert!(matches!(err, HostError::DeadlineExceeded(_)), "{err:?}");
    let n = ticks.load(Ordering::Relaxed);
    assert!(n >= 20, "the executor only ran the ticker {n} times in 1 s");
}

#[tokio::test]
async fn memory_bomb_hits_the_limit() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let err = analyze(&host, "test.hostile", "oom").await.unwrap_err();
    assert!(
        matches!(err, HostError::MemoryLimit { limit } if limit == 64 << 20),
        "{err:?}"
    );
    assert_healthy(&host).await;

    // A smaller per-plugin cap applies too.
    host.load(
        PluginSpec::new("test.small").limits(Limits {
            memory_bytes: 4 << 20,
            ..Limits::default()
        }),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
    let err = analyze(&host, "test.small", "oom").await.unwrap_err();
    assert!(
        matches!(err, HostError::MemoryLimit { limit } if limit == 4 << 20),
        "{err:?}"
    );
    assert_eq!(analyze(&host, "test.small", "ok").await.unwrap(), "ok");
}

#[tokio::test]
async fn fetch_to_an_ungranted_host_is_denied() {
    let (host, mock) = host();
    load_analyzers(&host, grants(&["net:api.example.com"])).await;
    let err = analyze(&host, "test.hostile", "fetch-ungranted")
        .await
        .unwrap_err();
    match &err {
        HostError::PermissionDenied { needed, .. } => assert_eq!(needed, "net:evil.example"),
        other => panic!("{other:?}"),
    }
    for cmd in ["fetch-ip", "fetch-plain"] {
        let err = analyze(&host, "test.hostile", cmd).await.unwrap_err();
        assert!(
            matches!(err, HostError::PermissionDenied { .. }),
            "{cmd}: {err:?}"
        );
    }
    assert!(
        mock.fetches.lock().unwrap().is_empty(),
        "nothing left the host"
    );

    // The granted host goes through.
    assert_eq!(
        analyze(&host, "test.hostile", "fetch-granted")
            .await
            .unwrap(),
        "pong"
    );
    {
        let fetches = mock.fetches.lock().unwrap();
        assert_eq!(fetches.len(), 1);
        assert_eq!(fetches[0].1.url, "https://api.example.com/v1/ping");
    }
    assert_healthy(&host).await;
    assert_eq!(host.status("test.hostile").unwrap().failures, 3);
}

#[tokio::test]
async fn vault_sign_without_a_grant_is_denied() {
    let (host, mock) = host();
    load_analyzers(&host, grants(&[])).await;
    host.load(
        PluginSpec::new("test.exchange"),
        fixture("hostile-exchange"),
    )
    .await
    .unwrap();
    let call = || Call::FetchFills {
        account: "sign".into(),
        since_ms: 0,
        limit: 10,
    };
    let err = host.run("test.exchange", call()).await.unwrap_err();
    match &err {
        HostError::PermissionDenied { needed, .. } => assert_eq!(needed, "secrets:sign:exchange"),
        other => panic!("{other:?}"),
    }
    assert!(mock.signed.lock().unwrap().is_empty());
    assert_healthy(&host).await;

    // With the grant, the kernel signs and the plugin only sees the MAC.
    host.load(
        PluginSpec::new("test.exchange.granted").grants(grants(&["secrets:sign:exchange"])),
        fixture("hostile-exchange"),
    )
    .await
    .unwrap();
    match host.run("test.exchange.granted", call()).await.unwrap() {
        Reply::Fills(f) => assert_eq!(f[0].trade_id, format!("exchange:acc-1={}", "ab".repeat(32))),
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.signed.lock().unwrap().len(), 1);

    // A grant for one scope does not open another.
    let err = host
        .run(
            "test.exchange.granted",
            Call::FetchFills {
                account: "sign-other-scope".into(),
                since_ms: 0,
                limit: 10,
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, HostError::PermissionDenied { needed, .. } if needed == "secrets:sign:llm"),
        "{err:?}"
    );
}

#[tokio::test]
async fn huge_return_values_are_rejected() {
    let (host, _) = host();
    load_analyzers(&host, grants(&["route:api"])).await;
    let err = analyze(&host, "test.hostile", "huge").await.unwrap_err();
    assert!(
        matches!(err, HostError::OutputTooLarge { what: "return value", size, limit } if size == 8 << 20 && limit == 1 << 20),
        "{err:?}"
    );

    let request = sealpilot_wasm_host::HttpRequest {
        method: sealpilot_wasm_host::Method::Get,
        url: "/huge-body".into(),
        headers: vec![],
        body: vec![],
    };
    let err = host
        .run(
            "test.hostile",
            Call::Handle {
                route: RouteKind::Api,
                request,
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            HostError::OutputTooLarge {
                what: "response body",
                ..
            }
        ),
        "{err:?}"
    );

    host.load(
        PluginSpec::new("test.exchange"),
        fixture("hostile-exchange"),
    )
    .await
    .unwrap();
    let err = host
        .run(
            "test.exchange",
            Call::FetchFills {
                account: "many".into(),
                since_ms: 0,
                limit: 10,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HostError::OutputTooLarge { .. }), "{err:?}");
    assert_healthy(&host).await;
}

#[tokio::test]
async fn wasi_imports_are_rejected_by_inspect() {
    // Built for wasm32-wasip2 with std::fs.
    let bytes = fixture("hostile-wasi");
    match inspect(&bytes) {
        Err(InspectError::DisallowedImports(imports)) => {
            assert!(
                imports
                    .iter()
                    .any(|i| i.starts_with("wasi:filesystem/types@")),
                "{imports:?}"
            );
            assert!(
                imports.iter().all(|i| i.starts_with("wasi:")),
                "{imports:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    // A minimal hand-written one.
    let wat =
        wat::parse_str(r#"(component (import "wasi:filesystem/types@0.2.0" (instance)))"#).unwrap();
    assert_eq!(
        inspect(&wat),
        Err(InspectError::DisallowedImports(vec![
            "wasi:filesystem/types@0.2.0".into()
        ]))
    );

    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let err = host
        .load(PluginSpec::new("test.wasi"), bytes)
        .await
        .unwrap_err();
    assert!(
        matches!(err, HostError::Rejected(InspectError::DisallowedImports(_))),
        "{err:?}"
    );
    assert!(host.status("test.wasi").is_none());
    assert_healthy(&host).await;
}

#[tokio::test]
async fn imports_outside_the_world_are_rejected() {
    let err = inspect(&fixture("hostile-overreach")).unwrap_err();
    assert_eq!(
        err,
        InspectError::ImportsOutsideWorld {
            world: World::Analyzer,
            imports: vec!["sealpilot:plugin/vault@0.1.0".into()],
        }
    );
}

#[tokio::test]
async fn deep_recursion_traps_and_is_contained() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let err = analyze(&host, "test.hostile", "recurse").await.unwrap_err();
    assert!(matches!(err, HostError::Trap(_)), "{err:?}");
    assert!(err.is_failure());
    assert_healthy(&host).await;
}

#[tokio::test]
async fn a_guest_panic_is_a_trap() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let err = analyze(&host, "test.hostile", "panic").await.unwrap_err();
    assert!(
        matches!(&err, HostError::Trap(m) if m.contains("unreachable")),
        "{err:?}"
    );
    assert_healthy(&host).await;
}

#[tokio::test]
async fn host_call_flood_exhausts_the_budget() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let err = analyze(&host, "test.hostile", "spin-host")
        .await
        .unwrap_err();
    assert!(matches!(err, HostError::Budget(_)), "{err:?}");
    assert_healthy(&host).await;
}

#[tokio::test]
async fn reading_another_account_is_denied() {
    let (host, mock) = host();
    load_analyzers(&host, grants(&["read:trades{accounts=[acc-1]}"])).await;
    let err = analyze(&host, "test.hostile", "trades-other")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, HostError::PermissionDenied { needed, .. } if needed == "read:trades{accounts=[someone-else]}"),
        "{err:?}"
    );
    assert_eq!(analyze(&host, "test.hostile", "trades").await.unwrap(), "4");
    {
        let scopes = mock.scopes.lock().unwrap();
        let (scope, filter) = scopes.last().unwrap();
        assert_eq!(scope.accounts.as_ref().unwrap().len(), 1);
        assert!(!scope.labels);
        assert_eq!(filter.limit, Some(10_000));
    }

    host.load(PluginSpec::new("test.noread"), fixture("hostile-analyzer"))
        .await
        .unwrap();
    let err = analyze(&host, "test.noread", "trades").await.unwrap_err();
    assert!(
        matches!(&err, HostError::PermissionDenied { needed, .. } if needed == "read:trades"),
        "{err:?}"
    );
}

#[tokio::test]
async fn ungranted_emit_notify_and_llm_are_denied() {
    let (host, mock) = host();
    load_analyzers(&host, grants(&[])).await;
    for (cmd, needed) in [
        ("emit-ungranted", "[events] emit = [\"trade.closed@1\"]"),
        ("notify", "notify:send"),
        ("llm", "llm:use"),
    ] {
        let err = analyze(&host, "test.hostile", cmd).await.unwrap_err();
        assert!(
            matches!(&err, HostError::PermissionDenied { needed: n, .. } if n == needed),
            "{cmd}: {err:?}"
        );
    }
    assert!(mock.emitted.lock().unwrap().is_empty());
    assert!(mock.notified.lock().unwrap().is_empty());
    assert_eq!(*mock.llm_calls.lock().unwrap(), 0);

    let granted = grants(&["notify:send", "llm:use"])
        .with_emit(["trade.closed@1"])
        .unwrap();
    host.load(
        PluginSpec::new("test.granted").grants(granted),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
    assert_eq!(
        analyze(&host, "test.granted", "emit-ungranted")
            .await
            .unwrap(),
        "emitted"
    );
    assert_eq!(
        analyze(&host, "test.granted", "notify").await.unwrap(),
        "sent"
    );
    assert_eq!(
        analyze(&host, "test.granted", "llm").await.unwrap(),
        "hello"
    );
    assert_eq!(mock.emitted.lock().unwrap()[0].payload, "\"forged\"");
}

#[tokio::test]
async fn log_floods_are_capped_and_sanitised() {
    let (host, mock) = host();
    load_analyzers(&host, grants(&[])).await;
    // 10 000 lines spend the default budget of 4096 host calls.
    let err = analyze(&host, "test.hostile", "log-flood")
        .await
        .unwrap_err();
    assert!(matches!(err, HostError::Budget(_)), "{err:?}");
    mock.logs.lock().unwrap().clear();

    host.load(
        PluginSpec::new("test.chatty").limits(Limits {
            max_host_calls: 20_000,
            ..Limits::default()
        }),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
    assert_eq!(
        analyze(&host, "test.chatty", "log-flood").await.unwrap(),
        "logged"
    );
    let logs = mock.logs.lock().unwrap();
    let lines: Vec<_> = logs.iter().filter(|(p, _, _)| p == "test.chatty").collect();
    assert_eq!(lines.len(), 256);
    assert!(lines.iter().all(|(_, _, m)| !m.contains('\n')));
}

#[tokio::test]
async fn oversized_kv_values_are_refused_without_a_trap() {
    let (host, mock) = host();
    load_analyzers(&host, grants(&[])).await;
    let out = analyze(&host, "test.hostile", "kv-big").await.unwrap();
    assert!(out.starts_with("refused:"), "{out}");
    assert!(mock.kv.lock().unwrap().is_empty());
}

#[tokio::test]
async fn repeated_failures_disable_a_plugin() {
    let (_, mock) = host();
    let config = HostConfig {
        cache: sealpilot_wasm_host::CompileCache::Disabled,
        failure_policy: Some(FailurePolicy::default()),
        ..HostConfig::default()
    };
    let host = sealpilot_wasm_host::WasmHost::new(config, mock).unwrap();
    load_analyzers(&host, grants(&[])).await;
    for _ in 0..3 {
        analyze(&host, "test.hostile", "panic").await.unwrap_err();
    }
    let status = host.status("test.hostile").unwrap();
    assert!(status.disabled);
    assert_eq!(status.recent_failures, 3);
    let err = analyze(&host, "test.hostile", "ok").await.unwrap_err();
    assert!(
        matches!(err, HostError::Disabled { failures: 3, .. }),
        "{err:?}"
    );
    // Other plugins are unaffected.
    analyze(&host, "acme.stats", "{}").await.unwrap();

    host.reset("test.hostile").unwrap();
    assert_healthy(&host).await;
    let status = host.status("test.hostile").unwrap();
    assert!(!status.disabled);
    assert_eq!(status.failures, 3);
    assert!(status.last_error.unwrap().contains("trapped"));
}

#[tokio::test]
async fn caller_mistakes_are_typed_and_not_counted() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    let req = sealpilot_wasm_host::HttpRequest {
        method: sealpilot_wasm_host::Method::Get,
        url: "/ok".into(),
        headers: vec![],
        body: vec![],
    };
    let err = host
        .run(
            "test.hostile",
            Call::Handle {
                route: RouteKind::Hook,
                request: req,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HostError::RouteNotGranted("hook")), "{err:?}");
    let err = host
        .run(
            "test.hostile",
            Call::Deliver(sealpilot_wasm_host::Notification {
                title: "t".into(),
                body: "b".into(),
                severity: sealpilot_wasm_host::Severity::Info,
                link: None,
                tag: None,
            }),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            HostError::Unsupported {
                world: World::Analyzer,
                export: "delivery"
            }
        ),
        "{err:?}"
    );
    let err = analyze(&host, "nobody", "ok").await.unwrap_err();
    assert!(matches!(err, HostError::NotLoaded(_)));
    let err = analyze(&host, "test.hostile", "no-such-command")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            HostError::Plugin(sealpilot_wasm_host::PluginError::Invalid(_))
        ),
        "{err:?}"
    );
    assert!(!err.is_failure());
    let err = host
        .load(
            PluginSpec::new("test.wrong").world(World::Channel),
            fixture("hostile-analyzer"),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        HostError::WrongWorld {
            expected: World::Channel,
            actual: World::Analyzer
        }
    ));
    let err = host
        .load(PluginSpec::new("test.hostile"), fixture("hostile-analyzer"))
        .await
        .unwrap_err();
    assert!(matches!(err, HostError::AlreadyLoaded(_)));
    assert!(matches!(
        host.configure("test.hostile", "{oops"),
        Err(HostError::Config(_))
    ));
    assert_eq!(host.status("test.hostile").unwrap().failures, 0);
}

#[tokio::test]
async fn misbehaving_calls_run_concurrently_with_good_ones() {
    let (host, _) = host();
    load_analyzers(&host, grants(&[])).await;
    host.load(
        PluginSpec::new("test.fast").limits(short_deadline()),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
    let mut tasks = Vec::new();
    for (i, cmd) in ["loop", "oom", "recurse", "panic", "huge", "spin-host"]
        .into_iter()
        .enumerate()
    {
        let h = host.clone();
        tasks.push(tokio::spawn(async move {
            let r = analyze(&h, "test.fast", cmd).await;
            (i, cmd, r)
        }));
        let h = host.clone();
        tasks.push(tokio::spawn(async move {
            let r = analyze(&h, "acme.stats", "{}").await;
            (i, "good", r)
        }));
    }
    for t in tasks {
        let (_, cmd, r) = t.await.unwrap();
        if cmd == "good" {
            r.expect("good plugin works while others misbehave");
        } else {
            assert!(r.unwrap_err().is_failure(), "{cmd}");
        }
    }
    assert_eq!(host.status("test.fast").unwrap().failures, 6);
    assert_healthy(&host).await;
}
