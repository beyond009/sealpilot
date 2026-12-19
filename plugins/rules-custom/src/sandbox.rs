//! The sandbox a user's rule runs in: QuickJS with no network, no files and no clock of its own,
//! a time budget per run and a memory cap.

use rquickjs::{CatchResultExt, CaughtError, Context, Function, Module, Runtime, Value as JsValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Time for loading the file and for each run of check(ctx).
pub const RUN_MS: u64 = 300;
pub const MEMORY: usize = 64 << 20;
pub const MAX_SOURCE: usize = 200 * 1024;
pub const MAX_ALERTS: usize = 20;
pub const MAX_TEXT: usize = 600;
pub const MAX_STATE: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleAlert {
    pub text: String,
    pub key: String,
    /// Send again after this many minutes while the condition holds; None = once per key.
    pub remind_min: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RunOut {
    pub alerts: Vec<RuleAlert>,
    pub state: Value,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    pub name: String,
    pub description: String,
}

const PRELUDE: &str = r#"
(() => {
  let trades = [];
  const asRule = (r) => (typeof r === "function" ? { check: r } : r);
  const show = (x) => (typeof x === "string" ? x : (() => { try { return JSON.stringify(x); } catch (e) { return String(x); } })());
  globalThis.__setTrades = (json) => { trades = JSON.parse(json); };
  globalThis.__meta = (rule) => {
    const r = asRule(rule);
    if (!r || typeof r.check !== "function")
      throw new Error("the file must end with: export default { name: \"…\", check(ctx) { … } }");
    return JSON.stringify({
      name: typeof r.name === "string" ? r.name.trim() : "",
      description: typeof r.description === "string" ? r.description.trim() : "",
    });
  };
  globalThis.__run = (rule, ctxJson, stateJson, tradeCount, maxAlerts) => {
    const r = asRule(rule);
    const alerts = [], logs = [];
    const ctx = JSON.parse(ctxJson);
    ctx.trades = trades.slice(0, tradeCount);
    ctx.state = JSON.parse(stateJson);
    ctx.alert = (text, opts) => {
      opts = opts || {};
      if (alerts.length >= maxAlerts) return;
      const t = show(text);
      const remind = Number(opts.remindMinutes);
      alerts.push({ text: t, key: opts.key == null ? t : String(opts.key), remind_min: remind > 0 ? remind : null });
    };
    ctx.log = (...a) => { if (logs.length < 50) logs.push(a.map(show).join(" ")); };
    globalThis.console = { log: ctx.log, info: ctx.log, warn: ctx.log, error: ctx.log };
    Date.now = () => ctx.now;
    const ret = r.check(ctx);
    if (ret && typeof ret.then === "function") throw new Error("check(ctx) must not be async");
    const state = ctx.state === undefined || ctx.state === null ? {} : ctx.state;
    return JSON.stringify({ alerts, logs, state });
  };
})();
"#;

fn caught(e: CaughtError<'_>) -> String {
    let s = match e {
        CaughtError::Exception(ex) => {
            let msg = ex.message().unwrap_or_default();
            let stack = ex.stack().unwrap_or_default();
            // Only the rule's own frames: the prelude's are noise to the author.
            let frames: Vec<&str> = stack
                .lines()
                .map(str::trim)
                .filter(|l| l.contains("rule.js"))
                .take(3)
                .collect();
            let msg = match msg.as_str() {
                "" => "error".to_string(),
                "interrupted" => format!("took longer than {RUN_MS} ms"),
                _ => msg,
            };
            if frames.is_empty() {
                msg
            } else {
                format!("{msg} ({})", frames.join(", "))
            }
        }
        CaughtError::Value(v) => format!(
            "threw {:?}",
            v.as_string()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| "a value".into())
        ),
        CaughtError::Error(e) => e.to_string(),
    };
    cut(&s, 600)
}

pub fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

/// One loaded rule. Not Send: build and use it on one thread (a blocking task).
pub struct Engine {
    // Field order matters: the context must be dropped before the runtime.
    cx: Context,
    _rt: Runtime,
    deadline: Arc<AtomicU64>,
    start: Instant,
    pub meta: Meta,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").field("meta", &self.meta).finish()
    }
}

impl Engine {
    pub fn load(source: &str) -> Result<Engine, String> {
        if source.len() > MAX_SOURCE {
            return Err(format!("the file is larger than {} KB", MAX_SOURCE / 1024));
        }
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_memory_limit(MEMORY);
        rt.set_max_stack_size(1 << 20);
        let start = Instant::now();
        let deadline = Arc::new(AtomicU64::new(RUN_MS));
        let d = deadline.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            start.elapsed().as_millis() as u64 > d.load(Ordering::Relaxed)
        })));
        let cx = Context::full(&rt).map_err(|e| e.to_string())?;
        let meta = cx.with(|ctx| -> Result<Meta, String> {
            ctx.eval::<(), _>(PRELUDE).catch(&ctx).map_err(caught)?;
            let m = Module::declare(ctx.clone(), "rule.js", source)
                .catch(&ctx)
                .map_err(caught)?;
            let (m, p) = m.eval().catch(&ctx).map_err(caught)?;
            p.finish::<()>().catch(&ctx).map_err(caught)?;
            let rule: JsValue = m.get("default").catch(&ctx).map_err(caught)?;
            if rule.is_undefined() {
                return Err("the file has no `export default { name, check(ctx) { … } }`".into());
            }
            ctx.globals()
                .set("__rule", rule.clone())
                .map_err(|e| e.to_string())?;
            let f: Function = ctx.globals().get("__meta").map_err(|e| e.to_string())?;
            let s: String = f.call((rule,)).catch(&ctx).map_err(caught)?;
            serde_json::from_str(&s).map_err(|e| e.to_string())
        })?;
        Ok(Engine {
            cx,
            _rt: rt,
            deadline,
            start,
            meta,
        })
    }

    fn arm(&self) {
        let now = self.start.elapsed().as_millis() as u64;
        self.deadline.store(now + RUN_MS, Ordering::Relaxed);
    }

    /// Closed trades, oldest first; each run sees the first `trade_count` of them.
    pub fn set_trades(&self, json: &str) -> Result<(), String> {
        // Parsing a long history may take longer than one run.
        let now = self.start.elapsed().as_millis() as u64;
        self.deadline.store(now + 5_000, Ordering::Relaxed);
        self.cx.with(|ctx| {
            let f: Function = ctx
                .globals()
                .get("__setTrades")
                .map_err(|e| e.to_string())?;
            f.call::<_, ()>((json,)).catch(&ctx).map_err(caught)
        })
    }

    pub fn run(&self, ctx_json: &str, state: &Value, trade_count: usize) -> Result<RunOut, String> {
        self.arm();
        let state_json = serde_json::to_string(state).map_err(|e| e.to_string())?;
        let out = self.cx.with(|ctx| -> Result<String, String> {
            let f: Function = ctx.globals().get("__run").map_err(|e| e.to_string())?;
            let rule: JsValue = ctx.globals().get("__rule").map_err(|e| e.to_string())?;
            f.call((rule, ctx_json, state_json, trade_count, MAX_ALERTS))
                .catch(&ctx)
                .map_err(caught)
        })?;
        if out.len() > MAX_STATE * 4 {
            return Err("the rule's output is too large".into());
        }
        let mut r: RunOut = serde_json::from_str(&out).map_err(|e| e.to_string())?;
        if serde_json::to_string(&r.state).map_or(0, |s| s.len()) > MAX_STATE {
            return Err(format!("ctx.state is larger than {} KB", MAX_STATE / 1024));
        }
        for a in &mut r.alerts {
            a.text = cut(a.text.trim(), MAX_TEXT);
            a.key = cut(&a.key, 200);
        }
        r.alerts.retain(|a| !a.text.is_empty());
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn runs_a_rule_and_keeps_state() {
        let e = Engine::load(
            r#"export default {
                name: " Big ", description: "d",
                check(ctx) {
                  ctx.state.n = (ctx.state.n || 0) + 1;
                  for (const p of ctx.positions) if (p.qty > 1) ctx.alert(`big ${p.symbol}`, { key: p.symbol, remindMinutes: 30 });
                  ctx.log("trades", ctx.trades.length, { now: Date.now() });
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            e.meta,
            Meta {
                name: "Big".into(),
                description: "d".into()
            }
        );
        e.set_trades(r#"[{"net": 1}, {"net": 2}, {"net": 3}]"#)
            .unwrap();
        let ctx = json!({"now": 42, "positions": [{"symbol": "BTC", "qty": 2}, {"symbol": "ETH", "qty": 1}]}).to_string();
        let r = e.run(&ctx, &json!({}), 2).unwrap();
        assert_eq!(
            r.alerts,
            vec![RuleAlert {
                text: "big BTC".into(),
                key: "BTC".into(),
                remind_min: Some(30.0)
            }]
        );
        assert_eq!(r.state, json!({"n": 1}));
        assert_eq!(r.logs, vec![r#"trades 2 {"now":42}"#]);
        let r = e.run(&ctx, &r.state, 3).unwrap();
        assert_eq!(r.state, json!({"n": 2}));
    }

    #[test]
    fn a_plain_function_is_a_rule() {
        let e = Engine::load("export default function (ctx) { ctx.alert('hi') }").unwrap();
        assert_eq!(e.meta.name, "");
        let r = e.run("{}", &json!({}), 0).unwrap();
        assert_eq!(r.alerts[0].key, "hi");
    }

    #[test]
    fn stops_runaway_rules() {
        let e = Engine::load("export default { check() { for (;;) {} } }").unwrap();
        let err = e.run("{}", &json!({}), 0).unwrap_err();
        assert!(err.contains("took longer"), "{err}");
        // A fresh run gets a fresh budget.
        let e = Engine::load("let n = 0; export default { check(ctx) { if (n++ === 0) for (;;) {} ctx.alert('ok') } }").unwrap();
        assert!(e.run("{}", &json!({}), 0).is_err());
        assert_eq!(e.run("{}", &json!({}), 0).unwrap().alerts.len(), 1);
        let e = Engine::load(
            "export default { check() { const a = []; for (;;) a.push(new Array(1e5).fill(1)); } }",
        )
        .unwrap();
        assert!(e.run("{}", &json!({}), 0).is_err());
        assert!(Engine::load("for (;;) {}")
            .unwrap_err()
            .contains("took longer"));
    }

    #[test]
    fn explains_bad_files() {
        assert!(Engine::load("export default {").is_err());
        assert!(Engine::load("const x = 1;")
            .unwrap_err()
            .contains("export default"));
        assert!(Engine::load("export default { name: 'x' }")
            .unwrap_err()
            .contains("check(ctx)"));
        let e = Engine::load("export default { check(ctx) { ctx.nope.x } }").unwrap();
        let err = e.run("{}", &json!({}), 0).unwrap_err();
        assert!(
            err.contains("undefined") && err.contains("rule.js"),
            "{err}"
        );
        let e = Engine::load("export default { async check(ctx) {} }").unwrap();
        assert!(e.run("{}", &json!({}), 0).unwrap_err().contains("async"));
    }

    #[test]
    fn has_no_way_out() {
        let e = Engine::load(
            "export default { check(ctx) { ctx.alert([typeof require, typeof fetch, typeof std, typeof os, typeof XMLHttpRequest, typeof process].join(',')) } }",
        )
        .unwrap();
        let r = e.run("{}", &json!({}), 0).unwrap();
        assert_eq!(
            r.alerts[0].text,
            "undefined,undefined,undefined,undefined,undefined,undefined"
        );
        assert!(Engine::load("import * as os from 'os'; export default { check() {} }").is_err());
    }

    #[test]
    fn caps_alerts_text_and_state() {
        let e = Engine::load("export default { check(ctx) { for (let i = 0; i < 100; i++) ctx.alert('x'.repeat(2000) + i) } }").unwrap();
        let r = e.run("{}", &json!({}), 0).unwrap();
        assert_eq!(r.alerts.len(), MAX_ALERTS);
        assert_eq!(r.alerts[0].text.chars().count(), MAX_TEXT + 1);
        let e =
            Engine::load("export default { check(ctx) { ctx.state.big = 'x'.repeat(100000) } }")
                .unwrap();
        assert!(e
            .run("{}", &json!({}), 0)
            .unwrap_err()
            .contains("ctx.state"));
    }
}
