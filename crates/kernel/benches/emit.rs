//! Emit cost (RFC §13, P1 acceptance: "emit ~µs"). A plain timing loop, no criterion:
//! `cargo bench -p sealpilot-kernel --bench emit`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sealpilot_kernel::events::{AlertRender, DayClosed, TradeUpdated};
use sealpilot_kernel::testing::{eventually, manifest_toml, test_kernel, FnPlugin};
use sealpilot_kernel::{Ctx, Plugin};

fn listener(id: &str, hits: Arc<AtomicU64>) -> Box<dyn Plugin> {
    // Trade events need `read:trades`.
    let m = manifest_toml(id, "[permissions]\nread = [\"trades\"]\n[events]\nlisten = [\"day.closed@1\", \"trade.updated@1\"]\nwaterfall = [\"alert.render@1\"]");
    FnPlugin::new(&m, move |ctx, _| {
        let hits = hits.clone();
        Box::pin(async move {
            ctx.on::<TradeUpdated>(move |_, _| {
                hits.fetch_add(1, Ordering::Relaxed);
                Box::pin(async {})
            })?;
            ctx.on::<DayClosed>(|_, _| Box::pin(async {}))?;
            ctx.waterfall::<AlertRender>(0, |_, v, next| {
                Box::pin(async move { Ok(next.pass(v)) })
            })?;
            Ok(())
        })
    })
}

fn emitter(slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    let m = manifest_toml(
        "bench.emitter",
        "[events]\nemit = [\"day.closed@1\", \"trade.updated@1\"]",
    );
    FnPlugin::new(&m, move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

fn report(name: &str, n: u64, took: Duration) {
    println!(
        "{name:<44} {:>9.0} ns/op  ({n} ops in {:.2?})",
        took.as_nanos() as f64 / n as f64,
        took
    );
}

fn main() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        for listeners in [0usize, 1, 10] {
            let hits = Arc::new(AtomicU64::new(0));
            let slot = Arc::new(Mutex::new(None));
            let mut b = test_kernel().plugin(emitter(slot.clone()));
            for i in 0..listeners {
                b = b.plugin(listener(&format!("bench.l{i}"), hits.clone()));
            }
            let tk = b.start().await.unwrap();
            tk.enable("bench.emitter").await.unwrap();
            for i in 0..listeners {
                tk.enable(&format!("bench.l{i}")).await.unwrap();
            }
            let ctx = slot.lock().unwrap().clone().unwrap();
            // trade.updated@1 is not durable: this is the in-memory bus cost.
            let ev = || TradeUpdated {
                account: 1,
                key: "k".into(),
                qty: 1.0,
                avg_px: 100.0,
                upl: 0.5,
            };

            let n: u64 = if listeners == 0 { 200_000 } else { 50_000 };
            for _ in 0..1_000 {
                ctx.emit(ev()).await.unwrap();
            }
            let t = Instant::now();
            for _ in 0..n {
                ctx.emit(ev()).await.unwrap();
            }
            let took = t.elapsed();
            report(
                &format!("ctx.emit, {listeners} listeners (spawn only)"),
                n,
                took,
            );
            let want = (n + 1_000) * listeners as u64;
            assert!(
                eventually(Duration::from_secs(30), || hits.load(Ordering::Relaxed)
                    >= want)
                .await
            );

            let n = 20_000u64;
            let t = Instant::now();
            for _ in 0..n {
                tk.parallel(ev()).await.unwrap();
            }
            report(
                &format!("kernel.parallel, {listeners} listeners (until done)"),
                n,
                t.elapsed(),
            );

            // day.closed@1 is durable: each emit appends to kernel_event_log (and listeners advance cursors).
            let n = 2_000u64;
            let t = Instant::now();
            for _ in 0..n {
                ctx.emit(DayClosed {
                    day: "2026-12-19".into(),
                    tz: "UTC".into(),
                })
                .await
                .unwrap();
            }
            report(
                &format!("ctx.emit durable, {listeners} listeners (SQLite)"),
                n,
                t.elapsed(),
            );

            if listeners > 0 {
                let t = Instant::now();
                for _ in 0..n {
                    let v = AlertRender {
                        text: "x".into(),
                        lang: "en".into(),
                        context: serde_json::Value::Null,
                    };
                    tk.run_waterfall(v).await.unwrap();
                }
                report(&format!("run_waterfall, {listeners} steps"), n, t.elapsed());
            }
        }
    });
}
