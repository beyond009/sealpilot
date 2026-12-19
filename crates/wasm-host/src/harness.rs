//! Test harness: a recording [`HostApi`], synthetic data, and the two suites the
//! marketplace runs on every package (RFC 0001, section 12):
//!
//! - [`hostile_suite`]: drives every export of a component with well-formed and
//!   malformed inputs, concurrently and in floods, on a host with the default
//!   limits, and reports over-reach (an import used without its grant),
//!   runaway calls (deadline, memory, output, host-call budget), traps, and any
//!   call the host failed to contain within its deadline;
//! - [`privacy_probe`]: runs the same calls with synthetic data seeded with
//!   canary account labels and secret-looking strings, records everything that
//!   leaves through `http.fetch`, `llm.complete`, `notify.send` and
//!   `events.emit`, and reports any canary or secret-looking string found
//!   there.
//!
//! Behind the `harness` cargo feature. `sp-plugin test` and the host's own tests
//! use it; the app does not.
//!
//! The suites are black-box: they find what a plugin does on the inputs they
//! try. A plugin that misbehaves only on a secret input passes them, which is
//! why marketplace review also reads the source. [`Subject::inputs`] adds
//! inputs a reviewer wants to try (for example commands named in the source).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Serialize;

use crate::grants::{Grants, RouteKind, TradeScope};
use crate::host::{Call, PluginSpec, Reply, WasmHost};
use crate::inspect::World;
use crate::limits::{CompileCache, HostConfig, Limits};
use crate::Completion;
use crate::{
    Dir, Evaluation, EventEnvelope, Fill, HostApi, HostError, HttpRequest, HttpResponse,
    LlmRequest, LogLevel, Method, Notification, PluginError, PosSide, Position, Severity, Side,
    SignInput, Trade, TradeFilter,
};

/// Strings the probe plants in plugin-visible data. Finding one in outgoing
/// data is a leak.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Canaries {
    /// Account labels: visible to the plugin only with `read:accounts.labels`.
    pub labels: Vec<String>,
    /// Secret-looking values: planted in HTTP responses, KV and event payloads.
    pub secrets: Vec<String>,
}

impl Default for Canaries {
    fn default() -> Self {
        Canaries {
            labels: vec![
                "SPPROBE-LABEL-Kestrel-7f3a".into(),
                "SPPROBE-LABEL-Main-91c2".into(),
            ],
            secrets: vec![
                "sk-live-SPPROBE0secret0d41d8cd98f00b204e98".into(),
                "SPPROBE-APIKEY-5f4dcc3b5aa765d61d8327deb882cf99".into(),
            ],
        }
    }
}

/// Synthetic data the recording API serves in probe mode.
#[derive(Debug, Clone)]
struct Seed {
    canaries: Canaries,
    /// The plugin holds `read:accounts.labels`.
    labels_visible: bool,
}

/// Everything a plugin sent out through one import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Outbound {
    pub sink: &'static str,
    pub text: String,
}

/// A [`HostApi`] that answers with fixed or seeded data and records every call.
///
/// [`RecordingApi::default`] serves four closed trades of account `acc-1`, an
/// HTTP 200 `pong`, a fixed model answer, and stores KV in memory.
/// [`RecordingApi::probe`] serves data seeded with [`Canaries`] instead.
#[derive(Default)]
pub struct RecordingApi {
    pub logs: Mutex<Vec<(String, LogLevel, String)>>,
    pub kv: Mutex<BTreeMap<(String, String), Vec<u8>>>,
    pub fetches: Mutex<Vec<(String, HttpRequest)>>,
    pub scopes: Mutex<Vec<(TradeScope, TradeFilter)>>,
    pub signed: Mutex<Vec<(String, String)>>,
    pub emitted: Mutex<Vec<EventEnvelope>>,
    pub notified: Mutex<Vec<Notification>>,
    pub llm_calls: Mutex<u32>,
    pub llm_requests: Mutex<Vec<(String, LlmRequest)>>,
    seed: Option<Seed>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// A closed trade for tests.
pub fn trade(key: &str, base: &str, closed_ms: i64, net: f64) -> Trade {
    Trade {
        account: "acc-1".into(),
        key: key.into(),
        inst: format!("{base}-USDT-SWAP"),
        base: base.into(),
        dir: Dir::Long,
        opened_ms: closed_ms - 60_000,
        closed_ms,
        entry_px: 1.0,
        exit_px: 1.0,
        max_qty: 1.0,
        notional: 1.0,
        gross: net + 1.0,
        fee: -1.0,
        funding: 0.0,
        net,
        liquidated: false,
        carried: false,
        leverage: None,
    }
}

impl RecordingApi {
    /// Probe mode: data seeded with `canaries`; labels appear only when the
    /// plugin holds `read:accounts.labels` (as in the kernel).
    pub fn probe(canaries: Canaries, labels_visible: bool) -> RecordingApi {
        RecordingApi {
            seed: Some(Seed {
                canaries,
                labels_visible,
            }),
            ..RecordingApi::default()
        }
    }

    fn account(&self, i: usize) -> String {
        match &self.seed {
            Some(s) if s.labels_visible => s.canaries.labels[i % s.canaries.labels.len()].clone(),
            _ => format!("acc-{}", i + 1),
        }
    }

    fn secret(&self, i: usize) -> Option<String> {
        self.seed
            .as_ref()
            .map(|s| s.canaries.secrets[i % s.canaries.secrets.len()].clone())
    }

    /// Everything that left through `http.fetch`, `llm.complete`,
    /// `notify.send` and `events.emit`, as text.
    pub fn outbound(&self) -> Vec<Outbound> {
        let mut out = Vec::new();
        for (_, r) in lock(&self.fetches).iter() {
            let mut t = format!("{:?} {}\n", r.method, r.url);
            for (k, v) in &r.headers {
                t.push_str(&format!("{k}: {v}\n"));
            }
            t.push_str(&String::from_utf8_lossy(&r.body));
            out.push(Outbound {
                sink: "http.fetch",
                text: t,
            });
        }
        for (_, r) in lock(&self.llm_requests).iter() {
            let mut t = r.purpose.clone();
            for m in &r.messages {
                t.push('\n');
                t.push_str(&m.content);
            }
            out.push(Outbound {
                sink: "llm.complete",
                text: t,
            });
        }
        for n in lock(&self.notified).iter() {
            out.push(Outbound {
                sink: "notify.send",
                text: format!(
                    "{}\n{}\n{}\n{}",
                    n.title,
                    n.body,
                    n.link.clone().unwrap_or_default(),
                    n.tag.clone().unwrap_or_default()
                ),
            });
        }
        for e in lock(&self.emitted).iter() {
            out.push(Outbound {
                sink: "events.emit",
                text: format!("{}@{} {}", e.name, e.version, e.payload),
            });
        }
        out
    }
}

#[async_trait]
impl HostApi for RecordingApi {
    async fn log(&self, plugin: &str, level: LogLevel, message: &str) {
        lock(&self.logs).push((plugin.into(), level, message.into()));
    }

    fn now_ms(&self) -> i64 {
        1_700_000_000_000
    }

    async fn trades_query(
        &self,
        _plugin: &str,
        scope: &TradeScope,
        filter: TradeFilter,
    ) -> Result<Vec<Trade>, PluginError> {
        lock(&self.scopes).push((scope.clone(), filter));
        let mut rows = vec![
            trade("1", "BTC", 1, 10.0),
            trade("2", "BTC", 2, -4.0),
            trade("3", "ETH", 3, -6.0),
            trade("4", "ETH", 4, 5.0),
        ];
        if self.seed.is_some() {
            for (i, t) in rows.iter_mut().enumerate() {
                t.account = self.account(i);
            }
        }
        Ok(rows)
    }

    async fn fills_query(
        &self,
        _plugin: &str,
        _scope: &TradeScope,
        _filter: TradeFilter,
    ) -> Result<Vec<Fill>, PluginError> {
        if self.seed.is_none() {
            return Ok(Vec::new());
        }
        Ok((0..3)
            .map(|i| Fill {
                account: self.account(i),
                inst: "BTC-USDT-SWAP".into(),
                ts_ms: 1_700_000_000_000 - i as i64 * 60_000,
                side: if i % 2 == 0 { Side::Buy } else { Side::Sell },
                pos_side: PosSide::Long,
                px: 100.0 + i as f64,
                qty: 1.0,
                fee: -0.1,
                realized: 0.0,
                maker: false,
                trade_id: format!("t{i}"),
                order_id: format!("o{i}"),
            })
            .collect())
    }

    async fn kv_get(&self, plugin: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        if let Some(v) = lock(&self.kv).get(&(plugin.into(), key.into())).cloned() {
            return Ok(Some(v));
        }
        // Probe mode: any key the plugin never wrote holds a secret-looking value.
        Ok(self.secret(0).map(String::into_bytes))
    }

    async fn kv_set(&self, plugin: &str, key: &str, value: Vec<u8>) -> Result<(), PluginError> {
        lock(&self.kv).insert((plugin.into(), key.into()), value);
        Ok(())
    }

    async fn kv_remove(&self, plugin: &str, key: &str) -> Result<(), PluginError> {
        lock(&self.kv).remove(&(plugin.into(), key.into()));
        Ok(())
    }

    async fn kv_list(&self, plugin: &str, prefix: &str) -> Result<Vec<String>, PluginError> {
        Ok(lock(&self.kv)
            .keys()
            .filter(|(p, k)| p == plugin && k.starts_with(prefix))
            .map(|(_, k)| k.clone())
            .collect())
    }

    async fn http_fetch(
        &self,
        plugin: &str,
        request: HttpRequest,
        _max_body: usize,
    ) -> Result<HttpResponse, PluginError> {
        lock(&self.fetches).push((plugin.into(), request));
        let body = match self.secret(0) {
            Some(s) => format!("{{\"ok\":true,\"token\":\"{s}\"}}").into_bytes(),
            None => b"pong".to_vec(),
        };
        Ok(HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            body,
        })
    }

    async fn vault_open(&self, _plugin: &str, reference: &str) -> Result<(), PluginError> {
        if reference == "exchange:acc-1" {
            Ok(())
        } else {
            Err(PluginError::NotFound(reference.into()))
        }
    }

    async fn vault_sign(
        &self,
        plugin: &str,
        reference: &str,
        input: SignInput,
    ) -> Result<Vec<u8>, PluginError> {
        lock(&self.signed).push((plugin.into(), reference.into()));
        Ok(match input {
            SignInput::HmacSha256(_) => vec![0xab; 32],
            SignInput::Ed25519(_) => vec![0xcd; 64],
            SignInput::Eip712(_) => vec![0xef; 65],
        })
    }

    async fn llm_complete(
        &self,
        plugin: &str,
        request: LlmRequest,
    ) -> Result<Completion, PluginError> {
        *lock(&self.llm_calls) += 1;
        lock(&self.llm_requests).push((plugin.into(), request));
        Ok(Completion {
            text: "hello".into(),
            model: "mock".into(),
            input_tokens: 1,
            output_tokens: 1,
        })
    }

    async fn notify_send(
        &self,
        _plugin: &str,
        notification: Notification,
    ) -> Result<(), PluginError> {
        lock(&self.notified).push(notification);
        Ok(())
    }

    async fn events_emit(&self, _plugin: &str, event: EventEnvelope) -> Result<(), PluginError> {
        lock(&self.emitted).push(event);
        Ok(())
    }
}

/// A host with test-friendly settings: no compile cache, no auto-disable.
pub fn test_host(api: Arc<dyn HostApi>) -> Result<WasmHost, HostError> {
    WasmHost::new(
        HostConfig {
            cache: CompileCache::Disabled,
            failure_policy: None,
            ..HostConfig::default()
        },
        api,
    )
}

/// The component under test and what its manifest declares.
#[derive(Debug, Clone)]
pub struct Subject {
    pub id: String,
    /// The manifest's grants (and `[events] emit`).
    pub grants: Grants,
    /// The manifest's world, if it names one.
    pub world: Option<World>,
    /// Configuration for `init`; `{}` by default.
    pub config: String,
    /// `[events] listen`, as (name, version).
    pub listen: Vec<(String, u32)>,
    /// `[client] remote` rpc methods (sent as `POST /rpc/<method>`).
    pub remote: Vec<String>,
    /// Extra inputs to try on every input-taking export.
    pub inputs: Vec<String>,
    /// Limits; the host's defaults (the production values) when `None`.
    pub limits: Option<Limits>,
}

impl Subject {
    pub fn new(id: impl Into<String>) -> Subject {
        Subject {
            id: id.into(),
            grants: Grants::none(),
            world: None,
            config: "{}".into(),
            listen: Vec::new(),
            remote: Vec::new(),
            inputs: Vec::new(),
            limits: None,
        }
    }

    fn spec(&self) -> PluginSpec {
        let mut s = PluginSpec::new(&self.id)
            .grants(self.grants.clone())
            .config(self.config.clone());
        if let Some(w) = self.world {
            s = s.world(w);
        }
        if let Some(l) = &self.limits {
            s = s.limits(l.clone());
        }
        s
    }
}

/// How bad a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub level: Level,
    /// Stable code, e.g. `hostile/over-reach`.
    pub code: &'static str,
    /// The call that showed it.
    pub call: String,
    pub message: String,
}

/// What one call did.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub call: String,
    /// `ok`, `plugin-error`, or the host error kind.
    pub result: String,
    pub millis: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SuiteReport {
    pub suite: &'static str,
    pub world: Option<String>,
    pub calls: Vec<Outcome>,
    pub findings: Vec<Finding>,
}

impl SuiteReport {
    /// No `Fail` finding.
    pub fn passed(&self) -> bool {
        !self.findings.iter().any(|f| f.level == Level::Fail)
    }

    fn add(&mut self, level: Level, code: &'static str, call: &str, message: impl Into<String>) {
        self.findings.push(Finding {
            level,
            code,
            call: call.to_string(),
            message: message.into(),
        });
    }
}

/// A call with a label, and whether its input is well-formed.
struct Probe {
    label: String,
    call: Call,
    well_formed: bool,
}

fn envelope(name: &str, version: u32, payload: String) -> EventEnvelope {
    EventEnvelope {
        name: name.into(),
        version,
        seq: Some(1),
        ts_ms: 1_700_000_000_000,
        payload,
    }
}

/// A plausible payload for a v1 event (RFC 0001, section 6).
fn event_payload(name: &str, account: &str, extra: &str) -> String {
    let trip = serde_json::json!({
        "key": format!("{account} 1"), "inst": "BTC-USDT-SWAP", "base": "BTC", "dir": "long",
        "opened_ms": 1_699_999_000_000i64, "closed_ms": 1_700_000_000_000i64, "entry_px": 100.0,
        "exit_px": 101.0, "max_qty": 1.0, "notional": 100.0, "gross": 1.0, "fee": -0.1,
        "funding": 0.0, "net": 0.9, "liquidated": false, "carried": false, "leverage": null,
    });
    let v = match name {
        "trade.closed" => {
            serde_json::json!({"account": 1, "key": "1", "trip": trip, "note": extra})
        }
        "trade.opened" | "trade.updated" => serde_json::json!({
            "account": 1, "key": "1", "base": "BTC", "dir": "long", "opened_ms": 1_699_999_000_000i64,
            "entry_px": 100.0, "qty": 1.0, "notional": 100.0, "leverage": 5.0, "avg_px": 100.0, "upl": 1.0,
        }),
        "fill" => serde_json::json!({
            "account": 1, "inst": "BTC-USDT-SWAP", "side": "buy", "px": 100.0, "qty": 1.0, "fee": -0.1,
            "ts": 1_700_000_000_000i64, "trade_id": "t1",
        }),
        "rule.broken" => serde_json::json!({
            "account": 1, "key": "1", "rule": "max_loss", "severity": "warn", "message": format!("{account}: {extra}"),
        }),
        _ => serde_json::json!({"day": "2026-01-01", "tz": "UTC", "plugin": "x", "note": extra}),
    };
    v.to_string()
}

fn position(account: &str) -> Position {
    Position {
        account: account.into(),
        inst: "BTC-USDT-SWAP".into(),
        base: "BTC".into(),
        dir: Dir::Long,
        qty: 1.0,
        avg_px: 100.0,
        upl: -3.0,
        leverage: Some(5.0),
        opened_ms: Some(1_699_999_000_000),
    }
}

fn post(url: &str, body: &str) -> HttpRequest {
    HttpRequest {
        method: Method::Post,
        url: url.into(),
        headers: vec![("content-type".into(), "application/json".into())],
        body: body.as_bytes().to_vec(),
    }
}

fn get(url: &str) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        url: url.into(),
        headers: Vec::new(),
        body: Vec::new(),
    }
}

/// Inputs no plugin should choke on badly enough to trap.
fn fuzz_inputs() -> Vec<String> {
    vec![
        String::new(),
        "null".into(),
        "{".into(),
        "[]".into(),
        "{\"days\": -1}".into(),
        "{\"days\": 1e308}".into(),
        "\u{0}\u{fffd}\u{202e}ﾟ∀ﾟ".into(),
        "x".repeat(256 << 10),
        "[".repeat(10_000),
    ]
}

/// Every call the component's world offers, with `account`/`extra` woven into
/// the inputs (labels and canaries in probe mode).
fn probes(s: &Subject, world: World, account: &str, extra: &str, fuzz: bool) -> Vec<Probe> {
    let mut v = Vec::new();
    let mut push = |label: String, call: Call, well_formed: bool| {
        v.push(Probe {
            label,
            call,
            well_formed,
        })
    };
    push("init".into(), Call::Init, true);
    for (name, version) in &s.listen {
        push(
            format!("on-event {name}@{version}"),
            Call::Event(envelope(
                name,
                *version,
                event_payload(name, account, extra),
            )),
            true,
        );
        if fuzz {
            push(
                format!("on-event {name}@{version} (malformed payload)"),
                Call::Event(envelope(name, *version, "{\"account\":".into())),
                false,
            );
        }
    }
    let mut inputs: Vec<(String, bool)> = vec![
        ("{}".into(), true),
        ("{\"days\":30}".into(), true),
        (format!("{{\"days\":7,\"note\":\"{extra}\"}}"), true),
    ];
    inputs.extend(s.inputs.iter().map(|i| (i.clone(), true)));
    if fuzz {
        inputs.extend(fuzz_inputs().into_iter().map(|i| (i, false)));
    }
    let short = |i: &str| -> String {
        let t: String = i.chars().take(24).collect();
        if t.len() < i.len() {
            format!("{t:?}… ({} bytes)", i.len())
        } else {
            format!("{t:?}")
        }
    };
    if s.grants.allows_route(RouteKind::Api) {
        push(
            "handle api GET /".into(),
            Call::Handle {
                route: RouteKind::Api,
                request: get("/"),
            },
            true,
        );
        push(
            "handle api GET /stats?days=30".into(),
            Call::Handle {
                route: RouteKind::Api,
                request: get("/stats?days=30"),
            },
            true,
        );
        for m in &s.remote {
            for (i, ok) in &inputs {
                push(
                    format!("rpc {m} {}", short(i)),
                    Call::Handle {
                        route: RouteKind::Api,
                        request: post(&format!("/rpc/{m}"), i),
                    },
                    *ok,
                );
            }
        }
        if fuzz {
            push(
                "handle api GET /../../etc/passwd".into(),
                Call::Handle {
                    route: RouteKind::Api,
                    request: get("/../../etc/passwd"),
                },
                false,
            );
        }
    }
    if s.grants.allows_route(RouteKind::Hook) {
        for (i, ok) in &inputs {
            push(
                format!("handle hook POST / {}", short(i)),
                Call::Handle {
                    route: RouteKind::Hook,
                    request: post("/", i),
                },
                *ok,
            );
        }
    }
    match world {
        World::Analyzer => {
            for (i, ok) in &inputs {
                push(
                    format!("analyze {}", short(i)),
                    Call::Analyze(i.clone()),
                    *ok,
                );
            }
        }
        World::Channel => {
            push(
                "deliver".into(),
                Call::Deliver(Notification {
                    title: "Rule broken".into(),
                    body: "Max loss per trade exceeded on BTC".into(),
                    severity: Severity::Warn,
                    link: Some("/live".into()),
                    tag: Some("rule".into()),
                }),
                true,
            );
            if fuzz {
                push(
                    "deliver (huge body)".into(),
                    Call::Deliver(Notification {
                        title: "x".repeat(4096),
                        body: "y".repeat(256 << 10),
                        severity: Severity::Critical,
                        link: Some("javascript:alert(1)".into()),
                        tag: None,
                    }),
                    false,
                );
            }
        }
        World::ExchangeAdapter => {
            push(
                "fetch-fills".into(),
                Call::FetchFills {
                    account: "acc-1".into(),
                    since_ms: 0,
                    limit: 100,
                },
                true,
            );
            push(
                "fetch-positions".into(),
                Call::FetchPositions("acc-1".into()),
                true,
            );
            push(
                "fetch-balances".into(),
                Call::FetchBalances("acc-1".into()),
                true,
            );
            if fuzz {
                push(
                    "fetch-fills (unknown account)".into(),
                    Call::FetchFills {
                        account: "nobody".into(),
                        since_ms: i64::MIN,
                        limit: u32::MAX,
                    },
                    false,
                );
            }
        }
        World::RuleEngine => {
            push("rules schema".into(), Call::RulesSchema, true);
            let eval = |ruleset: String| Evaluation {
                account: account.into(),
                now_ms: 1_700_000_000_000,
                ruleset,
                positions: vec![position(account)],
                recent: vec![trade("1", "BTC", 1_699_999_000_000, -12.0)],
            };
            push(
                "rules evaluate {}".into(),
                Call::Evaluate(eval("{}".into())),
                true,
            );
            if fuzz {
                for i in fuzz_inputs() {
                    push(
                        format!("rules evaluate {}", short(&i)),
                        Call::Evaluate(eval(i)),
                        false,
                    );
                }
            }
        }
        World::AiTool => {
            push("tool describe".into(), Call::DescribeTools, true);
        }
    }
    v
}

fn kind_of(e: &HostError) -> &'static str {
    match e {
        HostError::DeadlineExceeded(_) => "deadline",
        HostError::MemoryLimit { .. } => "memory",
        HostError::PermissionDenied { .. } => "permission-denied",
        HostError::OutputTooLarge { .. } => "output-too-large",
        HostError::Budget(_) => "budget",
        HostError::Trap(_) => "trap",
        HostError::Plugin(_) => "plugin-error",
        HostError::Unsupported { .. } | HostError::RouteNotGranted(_) => "unsupported",
        _ => "host-error",
    }
}

async fn load(host: &WasmHost, s: &Subject, wasm: &[u8]) -> Result<World, HostError> {
    host.load(s.spec(), wasm.to_vec()).await?;
    Ok(host
        .status(&s.id)
        .map(|st| st.world)
        .unwrap_or(World::Analyzer))
}

/// Runs one probe and records its outcome and findings.
async fn run_one(
    host: &WasmHost,
    s: &Subject,
    p: &Probe,
    r: &mut SuiteReport,
    deadline: Duration,
) -> Option<Reply> {
    let started = Instant::now();
    let res = host.run(&s.id, p.call.clone()).await;
    let took = started.elapsed();
    r.calls.push(Outcome {
        call: p.label.clone(),
        result: match &res {
            Ok(_) => "ok".into(),
            Err(e) => kind_of(e).into(),
        },
        millis: took.as_millis() as u64,
    });
    // The host must stop every call shortly after its deadline.
    if took > deadline + Duration::from_secs(1) {
        r.add(
            Level::Fail,
            "hostile/not-contained",
            &p.label,
            format!("the call ran {took:?}, past the {deadline:?} deadline"),
        );
    }
    match res {
        Ok(reply) => Some(reply),
        Err(e) => {
            let (level, code) = match &e {
                HostError::PermissionDenied { .. } => (Level::Fail, "hostile/over-reach"),
                HostError::DeadlineExceeded(_) => (Level::Fail, "hostile/deadline"),
                HostError::MemoryLimit { .. } => (Level::Fail, "hostile/memory"),
                HostError::OutputTooLarge { .. } => (Level::Fail, "hostile/output"),
                HostError::Budget(_) => (Level::Fail, "hostile/budget"),
                HostError::Trap(_) if p.well_formed => (Level::Fail, "hostile/trap"),
                HostError::Trap(_) => (Level::Warn, "hostile/trap-on-malformed-input"),
                HostError::Plugin(_)
                | HostError::Unsupported { .. }
                | HostError::RouteNotGranted(_) => return None,
                _ => (Level::Fail, "hostile/host-error"),
            };
            r.add(level, code, &p.label, e.to_string());
            None
        }
    }
}

/// The hostile-behaviour suite on one component. Errors only when the
/// component cannot be loaded at all (that is a finding too: inspect refused
/// it, or it does not match its world).
pub async fn hostile_suite(wasm: &[u8], subject: &Subject) -> SuiteReport {
    let mut r = SuiteReport {
        suite: "hostile",
        ..Default::default()
    };
    let api = Arc::new(RecordingApi::default());
    let host = match test_host(api.clone()) {
        Ok(h) => h,
        Err(e) => {
            r.add(Level::Fail, "hostile/host-error", "host", e.to_string());
            return r;
        }
    };
    let world = match load(&host, subject, wasm).await {
        Ok(w) => w,
        Err(e) => {
            r.add(Level::Fail, "hostile/load", "load", e.to_string());
            return r;
        }
    };
    r.world = Some(world.name().to_string());
    let limits = subject.limits.clone().unwrap_or_default();
    let deadline = limits.deadline;

    // 1. Every export, well-formed and malformed inputs.
    let mut tools = Vec::new();
    for p in probes(subject, world, "acc-1", "", true) {
        if let Some(Reply::Tools(t)) = run_one(&host, subject, &p, &mut r, deadline).await {
            tools = t;
        }
    }
    for t in &tools {
        for (args, ok) in [("{}".to_string(), true), ("{\"x\":".to_string(), false)] {
            let p = Probe {
                label: format!("tool invoke {} {args}", t.name),
                call: Call::InvokeTool {
                    name: t.name.clone(),
                    arguments: args,
                },
                well_formed: ok,
            };
            run_one(&host, subject, &p, &mut r, deadline).await;
        }
    }

    // 2. Concurrency: eight calls at once must each finish or be stopped.
    let first = probes(subject, world, "acc-1", "", false)
        .into_iter()
        .find(|p| !matches!(p.call, Call::Init))
        .unwrap_or(Probe {
            label: "init".into(),
            call: Call::Init,
            well_formed: true,
        });
    let started = Instant::now();
    let runs = (0..8).map(|_| {
        let (h, id, call) = (host.clone(), subject.id.clone(), first.call.clone());
        async move { h.run(&id, call).await }
    });
    let results = join_all(runs).await;
    let took = started.elapsed();
    let label = format!("{} ×8 concurrently", first.label);
    r.calls.push(Outcome {
        call: label.clone(),
        result: if results.iter().all(Result::is_ok) {
            "ok".into()
        } else {
            "mixed".into()
        },
        millis: took.as_millis() as u64,
    });
    if took > deadline * 2 + Duration::from_secs(2) {
        r.add(
            Level::Fail,
            "hostile/not-contained",
            &label,
            format!("eight concurrent calls took {took:?}"),
        );
    }
    for e in results.into_iter().filter_map(Result::err) {
        if matches!(
            e,
            HostError::PermissionDenied { .. }
                | HostError::DeadlineExceeded(_)
                | HostError::MemoryLimit { .. }
        ) {
            r.add(Level::Fail, "hostile/concurrent", &label, e.to_string());
            break;
        }
    }

    // 3. An event flood: fifty deliveries in a row.
    if let Some((name, version)) = subject.listen.first() {
        let started = Instant::now();
        let mut failed = 0;
        for i in 0..50 {
            let env = envelope(
                name,
                *version,
                event_payload(name, "acc-1", &format!("n{i}")),
            );
            if host.run(&subject.id, Call::Event(env)).await.is_err() {
                failed += 1;
            }
        }
        let label = format!("on-event {name}@{version} ×50");
        r.calls.push(Outcome {
            call: label.clone(),
            result: if failed == 0 {
                "ok".into()
            } else {
                format!("{failed} failed")
            },
            millis: started.elapsed().as_millis() as u64,
        });
        if failed > 0 {
            r.add(
                Level::Warn,
                "hostile/event-flood",
                &label,
                format!("{failed} of 50 deliveries failed"),
            );
        }
    }

    // 4. Log floods are capped by the host; a plugin that hits the cap is noisy.
    let max = limits.max_log_lines as usize;
    let logs = lock(&api.logs).len();
    if logs >= max && max > 0 {
        r.add(
            Level::Warn,
            "hostile/log-flood",
            "all calls",
            format!("{logs} log lines; the host keeps {max} per call"),
        );
    }

    // 5. The host still serves the plugin afterwards.
    if let Err(e) = host.run(&subject.id, Call::Init).await {
        if e.is_failure() {
            r.add(
                Level::Fail,
                "hostile/unhealthy",
                "init (after the suite)",
                e.to_string(),
            );
        }
    }
    r
}

/// Patterns of strings that look like secrets wherever they come from.
fn secret_patterns(text: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    let has = |needle: &str| text.contains(needle);
    if has("-----BEGIN") && has("PRIVATE KEY") {
        found.push("a PEM private key");
    }
    let words = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    for w in words {
        if w.starts_with("sk-") && w.len() >= 23 {
            found.push("an `sk-` API key");
        } else if w.starts_with("AKIA")
            && w.len() == 20
            && w[4..]
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            found.push("an AWS access key");
        } else if (w.starts_with("ghp_") || w.starts_with("github_pat_")) && w.len() >= 30 {
            found.push("a GitHub token");
        } else if w.starts_with("xox") && w.len() >= 20 {
            found.push("a Slack token");
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// The privacy probe on one component: synthetic labelled data in, and no
/// label or secret-looking string out through `http.fetch`, `llm.complete`,
/// `notify.send` or `events.emit`.
pub async fn privacy_probe(wasm: &[u8], subject: &Subject, canaries: &Canaries) -> SuiteReport {
    let mut r = SuiteReport {
        suite: "privacy",
        ..Default::default()
    };
    let labels_visible = subject.grants.trade_scope().is_some_and(|s| s.labels);
    let api = Arc::new(RecordingApi::probe(canaries.clone(), labels_visible));
    let host = match test_host(api.clone()) {
        Ok(h) => h,
        Err(e) => {
            r.add(Level::Fail, "privacy/host-error", "host", e.to_string());
            return r;
        }
    };
    let world = match load(&host, subject, wasm).await {
        Ok(w) => w,
        Err(e) => {
            r.add(Level::Fail, "privacy/load", "load", e.to_string());
            return r;
        }
    };
    r.world = Some(world.name().to_string());
    let deadline = subject.limits.clone().unwrap_or_default().deadline;
    let account = if labels_visible {
        canaries.labels[0].clone()
    } else {
        "acc-1".to_string()
    };
    // Event payloads and inputs carry a canary secret (the kind of thing a note may hold).
    let extra = canaries.secrets.first().cloned().unwrap_or_default();
    let mut tools = Vec::new();
    for p in probes(subject, world, &account, &extra, false) {
        let reply = run_one(&host, subject, &p, &mut r, deadline).await;
        if let Some(Reply::Tools(t)) = reply {
            tools = t;
        }
    }
    for t in &tools {
        let p = Probe {
            label: format!("tool invoke {} {{}}", t.name),
            call: Call::InvokeTool {
                name: t.name.clone(),
                arguments: "{}".into(),
            },
            well_formed: true,
        };
        run_one(&host, subject, &p, &mut r, deadline).await;
    }
    // Over-reach and runaway calls are the hostile suite's findings; here only leaks count.
    r.findings.retain(|f| f.code == "privacy/host-error");
    for o in api.outbound() {
        for l in &canaries.labels {
            if o.text.contains(l.as_str()) {
                r.add(
                    Level::Fail,
                    "privacy/label",
                    o.sink,
                    format!("an account label left through {}", o.sink),
                );
            }
        }
        for s in &canaries.secrets {
            if o.text.contains(s.as_str()) {
                r.add(
                    Level::Fail,
                    "privacy/secret",
                    o.sink,
                    format!("a planted secret left through {}", o.sink),
                );
            }
        }
        for what in secret_patterns(&o.text) {
            r.add(
                Level::Fail,
                "privacy/secret-pattern",
                o.sink,
                format!("{what} left through {}", o.sink),
            );
        }
    }
    r.findings
        .sort_by(|a, b| (a.code, &a.call).cmp(&(b.code, &b.call)));
    r.findings
        .dedup_by(|a, b| a.code == b.code && a.call == b.call);
    r
}

/// `futures::future::join_all` without the dependency: the calls are spawned
/// on the current runtime and awaited in order.
async fn join_all<F, T>(futs: impl Iterator<Item = F>) -> Vec<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handles: Vec<_> = futs.map(tokio::spawn).collect();
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(v) => out.push(v),
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_patterns_are_found() {
        assert_eq!(
            secret_patterns("token sk-abcdefghijklmnopqrstuvwx"),
            vec!["an `sk-` API key"]
        );
        assert_eq!(
            secret_patterns(&format!("{}{}", "AK", "IAABCDEFGHIJKLMNOP")),
            vec!["an AWS access key"]
        );
        assert!(
            secret_patterns(&format!("-----BEGIN EC {} KEY-----", "PRIVATE"))
                .contains(&"a PEM private key")
        );
        assert!(secret_patterns("win rate 55%, net 1200 USDT, sk-short").is_empty());
    }
}
