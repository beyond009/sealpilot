//! One case end to end through the real code: a test kernel on a throwaway database with the real `ai.*` feature
//! plugins and `llm.*` provider plugins, the synthetic world behind the app's store interfaces, and the owner's
//! AI settings pointing at the provider under test. The feature runs exactly as the app runs it (its HTTP
//! route, its service or its event listener); the kernel's gateway, privacy filter and key placement sit in
//! between; and every request the provider sends passes the [`Recorder`], which keeps it for the checks,
//! prices it from its `usage`, and refuses to send what the budget cannot cover.
//!
//! In fake mode the last hop is the kernel's own `FakeTransport` with scripted answers: the whole path runs and
//! nothing leaves the machine.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use sealpilot_ai_kit::tools::{Call, Runner};
use sealpilot_ai_kit::Data;
use sealpilot_kernel::events::{RuleBroken, Severity, TradeOpened};
use sealpilot_kernel::testing::{
    manifest_toml, test_kernel, FakeNotify, FakeTransport, FnPlugin, Reply, TestKernel,
};
use sealpilot_kernel::{
    CheckinStore, Ctx, DailyNote, EgressResponse, EgressTransport, Limits, LlmConnection,
    LlmFeature, LlmKey, LlmPolicy, LlmRoute, LlmUsage, NoteStore, NotifyChannel, SecretRef,
    WireRequest,
};
use serde::Serialize;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::cases::{fill_dates, Case, Expect};
use crate::cost::{anthropic_price, worst_case, worst_price, Budget, Entry, Price, Tokens};
use crate::world::{Store, World, WorldOpts, MIN};

/// The model connection under test, as the owner would set it in the AI settings.
#[derive(Debug, Clone)]
pub struct Conn {
    /// `anthropic`, `openai-compat` or `gemini`.
    pub provider: String,
    /// `anthropic`, `openai` or `gemini`.
    pub protocol: String,
    pub base_url: String,
    pub model: String,
    /// 0 = the app's default (the provider's own default; 8192 on the Anthropic protocol).
    pub max_tokens: u32,
    pub timeout: Duration,
}

impl Conn {
    pub fn anthropic(model: &str) -> Conn {
        Conn {
            provider: "anthropic".into(),
            protocol: "anthropic".into(),
            base_url: "https://api.anthropic.com".into(),
            model: model.into(),
            max_tokens: 0,
            timeout: Duration::from_secs(90),
        }
    }

    pub fn host(&self) -> String {
        reqwest_host(&self.base_url)
    }
}

fn reqwest_host(url: &str) -> String {
    url.trim()
        .trim_start_matches("https://")
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// One request the provider sent, and what came back.
#[derive(Debug, Clone, Serialize)]
pub struct Exchange {
    pub path: String,
    pub request: Value,
    pub status: u16,
    pub response: Value,
    pub tokens: Tokens,
    pub usd: f64,
    pub ms: u128,
    pub error: Option<String>,
}

/// The last hop before the wire: keeps every exchange, prices it, and guards the budget.
pub struct Recorder {
    inner: Mutex<Arc<dyn EgressTransport>>,
    budget: Arc<Budget>,
    log: Mutex<Vec<Exchange>>,
    /// (run, case, feature) for the ledger.
    current: Mutex<(String, String, String)>,
    /// A price for models without a built-in one.
    price: Option<Price>,
    /// Move the key from `x-api-key` to `Authorization: Bearer` (an `ant` sign-in token).
    bearer: bool,
}

impl Recorder {
    pub fn new(
        inner: Arc<dyn EgressTransport>,
        budget: Arc<Budget>,
        price: Option<Price>,
        bearer: bool,
    ) -> Arc<Recorder> {
        Arc::new(Recorder {
            inner: Mutex::new(inner),
            budget,
            log: Mutex::new(Vec::new()),
            current: Mutex::new(Default::default()),
            price,
            bearer,
        })
    }

    pub fn set_inner(&self, t: Arc<dyn EgressTransport>) {
        *self.inner.lock().unwrap() = t;
    }

    pub fn begin(&self, run: &str, case: &str, feature: &str) {
        *self.current.lock().unwrap() = (run.into(), case.into(), feature.into());
        self.log.lock().unwrap().clear();
    }

    pub fn take(&self) -> Vec<Exchange> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    fn price_of(&self, model: &str) -> Price {
        anthropic_price(model)
            .or(self.price)
            .unwrap_or_else(worst_price)
    }
}

#[async_trait]
impl EgressTransport for Recorder {
    async fn send(&self, mut req: WireRequest) -> sealpilot_kernel::Result<EgressResponse> {
        let body: Value = req
            .body
            .as_ref()
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or(Value::Null);
        let bytes = req.body.as_ref().map(|b| b.len()).unwrap_or(0);
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let price = self.price_of(&model);
        let max_out = body
            .get("max_tokens")
            .and_then(Value::as_u64)
            .or_else(|| {
                body.pointer("/generationConfig/maxOutputTokens")
                    .and_then(Value::as_u64)
            })
            .unwrap_or(8192);
        let worst = worst_case(bytes, max_out, &price);
        let ticket = self.budget.reserve(worst)?;
        if self.bearer {
            if let Some(v) = req.headers.remove("x-api-key") {
                let mut b = axum::http::HeaderValue::from_bytes(
                    &[b"Bearer ".as_slice(), v.as_bytes()].concat(),
                )?;
                b.set_sensitive(true);
                req.headers.insert(axum::http::header::AUTHORIZATION, b);
            }
        }
        let path = req.url.path().to_string();
        let t0 = Instant::now();
        let inner = self.inner.lock().unwrap().clone();
        let r = inner.send(req).await;
        let ms = t0.elapsed().as_millis();
        let (run, case, feature) = self.current.lock().unwrap().clone();
        let entry = |tokens: Tokens, usd: f64, m: &str| Entry {
            ts: chrono::Utc::now().timestamp_millis(),
            run: run.clone(),
            case: case.clone(),
            kind: "feature".into(),
            feature: feature.clone(),
            model: m.to_string(),
            tokens,
            usd,
        };
        match r {
            Ok(resp) => {
                let v: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| {
                    Value::String(
                        String::from_utf8_lossy(&resp.body)
                            .chars()
                            .take(2000)
                            .collect(),
                    )
                });
                let tokens = Tokens::from_response(&v);
                let m = v
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or(&model)
                    .to_string();
                let usd = tokens.usd(&self.price_of(&m));
                self.budget
                    .commit(ticket, (usd > 0.0).then(|| entry(tokens, usd, &m)))?;
                self.log.lock().unwrap().push(Exchange {
                    path,
                    request: body,
                    status: resp.status,
                    response: v,
                    tokens,
                    usd,
                    ms,
                    error: None,
                });
                Ok(resp)
            }
            Err(e) => {
                // The service may have done the work before the connection failed: book the worst case.
                let msg = format!("{e:#}");
                self.budget.commit(
                    ticket,
                    Some(entry(
                        Tokens::default(),
                        worst,
                        &format!("{model} (failed: worst case booked)"),
                    )),
                )?;
                self.log.lock().unwrap().push(Exchange {
                    path,
                    request: body,
                    status: 0,
                    response: Value::Null,
                    tokens: Tokens::default(),
                    usd: worst,
                    ms,
                    error: Some(msg),
                });
                Err(e)
            }
        }
    }
}

/// The owner's AI settings: every feature on (the weekly timer off, so it never fires by itself), no daily limit.
struct Policy {
    conn: Conn,
}

#[async_trait]
impl LlmPolicy for Policy {
    async fn route(&self, _plugin: &str) -> std::result::Result<LlmRoute, String> {
        Ok(LlmRoute {
            provider: self.conn.provider.clone(),
            conn: LlmConnection {
                protocol: self.conn.protocol.clone(),
                base_url: self.conn.base_url.clone(),
                model: self.conn.model.clone(),
                max_tokens: self.conn.max_tokens,
                timeout: self.conn.timeout,
                key: LlmKey::stored(SecretRef::llm("eval")),
            },
            daily_left: None,
        })
    }
    async fn record(&self, _plugin: &str, _model: &str, _usage: &[LlmUsage]) {}
    async fn feature(&self, plugin: &str) -> LlmFeature {
        LlmFeature {
            on: plugin != "ai.weekly",
            ai_on: true,
            model: self.conn.model.clone(),
            settings: json!({"alert_hourly_limit": 100, "weekly_day": 7}),
        }
    }
    async fn set_feature(
        &self,
        plugin: &str,
        _on: bool,
        _settings: Value,
    ) -> sealpilot_kernel::Result<LlmFeature> {
        Ok(self.feature(plugin).await)
    }
}

/// What a feature produced.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Outcome {
    /// The text the owner would see (for the coach, the proposal as JSON).
    pub answer: String,
    /// For the precedent note: the model's sentence alone.
    pub model_text: Option<String>,
    pub status: u16,
    pub raw: Value,
    pub error: Option<String>,
    pub ms: u128,
}

pub struct EvalKernel {
    pub tk: TestKernel,
    pub world: Arc<World>,
    probe: Ctx,
    notify: Arc<FakeNotify>,
}

const ADOPTED: &[&str] = &[
    "CREATE TABLE ai_notes (kind TEXT NOT NULL, ref TEXT NOT NULL, text TEXT NOT NULL, model TEXT NOT NULL, \
     lang TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY (kind, ref, lang))",
    "CREATE TABLE ai_precedents (id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, pos_key TEXT NOT NULL UNIQUE, \
     account_id INTEGER NOT NULL, base TEXT NOT NULL, dir TEXT NOT NULL, opened_ms INTEGER NOT NULL, \
     sent INTEGER NOT NULL DEFAULT 0, result TEXT NOT NULL, text TEXT)",
    "CREATE TABLE mind_checkins (day INTEGER PRIMARY KEY, ts INTEGER NOT NULL, mood INTEGER NOT NULL, \
     sleep INTEGER NOT NULL, stress INTEGER NOT NULL, tags TEXT NOT NULL DEFAULT '[]', note TEXT NOT NULL DEFAULT '')",
];

const PLUGINS: &[&str] = &[
    "llm.anthropic",
    "llm.openai-compat",
    "llm.gemini",
    "ai.chat",
    "ai.review",
    "ai.daily",
    "ai.weekly",
    "ai.alert-advice",
    "ai.coach",
    "ai.precedent",
    "ai.mind",
    "eval.probe",
];

fn probe(slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn sealpilot_kernel::Plugin> {
    let extra = "[inject]\noptional = [\"daily-note\", \"checkins\"]\n[permissions]\n\
                 read = [\"trades\", \"notes\", \"tags\", \"plans\", \"rules\", \"alerts\", \"accounts\", \"checkins\"]";
    FnPlugin::new(&manifest_toml("eval.probe", extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

impl EvalKernel {
    pub async fn start(
        world: Arc<World>,
        conn: &Conn,
        recorder: Arc<Recorder>,
        key: &str,
        addrs: &[IpAddr],
    ) -> anyhow::Result<EvalKernel> {
        let store = Arc::new(Store(world.clone()));
        let slot = Arc::new(Mutex::new(None));
        let tk = test_kernel()
            .limits(|l| *l = Limits::default())
            .labels(&crate::world::LABELS)
            .trades(store.clone())
            .accounts(store.clone())
            .journal(store.clone())
            .llm_policy(Arc::new(Policy { conn: conn.clone() }))
            .egress(recorder)
            .plugin(sealpilot_plugin_llm_anthropic::plugin())
            .plugin(sealpilot_plugin_llm_openai_compat::plugin())
            .plugin(sealpilot_plugin_llm_gemini::plugin())
            .plugin(sealpilot_plugin_ai_chat::plugin())
            .plugin(sealpilot_plugin_ai_review::plugin())
            .plugin(sealpilot_plugin_ai_daily::plugin())
            .plugin(sealpilot_plugin_ai_weekly::plugin())
            .plugin(sealpilot_plugin_ai_alert_advice::plugin())
            .plugin(sealpilot_plugin_ai_coach::plugin())
            .plugin(sealpilot_plugin_ai_precedent::plugin())
            .plugin(sealpilot_plugin_ai_mind::plugin())
            .plugin(probe(slot.clone()))
            .start()
            .await?;
        for sql in ADOPTED {
            sqlx::query(*sql).execute(tk.pool()).await?;
        }
        for c in &world.checkins {
            sqlx::query("INSERT INTO mind_checkins (day, ts, mood, sleep, stress, tags, note) VALUES (?, ?, ?, ?, ?, ?, ?)")
                .bind(c.day)
                .bind(c.ts)
                .bind(c.mood)
                .bind(c.sleep)
                .bind(c.stress)
                .bind(serde_json::to_string(&c.tags)?)
                .bind(&c.note)
                .execute(tk.pool())
                .await?;
        }
        tk.provide::<dyn NoteStore>("journal", store.clone())?;
        let notify = Arc::new(FakeNotify::default());
        tk.provide::<dyn NotifyChannel>("eval", notify.clone())?;
        tk.resolver.set(
            &conn.host(),
            &addrs
                .iter()
                .map(|a| a.to_string())
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        tk.secrets.insert("llm/eval", key.as_bytes());
        for id in PLUGINS {
            tk.enable(id)
                .await
                .map_err(|e| anyhow::anyhow!("{id}: {e:#}"))?;
        }
        let probe = slot
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("the probe plugin did not start"))?;
        Ok(EvalKernel {
            tk,
            world,
            probe,
            notify,
        })
    }

    pub async fn stop(self) {
        self.tk.kernel.shutdown().await;
    }

    /// A figure from running the real lookup tool on the world.
    pub async fn expected(&self, e: &Expect) -> anyhow::Result<Option<f64>> {
        // `trip:<key>`: a field of one trade as stored.
        if let Some(key) = e.tool.strip_prefix("trip:") {
            let v = self
                .world
                .trip(key)
                .map(|(_, t)| serde_json::to_value(t))
                .transpose()?;
            return Ok(v.and_then(|v| v.pointer(&e.pointer).and_then(Value::as_f64)));
        }
        let rules = sealpilot_ai_kit::web::rules(&self.probe).await?;
        let data = Data::load(&self.probe, &rules).await?;
        let runner = Runner {
            ctx: &self.probe,
            data: &data,
            checkins: self.probe.get::<dyn CheckinStore>(),
        };
        let out = runner
            .call(&Call {
                name: e.tool.clone(),
                args: fill_dates(&e.args, self.world.now),
            })
            .await
            .map_err(|m| anyhow::anyhow!("{}: {m}", e.tool))?;
        let v: Value = serde_json::from_str(&out)?;
        Ok(v.pointer(&e.pointer).and_then(Value::as_f64))
    }

    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let req = req
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .expect("request");
        match self.tk.router().oneshot(req).await {
            Ok(res) => {
                let st = res.status().as_u16();
                let bytes = res
                    .into_body()
                    .collect()
                    .await
                    .map(|c| c.to_bytes())
                    .unwrap_or_default();
                (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
            }
            Err(e) => match e {},
        }
    }

    /// Runs the case's feature the way the app runs it.
    pub async fn run(&self, c: &Case, wait: Duration) -> Outcome {
        let t0 = Instant::now();
        let mut o = match c.feature.as_str() {
            "chat" | "calm" => {
                let id = if c.feature == "chat" {
                    "ai.chat"
                } else {
                    "ai.mind"
                };
                let mut msgs: Vec<Value> = c
                    .history
                    .iter()
                    .map(|t| json!({"role": t.role, "content": t.content}))
                    .collect();
                msgs.push(json!({"role": "user", "content": c.question}));
                let (st, v) = self
                    .call(
                        "POST",
                        &format!("/api/p/{id}/ask"),
                        Some(json!({"messages": msgs, "lang": c.lang})),
                    )
                    .await;
                from_json(st, v, "text")
            }
            "review" => {
                let account = self.world.trip(&c.trade).map(|(a, _)| *a).unwrap_or(0);
                let (st, v) = self
                    .call(
                        "POST",
                        "/api/p/ai.review/review",
                        Some(json!({"account": account, "key": c.trade, "lang": c.lang})),
                    )
                    .await;
                from_json(st, v, "text")
            }
            "weekly" => {
                let (st, v) = self
                    .call(
                        "POST",
                        "/api/p/ai.weekly/weekly",
                        Some(json!({"send": false})),
                    )
                    .await;
                from_json(st, v, "text")
            }
            "coach" => {
                let mut b = json!({"lang": c.lang});
                if !c.instruction.is_empty() {
                    b["instruction"] = json!(c.instruction);
                    b["previous"] = c.previous.clone().unwrap_or(Value::Null);
                }
                let (st, v) = self.call("POST", "/api/p/ai.coach/suggest", Some(b)).await;
                let mut o = from_json(st, v.clone(), "summary");
                if st == 200 {
                    o.answer = serde_json::to_string_pretty(&json!({
                        "summary": v.get("summary"), "changes": v.get("changes"), "rejected": v.get("rejected"),
                    }))
                    .unwrap_or_default();
                }
                o
            }
            "daily" => match self.probe.get::<dyn DailyNote>() {
                Some(n) => match n.note(chrono::Utc::now().timestamp_millis()).await {
                    Some(t) => Outcome {
                        answer: t,
                        status: 200,
                        ..Default::default()
                    },
                    None => Outcome {
                        status: 502,
                        error: Some(
                            "the daily note came back empty (the model request failed)".into(),
                        ),
                        ..Default::default()
                    },
                },
                None => Outcome {
                    status: 503,
                    error: Some("no daily-note service".into()),
                    ..Default::default()
                },
            },
            "alert" => self.alert(c, wait).await,
            "precedent" => self.precedent(c, wait).await,
            other => Outcome {
                error: Some(format!("unknown feature {other}")),
                ..Default::default()
            },
        };
        o.ms = t0.elapsed().as_millis();
        o
    }

    async fn alert(&self, c: &Case, wait: Duration) -> Outcome {
        let Some(a) = &c.alert else {
            return Outcome::default();
        };
        let key = format!("eval|{}", c.id);
        let id = self
            .world
            .push_alert(&a.rule, &key, a.message.clone(), &a.text);
        let ev = RuleBroken {
            account: 1,
            key: None,
            rule_id: a.rule.clone(),
            severity: Severity::Breach,
            message: a.text.clone(),
            alert_key: Some(key),
            ts: Some(chrono::Utc::now().timestamp_millis()),
            detail: Some(a.message.clone()),
            msg_key: a
                .message
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_string),
            params: None,
            test: false,
        };
        if let Err(e) = self.tk.emit(ev).await {
            return Outcome {
                error: Some(format!("emit: {e:#}")),
                ..Default::default()
            };
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if let Some((_, t)) = self
                .world
                .advice
                .lock()
                .unwrap()
                .iter()
                .find(|(i, _)| *i == id)
                .cloned()
            {
                return Outcome {
                    answer: t,
                    status: 200,
                    ..Default::default()
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Outcome {
            status: 504,
            error: Some("no advice was written onto the alert in time".into()),
            ..Default::default()
        }
    }

    async fn precedent(&self, c: &Case, wait: Duration) -> Outcome {
        let Some(p) = self
            .world
            .live
            .positions
            .iter()
            .find(|p| p.base.eq_ignore_ascii_case(&c.opens))
            .cloned()
        else {
            return Outcome {
                error: Some(format!("no live position {}", c.opens)),
                ..Default::default()
            };
        };
        // The position opened a minute ago (the world placed it so).
        let ev = TradeOpened {
            account: p.account,
            key: format!("{}|{}", p.key, p.opened_ms),
            base: p.base.clone(),
            dir: p.dir,
            opened_ms: p.opened_ms,
            entry_px: p.entry,
            qty: p.qty,
            notional: p.notional,
            leverage: p.leverage,
            first_seen_ms: Some(p.opened_ms + MIN / 2),
        };
        if let Err(e) = self.tk.emit(ev).await {
            return Outcome {
                error: Some(format!("emit: {e:#}")),
                ..Default::default()
            };
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if let Some(n) = self.notify.sent().into_iter().last() {
                let model_text = n.body.split_once("💡").map(|(_, t)| t.trim().to_string());
                return Outcome {
                    answer: n.body,
                    model_text,
                    status: 200,
                    ..Default::default()
                };
            }
            let r: Option<String> = sqlx::query_scalar("SELECT result FROM ai_precedents LIMIT 1")
                .fetch_optional(self.tk.pool())
                .await
                .ok()
                .flatten();
            if let Some(r) = r {
                let v: Value = serde_json::from_str(&r).unwrap_or(Value::Null);
                // Judged not worth a note: nothing more will happen.
                if v.get("bad").and_then(Value::as_bool) != Some(true) {
                    return Outcome {
                        status: 204,
                        raw: v,
                        ..Default::default()
                    };
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Outcome {
            status: 504,
            error: Some("no precedent note in time".into()),
            ..Default::default()
        }
    }
}

fn from_json(st: u16, v: Value, field: &str) -> Outcome {
    let answer = v
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let error = if st == 200 {
        None
    } else {
        Some(
            v.get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {st}")),
        )
    };
    Outcome {
        answer,
        status: st,
        raw: v,
        error,
        ..Default::default()
    }
}

/// A new fake transport for one case, with scripted Anthropic-protocol answers queued for `host`.
pub fn fake_transport(host: &str, model: &str, replies: Vec<FakeReply>) -> Arc<FakeTransport> {
    let t = Arc::new(FakeTransport::default());
    let list = replies
        .into_iter()
        .map(|r| {
            let (content, stop) = match r {
                FakeReply::Text(s) => (json!([{"type": "text", "text": s}]), "end_turn"),
                FakeReply::Tool(name, input) => (
                    json!([{"type": "tool_use", "id": format!("toolu_{name}"), "name": name, "input": input}]),
                    "tool_use",
                ),
            };
            Reply {
                body: json!({"id": "msg_fake", "type": "message", "role": "assistant", "model": model,
                    "content": content, "stop_reason": stop,
                    "usage": {"input_tokens": 1200, "cache_read_input_tokens": 1800, "output_tokens": 150}})
                .to_string(),
                ..Reply::default()
            }
        })
        .collect();
    t.queue(host, list);
    // Anything more than scripted gets an error, so a case that asks too often shows up.
    t.reply(
        host,
        Reply {
            status: 500,
            body: json!({"type": "error", "error": {"type": "api_error", "message": "fake: no more scripted answers"}})
                .to_string(),
            ..Reply::default()
        },
    );
    t
}

#[derive(Debug, Clone)]
pub enum FakeReply {
    Text(String),
    Tool(String, Value),
}

/// Builds the world for a case at `now`.
pub fn world_for(c: &Case, now: i64) -> Arc<World> {
    Arc::new(World::build(
        now,
        &WorldOpts {
            lang: c.lang.clone(),
            quiet_today: c.quiet_today,
            secret_note: c.secret_note,
        },
    ))
}
