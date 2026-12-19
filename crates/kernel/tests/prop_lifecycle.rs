//! Property test (RFC §13, P1 acceptance): any order of enable, disable, configure and provider changes leaves
//! zero live effects, tasks, routes, handlers and services for every plugin that is not running, and every
//! running plugin has its required services.

use std::sync::Arc;
use std::time::Duration;

use axum::routing::{get, post};
use axum::Router;
use proptest::prelude::*;
use sealpilot_kernel::events::{AlertRender, DayClosed, TradeStopPrice};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, TestKernel};
use sealpilot_kernel::{Ctx, HookLimits, Plugin, PluginState, Service};
use serde_json::{json, Value};

trait Echo: Send + Sync {
    fn echo(&self) -> u32;
}
impl Service for dyn Echo {
    const NAME: &'static str = "echo";
}
trait Relay: Send + Sync {}
impl Service for dyn Relay {
    const NAME: &'static str = "relay";
}
struct E;
impl Echo for E {
    fn echo(&self) -> u32 {
        1
    }
}
impl Relay for E {}

const IDS: [&str; 5] = [
    "prop.provider",
    "prop.mid",
    "prop.leaf",
    "prop.solo",
    "prop.flaky",
];

/// Registers one of everything a plugin can hold.
fn busy(ctx: &Ctx) -> anyhow::Result<()> {
    ctx.spawn(std::future::pending());
    ctx.every(Duration::from_millis(1), |_| Box::pin(async {}));
    ctx.effect(|| Ok(()), |_| {})?;
    let child = ctx.child()?;
    child.spawn(async { tokio::time::sleep(Duration::from_secs(3600)).await });
    child.effect(|| Ok(()), |_| {})?;
    ctx.on::<DayClosed>(|_, _| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(3)).await;
        })
    })?;
    Ok(())
}

fn plugins() -> Vec<Box<dyn Plugin>> {
    let common = "[events]\nlisten = [\"day.closed@1\"]\nwaterfall = [\"alert.render@1\"]\nanswer = [\"trade.stop_price@1\"]\n\
                  [permissions]\nroutes = [\"api\", \"hook\"]\n";
    let provider = FnPlugin::new(
        &manifest_toml(
            "prop.provider",
            &format!("{common}[provides]\nservices = [\"echo\"]"),
        ),
        |ctx, _| {
            Box::pin(async move {
                busy(&ctx)?;
                ctx.route(Router::new().route("/x", get(|| async { "x" })))?;
                ctx.provide::<dyn Echo>("p", Arc::new(E))?;
                Ok(())
            })
        },
    );
    let mid = FnPlugin::new(
        &manifest_toml(
            "prop.mid",
            &format!("{common}[inject]\nrequired = [\"echo\"]\n[provides]\nservices = [\"relay\"]"),
        ),
        |ctx, _| {
            Box::pin(async move {
                busy(&ctx)?;
                assert_eq!(ctx.get::<dyn Echo>().expect("gated").echo(), 1);
                ctx.hook(
                    Router::new().route("/in", post(|| async { "ok" })),
                    HookLimits::default(),
                )?;
                ctx.provide::<dyn Relay>("m", Arc::new(E))?;
                Ok(())
            })
        },
    );
    let leaf = FnPlugin::new(
        &manifest_toml(
            "prop.leaf",
            &format!("{common}[inject]\nrequired = [\"relay\"]\noptional = [\"echo\"]"),
        ),
        |ctx, _| {
            Box::pin(async move {
                busy(&ctx)?;
                ctx.waterfall::<AlertRender>(0, |_, v, next| {
                    Box::pin(async move { Ok(next.pass(v)) })
                })?;
                ctx.answer::<TradeStopPrice>(10, |_, _| Box::pin(async { Some(1.0) }))?;
                Ok(())
            })
        },
    );
    let solo = FnPlugin::new(&manifest_toml("prop.solo", common), |ctx, _| {
        Box::pin(async move {
            busy(&ctx)?;
            ctx.route(Router::new().route("/y", get(|| async { "y" })))?;
            Ok(())
        })
    });
    // Fails after registering everything when configured with {"fail": true}.
    let flaky = FnPlugin::new(&manifest_toml("prop.flaky", common), |ctx, cfg: Value| {
        Box::pin(async move {
            busy(&ctx)?;
            ctx.route(Router::new().route("/z", get(|| async { "z" })))?;
            if cfg["fail"] == json!(true) {
                anyhow::bail!("configured to fail");
            }
            if cfg["panic"] == json!(true) {
                panic!("configured to panic");
            }
            Ok(())
        })
    });
    vec![provider, mid, leaf, solo, flaky]
}

#[derive(Debug, Clone)]
enum Op {
    Enable(usize),
    Disable(usize),
    Configure(usize, u8),
    ProvideRoot,
    WithdrawRoot,
    Emit,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..IDS.len()).prop_map(Op::Enable),
        2 => (0..IDS.len()).prop_map(Op::Disable),
        2 => (0..IDS.len(), 0u8..3).prop_map(|(i, m)| Op::Configure(i, m)),
        1 => Just(Op::ProvideRoot),
        1 => Just(Op::WithdrawRoot),
        1 => Just(Op::Emit),
    ]
}

async fn apply(tk: &TestKernel, op: &Op) {
    match op {
        Op::Enable(i) => {
            let _ = tk.enable(IDS[*i]).await;
        }
        Op::Disable(i) => tk.disable(IDS[*i]).await.unwrap(),
        Op::Configure(i, m) => {
            let cfg = match m {
                0 => json!({}),
                1 => json!({"fail": true}),
                _ => json!({"panic": true}),
            };
            let _ = tk.configure(IDS[*i], cfg).await;
        }
        Op::ProvideRoot => {
            let _ = tk.provide::<dyn Echo>("root", Arc::new(E));
        }
        Op::WithdrawRoot => {
            tk.withdraw::<dyn Echo>("root").await;
        }
        Op::Emit => {
            tk.emit(DayClosed {
                day: "d".into(),
                tz: "UTC".into(),
            })
            .await
            .unwrap();
        }
    }
}

/// Returns a description of the first broken invariant.
async fn check(tk: &TestKernel) -> Result<(), String> {
    tk.quiescent(|tk| {
        let services = tk.services();
        let has = |kind: &str| services.iter().any(|s| s.kind == kind);
        for st in tk.status() {
            let fp = tk.footprint(&st.id);
            if st.state == PluginState::Active {
                let required: &[&str] = match st.id.as_str() {
                    "prop.mid" => &["echo"],
                    "prop.leaf" => &["relay"],
                    _ => &[],
                };
                if let Some(k) = required.iter().find(|k| !has(k)) {
                    return Err(format!("{} is active without {k}", st.id));
                }
                if fp.effects == 0 {
                    return Err(format!("{} is active with no effects", st.id));
                }
            } else {
                if !fp.is_empty() {
                    return Err(format!("{} is {:?} but holds {fp:?}", st.id, st.state));
                }
                if matches!(
                    st.state,
                    PluginState::Waiting { .. } | PluginState::Resolved
                ) && st.enabled
                {
                    let missing = match st.id.as_str() {
                        "prop.mid" => !has("echo"),
                        "prop.leaf" => !has("relay"),
                        _ => false,
                    };
                    if !missing {
                        return Err(format!(
                            "{} is enabled, its services are there, but it is {:?}",
                            st.id, st.state
                        ));
                    }
                }
            }
        }
        Ok(())
    })
    .await
}

fn run_case(ops: Vec<Op>) -> Result<(), TestCaseError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let mut b = test_kernel().limits(|l| {
            l.retry_delay = Duration::from_millis(3);
            l.apply_timeout = Duration::from_secs(5);
        });
        for p in plugins() {
            b = b.plugin(p);
        }
        let tk = b.start().await.unwrap();
        for (n, op) in ops.iter().enumerate() {
            apply(&tk, op).await;
            if let Err(e) = check(&tk).await {
                return Err(TestCaseError::fail(format!("after op {n} {op:?}: {e}")));
            }
        }
        // Finally switch everything off: nothing may be left anywhere.
        for id in IDS {
            tk.disable(id).await.unwrap();
        }
        tk.withdraw::<dyn Echo>("root").await;
        let leftover = tk
            .quiescent(|tk| {
                IDS.iter()
                    .map(|id| (*id, tk.footprint(id)))
                    .filter(|(_, f)| !f.is_empty())
                    .collect::<Vec<_>>()
            })
            .await;
        prop_assert!(
            leftover.is_empty(),
            "left over after disabling all: {leftover:?}"
        );
        prop_assert!(tk.services().is_empty());
        for path in [
            "/api/p/prop.provider/x",
            "/api/p/prop.solo/y",
            "/api/p/prop.flaky/z",
        ] {
            use tower::ServiceExt;
            let req = axum::http::Request::get(path)
                .body(axum::body::Body::empty())
                .unwrap();
            let status = tk.router().oneshot(req).await.unwrap().status();
            prop_assert_eq!(
                status,
                axum::http::StatusCode::NOT_FOUND,
                "{} still routed",
                path
            );
        }
        Ok(())
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn any_order_leaves_no_effects_for_stopped_plugins(ops in prop::collection::vec(op(), 1..30)) {
        run_case(ops)?;
    }
}
