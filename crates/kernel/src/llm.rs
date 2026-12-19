//! The LLM gateway. Every request runs the `llm.request@1` waterfall, then the kernel's privacy filter, which no
//! plugin can remove or reorder: it strips account labels and refuses text that looks like a secret.

use std::sync::LazyLock;

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ctx::{lock, Ctx};
use crate::error::{KernelError, Result};
use crate::events::{LlmMessage, LlmRequest};
use crate::llm_route::{
    FilteredTools, KernelLlmHttp, LlmAnswer, LlmChat, LlmFailure, LlmFeature, LlmMeter, LlmToolDef,
    LlmTools, Meter, NoLlmTools,
};
use crate::permissions::Permission;

/// A model's reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmResponse {
    pub text: String,
    #[serde(default)]
    pub model: Option<String>,
    /// Tool calls, in the provider-neutral shape `{name, arguments}`.
    #[serde(default)]
    pub tool_calls: Vec<Value>,
    #[serde(default)]
    pub usage: Option<Value>,
}

/// Sends filtered requests to a model. The app adapts its provider plumbing (or `llm.*` plugins) to this.
#[async_trait]
pub trait LlmBackend: Send + Sync + 'static {
    async fn complete(&self, req: &LlmRequest) -> Result<LlmResponse>;

    /// Streams text chunks. The default sends the whole reply as one chunk.
    async fn stream(&self, req: &LlmRequest) -> Result<BoxStream<'static, Result<String>>> {
        let r = self.complete(req).await?;
        Ok(Box::pin(futures_util::stream::iter([Ok(r.text)])))
    }
}

/// The owner's account labels, current at each request.
pub trait LabelSource: Send + Sync + 'static {
    fn labels(&self) -> Vec<String>;
}

/// A fixed label list.
#[derive(Debug, Clone, Default)]
pub struct StaticLabels(pub Vec<String>);

impl LabelSource for StaticLabels {
    fn labels(&self) -> Vec<String> {
        self.0.clone()
    }
}

/// What labels become.
pub const LABEL_MASK: &str = "[account]";

/// Replaces every label in `text` with `[account]`, case-insensitively, longest label first (so a label that
/// contains another is replaced whole).
pub fn strip_labels(text: &str, labels: &[String]) -> String {
    match label_regex(labels) {
        Some(re) => re.replace_all(text, LABEL_MASK).into_owned(),
        None => text.to_string(),
    }
}

fn label_regex(labels: &[String]) -> Option<Regex> {
    let mut ls: Vec<&str> = labels
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if ls.is_empty() {
        return None;
    }
    // Longest first; the regex alternation is leftmost-first, so order decides overlaps.
    ls.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then(a.cmp(b)));
    ls.dedup();
    let alt = ls
        .iter()
        .map(|l| regex::escape(l))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!("(?i)(?:{alt})")).ok()
}

struct SecretRule {
    name: &'static str,
    re: Regex,
}

static SECRET_RULES: LazyLock<Vec<SecretRule>> = LazyLock::new(|| {
    let r = |name, pat: &str| SecretRule {
        name,
        re: Regex::new(pat).expect("secret pattern"),
    };
    vec![
        r(
            "private key block",
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----",
        ),
        r("sk- API key", r"\bsk-[A-Za-z0-9_\-]{16,}"),
        r("AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        r("GitHub token", r"\bgh[pousr]_[A-Za-z0-9]{30,}"),
        r("Slack token", r"\bxox[abprs]-[A-Za-z0-9\-]{10,}"),
        r("Google API key", r"\bAIza[0-9A-Za-z_\-]{35}"),
        r(
            "JWT",
            r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        ),
    ]
});

static HEX_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:0[xX])?[0-9a-fA-F]{32,}").expect("hex"));
static TOKEN_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_\-]{32,}={0,2}").expect("b64"));

fn entropy(s: &str) -> f64 {
    let mut counts = [0usize; 256];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let n = s.len() as f64;
    counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| *c as f64 / n)
        .map(|p| -p * p.log2())
        .sum()
}

fn is_evm_address(s: &str) -> bool {
    let digits = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"));
    digits.is_some_and(|d| d.len() == 40 && d.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Names the first thing in `text` that looks like a secret, or `None`. Never returns the match itself.
pub fn scan_secrets(text: &str) -> Option<&'static str> {
    if let Some(rule) = SECRET_RULES.iter().find(|r| r.re.is_match(text)) {
        return Some(rule.name);
    }
    for m in HEX_RUN.find_iter(text) {
        // A 0x-prefixed 40-digit run is an EVM address, which is not a secret.
        if is_evm_address(m.as_str()) {
            continue;
        }
        return Some("long hex string (key or secret)");
    }
    for m in TOKEN_RUN.find_iter(text) {
        let s = m.as_str();
        if is_evm_address(s) {
            continue;
        }
        let upper = s.bytes().any(|b| b.is_ascii_uppercase());
        let lower = s.bytes().any(|b| b.is_ascii_lowercase());
        let digits = s.bytes().filter(|b| b.is_ascii_digit()).count();
        if upper && lower && digits >= 2 && entropy(s) >= 3.5 {
            return Some("long random-looking token (key or secret)");
        }
    }
    None
}

fn strip_value(v: &mut Value, re: &Regex) {
    match v {
        Value::String(s) => {
            if re.is_match(s) {
                *s = re.replace_all(s, LABEL_MASK).into_owned();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| strip_value(x, re)),
        Value::Object(o) => o.values_mut().for_each(|x| strip_value(x, re)),
        _ => {}
    }
}

fn scan_value(v: &Value) -> Option<&'static str> {
    match v {
        Value::String(s) => scan_secrets(s),
        Value::Array(a) => a.iter().find_map(scan_value),
        Value::Object(o) => o
            .iter()
            .find_map(|(k, x)| scan_secrets(k).or_else(|| scan_value(x))),
        _ => None,
    }
}

/// The kernel's privacy filter: strips labels from every message, the purpose and tool definitions, then
/// refuses the request if anything still looks like a secret.
pub fn privacy_filter(req: &mut LlmRequest, labels: &[String]) -> Result<(), KernelError> {
    if let Some(re) = label_regex(labels) {
        for m in &mut req.messages {
            m.content = re.replace_all(&m.content, LABEL_MASK).into_owned();
        }
        req.purpose = re.replace_all(&req.purpose, LABEL_MASK).into_owned();
        for t in &mut req.tools {
            strip_value(t, &re);
        }
    }
    let found = req
        .messages
        .iter()
        .find_map(|m| scan_secrets(&m.content))
        .or_else(|| scan_secrets(&req.purpose))
        .or_else(|| req.tools.iter().find_map(scan_value));
    match found {
        Some(kind) => Err(KernelError::PrivacyRefused(format!(
            "the request contains a {kind}"
        ))),
        None => Ok(()),
    }
}

/// A plugin's gateway to the model.
#[derive(Clone)]
pub struct LlmGateway {
    ctx: Ctx,
}

impl LlmGateway {
    pub(crate) fn new(ctx: Ctx) -> LlmGateway {
        LlmGateway { ctx }
    }

    /// Checks `llm:use` and the hourly limit, runs the waterfall, then the privacy filter, last.
    async fn prepare(&self, messages: Vec<LlmMessage>, tools: Vec<Value>) -> Result<LlmRequest> {
        self.ctx.require(&Permission::LlmUse)?;
        let k = self.ctx.kernel()?;
        {
            let now = tokio::time::Instant::now();
            let hour = std::time::Duration::from_secs(3600);
            let mut w = lock(&self.ctx.shared.llm_window);
            while w.front().is_some_and(|t| now.duration_since(*t) >= hour) {
                w.pop_front();
            }
            if w.len() >= k.limits.llm_per_hour as usize {
                return Err(KernelError::RateLimited(format!(
                    "{} model requests per hour",
                    k.limits.llm_per_hour
                ))
                .into());
            }
            w.push_back(now);
        }
        let purpose = self.ctx.manifest().llm.purpose.get("en").to_string();
        let req = LlmRequest {
            messages,
            tools,
            purpose: purpose.clone(),
            plugin: self.ctx.id().to_string(),
        };
        let mut req = k.waterfall_inner(req).await;
        // Waterfall steps may rewrite content, not who is asking or why.
        req.plugin = self.ctx.id().to_string();
        req.purpose = purpose;
        if let Err(e) = privacy_filter(&mut req, &k.labels.labels()) {
            let _ = self.ctx.deny("llm:use (privacy filter)");
            return Err(e.into());
        }
        Ok(req)
    }

    /// The filtered request as it would be sent, without sending it.
    pub async fn preview(
        &self,
        messages: Vec<LlmMessage>,
        tools: Vec<Value>,
    ) -> Result<LlmRequest> {
        self.prepare(messages, tools).await
    }

    /// One request, no tool rounds. With the app's [`LlmPolicy`](crate::LlmPolicy) it goes to the configured
    /// provider; otherwise to the [`LlmBackend`].
    pub async fn complete(
        &self,
        messages: Vec<LlmMessage>,
        tools: Vec<Value>,
    ) -> Result<LlmResponse> {
        let k = self.ctx.kernel()?;
        if k.llm_policy.is_some() {
            let defs = tools
                .iter()
                .filter_map(|t| {
                    Some(LlmToolDef {
                        name: t.get("name")?.as_str()?.to_string(),
                        description: t
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        schema: t.get("parameters").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            let chat = LlmChat {
                messages,
                tools: defs,
                max_steps: 1,
            };
            let (ans, model) = self.chat_inner(chat, &NoLlmTools).await?;
            return Ok(LlmResponse {
                text: ans.text,
                model: Some(model),
                tool_calls: vec![],
                usage: Some(serde_json::json!(ans.usage)),
            });
        }
        let req = self.prepare(messages, tools).await?;
        let backend = k
            .llm
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no model is configured".into()))?;
        self.ctx.allow("llm:use");
        tokio::time::timeout(k.limits.llm_timeout, backend.complete(&req))
            .await
            .map_err(|_| KernelError::Timeout("model request".into()))?
    }

    pub async fn stream(
        &self,
        messages: Vec<LlmMessage>,
        tools: Vec<Value>,
    ) -> Result<BoxStream<'static, Result<String>>> {
        let k = self.ctx.kernel()?;
        if k.llm_policy.is_some() {
            let r = self.complete(messages, tools).await?;
            return Ok(Box::pin(futures_util::stream::iter([Ok(r.text)])));
        }
        let req = self.prepare(messages, tools).await?;
        let backend = k
            .llm
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no model is configured".into()))?;
        self.ctx.allow("llm:use");
        backend.stream(&req).await
    }

    /// A chat with tools through the configured provider: `llm:use`, the hourly limit, the waterfall and the
    /// privacy filter (last) on the request; labels and secrets filtered out of every tool result; the
    /// owner's daily limit and usage accounting. Errors carry an [`LlmFailure`] when the model or the
    /// settings are the reason.
    pub async fn chat(&self, chat: LlmChat, tools: &dyn LlmTools) -> Result<LlmAnswer> {
        self.chat_inner(chat, tools).await.map(|(a, _)| a)
    }

    async fn chat_inner(&self, chat: LlmChat, tools: &dyn LlmTools) -> Result<(LlmAnswer, String)> {
        self.ctx.require(&Permission::LlmUse)?;
        let k = self.ctx.kernel()?;
        let policy = k
            .llm_policy
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no model is configured".into()))?;
        let route = policy
            .route(self.ctx.id())
            .await
            .map_err(LlmFailure::NotReady)?;
        let defs: Vec<Value> = chat
            .tools
            .iter()
            .map(|t| serde_json::json!({"name": t.name, "description": t.description, "parameters": t.schema}))
            .collect();
        let req = self.prepare(chat.messages, defs).await?;
        let filtered = LlmChat {
            messages: req.messages,
            tools: req
                .tools
                .into_iter()
                .zip(chat.tools)
                .map(|(v, t)| LlmToolDef {
                    name: t.name,
                    description: v
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    schema: v.get("parameters").cloned().unwrap_or(t.schema),
                })
                .collect(),
            max_steps: chat.max_steps.max(1),
        };
        let (provider, plugin) = k.llm_provider(&route.provider).ok_or_else(|| {
            LlmFailure::NotReady(format!(
                "the model provider plugin llm.{} is off: turn it on in Plugins",
                route.provider
            ))
        })?;
        let http = KernelLlmHttp::new(k.clone(), plugin, &route.conn)?;
        let meter = Meter::new(route.daily_left);
        let runner = FilteredTools {
            inner: tools,
            labels: k.labels.labels(),
        };
        let stopper = StopCheck {
            meter: &meter,
            tools: &runner,
        };
        self.ctx.allow("llm:use");
        let r = provider
            .chat(&route.conn, &filtered, &runner, &stopper, &http)
            .await;
        let used = meter.take();
        if !used.is_empty() {
            policy.record(self.ctx.id(), &route.conn.model, &used).await;
        }
        r.map(|a| (a, route.conn.model.clone()))
    }

    /// Whether this plugin's feature can run now, and with which model; `Err` says why not.
    pub async fn ready(&self) -> std::result::Result<String, String> {
        if !self.ctx.grants().has(&Permission::LlmUse) {
            return Err("this plugin may not use the model".into());
        }
        let k = self.ctx.kernel().map_err(|e| e.to_string())?;
        let policy = k
            .llm_policy
            .clone()
            .ok_or_else(|| "no model is configured".to_string())?;
        let route = policy.route(self.ctx.id()).await?;
        if k.llm_provider(&route.provider).is_none() {
            return Err(format!(
                "the model provider plugin llm.{} is off: turn it on in Plugins",
                route.provider
            ));
        }
        Ok(route.conn.model)
    }

    /// This plugin's feature switch and settings in the owner's AI settings.
    pub async fn feature(&self) -> Result<LlmFeature> {
        self.ctx.require(&Permission::LlmUse)?;
        let k = self.ctx.kernel()?;
        Ok(match &k.llm_policy {
            Some(p) => p.feature(self.ctx.id()).await,
            None => LlmFeature::default(),
        })
    }

    /// Turns this plugin's feature on or off (the owner did, in the plugin's settings section).
    pub async fn set_feature(&self, on: bool, settings: Value) -> Result<LlmFeature> {
        self.ctx.require(&Permission::LlmUse)?;
        let k = self.ctx.kernel()?;
        let p = k
            .llm_policy
            .clone()
            .ok_or_else(|| KernelError::Unavailable("no model is configured".into()))?;
        p.set_feature(self.ctx.id(), on, settings).await
    }
}

/// The daily limit, then the tool runner's stop check (a closed page), before each request.
struct StopCheck<'a> {
    meter: &'a Meter,
    tools: &'a FilteredTools<'a>,
}

impl LlmMeter for StopCheck<'_> {
    fn gate(&self) -> std::result::Result<(), String> {
        if self.tools.stopped() {
            return Err("stopped".into());
        }
        self.meter.gate()
    }
    fn record(&self, usage: crate::llm_route::LlmUsage) {
        self.meter.record(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn strips_labels_case_insensitive_longest_first() {
        let ls = labels(&["Main", "Main Swing", "alt-2", "主账户"]);
        assert_eq!(
            strip_labels("main swing lost, MAIN won, Alt-2 flat, 主账户 ok", &ls),
            "[account] lost, [account] won, [account] flat, [account] ok"
        );
        assert_eq!(strip_labels("nothing here", &ls), "nothing here");
        assert_eq!(
            strip_labels("a.b (x)", &labels(&["a.b", "(x)"])),
            "[account] [account]"
        );
        assert_eq!(
            strip_labels("axb", &labels(&["a.b"])),
            "axb",
            "labels are literal, not patterns"
        );
        assert_eq!(strip_labels("text", &labels(&["", "  "])), "text");
    }

    #[test]
    fn finds_secrets() {
        // Built at run time from fragments, so the repository holds nothing that looks like a key.
        let fake = |parts: &[&str]| parts.concat();
        let mixed64 = "aB3dE5gH7jK9mN1pQ".repeat(4)[..64].to_string();
        for s in [
            fake(&["key sk", "-", &"x7".repeat(12)]),
            fake(&["aws AK", "IA", &"Q7".repeat(8)]),
            fake(&["gh", "p_", &"a1".repeat(18)]),
            fake(&["xo", "xb-1234567890-abcdef"]),
            fake(&["-----BEGIN EC PRIV", "ATE KEY-----"]),
            fake(&["secret ", &"9f86d081".repeat(8)]),
            fake(&["0x", &"4c0883a6".repeat(8)]),
            fake(&["OKX secret ", &"0123456789ABCDEF".repeat(2)]),
            fake(&["binance ", &mixed64]),
            fake(&["AI", "za", &"Sy1234567".repeat(4)[..35]]),
        ] {
            assert!(scan_secrets(&s).is_some(), "should catch: {s}");
        }
        for s in [
            "BTC long at 43120.5, stop 42800, size 0.25",
            "wallet 0x52908400098527886E0F7030069857D2E4169EE7 did well",
            "I felt anxious after three losses in a row and doubled my size.",
            "trip key 1734567890123-BTCUSDT",
            "https://example.com/journal/2026/12/19",
            "getTradeHistoryForAccountInRange",
        ] {
            assert_eq!(scan_secrets(s), None, "false positive: {s}");
        }
    }

    #[test]
    fn filter_covers_tools_and_purpose() {
        let mut req = LlmRequest {
            messages: vec![LlmMessage::user("how did Main do?")],
            tools: vec![serde_json::json!({"name": "t", "description": "reads MAIN trades"})],
            purpose: "review main".into(),
            plugin: "acme.x".into(),
        };
        privacy_filter(&mut req, &labels(&["main"])).unwrap();
        assert_eq!(req.messages[0].content, "how did [account] do?");
        assert_eq!(req.tools[0]["description"], "reads [account] trades");
        assert_eq!(req.purpose, "review [account]");
        let mut req = LlmRequest {
            messages: vec![LlmMessage::user("ok")],
            tools: vec![serde_json::json!({"x": [format!("sk-{}", "q9".repeat(12))]})],
            purpose: String::new(),
            plugin: "acme.x".into(),
        };
        assert!(matches!(
            privacy_filter(&mut req, &[]),
            Err(KernelError::PrivacyRefused(_))
        ));
    }
}
