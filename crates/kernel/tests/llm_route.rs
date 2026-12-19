//! Model providers as plugins (`LlmProvider`), the app's `LlmPolicy`, the journal facade and legacy settings rows.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use sealpilot_kernel::events::LlmMessage;
use sealpilot_kernel::journal::{
    AlertQuery, AlertRecord, JournalStatus, JournalStore, LiveView, NoteRecord, NoteStore,
    PlanRecord, PlanStore, StopRecord, StopSource,
};
use sealpilot_kernel::testing::{manifest_toml, test_kernel, FnPlugin, Reply, TestKernel};
use sealpilot_kernel::{
    Ctx, KernelError, LlmAnswer, LlmChat, LlmConnection, LlmFailure, LlmFeature, LlmHttp,
    LlmHttpRequest, LlmKey, LlmKeyAt, LlmMeter, LlmPolicy, LlmProvider, LlmRoute, LlmToolDef,
    LlmTools, LlmUsage, Plugin, Result, SecretRef,
};
use serde_json::{json, Value};

const HOST: &str = "models.example.com";

/// Sends one request to `<base_url>/chat` with the key as a bearer token; if the chat has tools, runs the first
/// one and puts its result in the answer. The answer text is the response body.
struct EchoProvider;

#[async_trait]
impl LlmProvider for EchoProvider {
    fn protocol(&self) -> &str {
        "openai"
    }
    async fn chat(
        &self,
        conn: &LlmConnection,
        chat: &LlmChat,
        tools: &dyn LlmTools,
        meter: &dyn LlmMeter,
        http: &dyn LlmHttp,
    ) -> Result<LlmAnswer> {
        meter.gate().map_err(LlmFailure::Stopped)?;
        let body = serde_json::to_vec(&json!({"messages": chat.messages}))?;
        let r = http
            .send(LlmHttpRequest {
                method: reqwest::Method::POST,
                url: format!("{}/chat", conn.base_url),
                headers: vec![],
                body: Some(body),
                key_at: Some(LlmKeyAt::Bearer),
            })
            .await?;
        meter.record(LlmUsage {
            input: 10,
            output: 2,
        });
        let mut text = String::from_utf8_lossy(&r.body).to_string();
        let mut used = Vec::new();
        if let Some(t) = chat.tools.first() {
            let out = tools.run(&t.name, &json!({})).await;
            text = out.unwrap_or_else(|e| e);
            used.push(t.name.clone());
        }
        Ok(LlmAnswer {
            text,
            tools_used: used,
            usage: LlmUsage {
                input: 10,
                output: 2,
            },
            requests: 1,
            truncated: false,
        })
    }
    async fn models(&self, _: &LlmConnection, _: &dyn LlmHttp) -> Result<Vec<String>> {
        Ok(vec!["m".into()])
    }
}

/// Routes every plugin to provider `fake` at `https://models.example.com`, with the stored key `llm/default`.
#[derive(Default)]
struct Policy {
    off: Mutex<bool>,
    recorded: Mutex<Vec<(String, String, usize)>>,
    daily_left: Mutex<Option<u32>>,
    base_url: Mutex<Option<String>>,
}

#[async_trait]
impl LlmPolicy for Policy {
    async fn route(&self, _plugin: &str) -> std::result::Result<LlmRoute, String> {
        if *self.off.lock().unwrap() {
            return Err("this AI feature is turned off".into());
        }
        Ok(LlmRoute {
            provider: "fake".into(),
            conn: LlmConnection {
                protocol: "openai".into(),
                base_url: self
                    .base_url
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| format!("https://{HOST}/v1")),
                model: "m".into(),
                max_tokens: 0,
                timeout: Duration::from_secs(5),
                key: LlmKey::stored(SecretRef::llm("default")),
            },
            daily_left: *self.daily_left.lock().unwrap(),
        })
    }
    async fn record(&self, plugin: &str, model: &str, usage: &[LlmUsage]) {
        self.recorded
            .lock()
            .unwrap()
            .push((plugin.into(), model.into(), usage.len()));
    }
    async fn feature(&self, _plugin: &str) -> LlmFeature {
        LlmFeature {
            on: !*self.off.lock().unwrap(),
            ai_on: true,
            model: "m".into(),
            settings: json!({}),
        }
    }
    async fn set_feature(&self, plugin: &str, on: bool, _settings: Value) -> Result<LlmFeature> {
        *self.off.lock().unwrap() = !on;
        Ok(self.feature(plugin).await)
    }
}

fn provider(id: &str, secrets: bool) -> Box<dyn Plugin> {
    let extra = format!(
        "{}[provides]\nservices = [\"llm:fake\"]",
        if secrets {
            "[permissions]\nsecrets = [\"llm\"]\n"
        } else {
            ""
        }
    );
    FnPlugin::new(&manifest_toml(id, &extra), |ctx, _| {
        Box::pin(async move {
            let p: Arc<dyn LlmProvider> = Arc::new(EchoProvider);
            ctx.provide::<dyn LlmProvider>("fake", p)?;
            Ok(())
        })
    })
}

fn holder(id: &str, extra: &str, slot: Arc<Mutex<Option<Ctx>>>) -> Box<dyn Plugin> {
    FnPlugin::new(&manifest_toml(id, extra), move |ctx, _| {
        let slot = slot.clone();
        Box::pin(async move {
            *slot.lock().unwrap() = Some(ctx);
            Ok(())
        })
    })
}

const LLM: &str = "[permissions]\nllm = { use = true, purpose = { en = \"answer questions\" } }";

struct Setup {
    tk: TestKernel,
    policy: Arc<Policy>,
    with: Ctx,
    without: Ctx,
}

async fn setup(provider_has_secrets: bool) -> Setup {
    let (a, b) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let policy = Arc::new(Policy::default());
    let tk = test_kernel()
        .plugin(provider("llm.fake", provider_has_secrets))
        .plugin(holder("ai.asker", LLM, a.clone()))
        .plugin(holder("acme.nollm", "", b.clone()))
        .llm_policy(policy.clone())
        .labels(&["MY-LABEL"])
        .start()
        .await
        .unwrap();
    for id in ["llm.fake", "ai.asker", "acme.nollm"] {
        tk.enable(id).await.unwrap();
    }
    tk.resolver.set(HOST, &["93.184.216.34"]);
    tk.secrets.insert("llm/default", b"sk-SECRET-123");
    tk.transport.reply(
        HOST,
        Reply {
            body: "fine; your key was sk-SECRET-123".into(),
            ..Reply::default()
        },
    );
    let with = a.lock().unwrap().clone().unwrap();
    let without = b.lock().unwrap().clone().unwrap();
    Setup {
        tk,
        policy,
        with,
        without,
    }
}

fn kerr(e: &anyhow::Error) -> KernelError {
    KernelError::of(e)
        .cloned()
        .unwrap_or_else(|| panic!("not a kernel error: {e:#}"))
}

#[tokio::test]
async fn a_chat_goes_to_the_routed_provider_with_the_key_and_without_labels() {
    let s = setup(true).await;
    let a = s
        .with
        .llm()
        .chat(
            LlmChat::single("system", "how did MY-LABEL do?"),
            &sealpilot_kernel::NoLlmTools,
        )
        .await
        .unwrap();
    let sent = s.tk.transport.sent_to(HOST);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, format!("https://{HOST}/v1/chat"));
    assert_eq!(
        sent[0].header("authorization"),
        Some("Bearer sk-SECRET-123")
    );
    let body = String::from_utf8_lossy(&sent[0].body).to_string();
    assert!(
        !body.contains("MY-LABEL"),
        "labels never reach the provider: {body}"
    );
    assert!(body.contains("[account]"), "{body}");
    assert!(
        !a.text.contains("sk-SECRET-123"),
        "the key is scrubbed from answers"
    );
    assert_eq!(
        *s.policy.recorded.lock().unwrap(),
        vec![("ai.asker".to_string(), "m".to_string(), 1)]
    );
}

#[tokio::test]
async fn a_plugin_without_llm_use_is_denied() {
    let s = setup(true).await;
    let e = s
        .without
        .llm()
        .chat(LlmChat::single("s", "q"), &sealpilot_kernel::NoLlmTools)
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { .. }),
        "{e:#}"
    );
    assert!(s.without.llm().feature().await.is_err());
    assert!(s.without.llm().ready().await.is_err());
    assert!(s.tk.transport.sent().is_empty());
}

#[tokio::test]
async fn a_provider_without_secrets_llm_gets_no_stored_key() {
    let s = setup(false).await;
    let e = s
        .with
        .llm()
        .chat(LlmChat::single("s", "q"), &sealpilot_kernel::NoLlmTools)
        .await
        .unwrap_err();
    assert!(
        matches!(kerr(&e), KernelError::PermissionDenied { .. }),
        "{e:#}"
    );
    assert!(s.tk.transport.sent().is_empty());
}

#[tokio::test]
async fn requests_go_only_to_public_https_addresses() {
    let s = setup(true).await;
    s.tk.resolver.set("local.example.com", &["10.0.0.5"]);
    *s.policy.base_url.lock().unwrap() = Some("https://local.example.com/v1".into());
    let e = s
        .with
        .llm()
        .chat(LlmChat::single("s", "q"), &sealpilot_kernel::NoLlmTools)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("not a public address"), "{e:#}");
    *s.policy.base_url.lock().unwrap() = Some(format!("http://{HOST}/v1"));
    assert!(s
        .with
        .llm()
        .chat(LlmChat::single("s", "q"), &sealpilot_kernel::NoLlmTools)
        .await
        .is_err());
    assert!(s.tk.transport.sent().is_empty());
}

#[tokio::test]
async fn off_features_daily_limits_and_missing_providers_stop_before_sending() {
    let s = setup(true).await;
    *s.policy.off.lock().unwrap() = true;
    assert_eq!(
        s.with.llm().ready().await.unwrap_err(),
        "this AI feature is turned off"
    );
    let e = s
        .with
        .llm()
        .chat(LlmChat::single("s", "q"), &sealpilot_kernel::NoLlmTools)
        .await
        .unwrap_err();
    assert!(matches!(
        e.downcast_ref::<LlmFailure>(),
        Some(LlmFailure::NotReady(_))
    ));
    *s.policy.off.lock().unwrap() = false;
    *s.policy.daily_left.lock().unwrap() = Some(0);
    let e = s
        .with
        .llm()
        .chat(LlmChat::single("s", "q"), &sealpilot_kernel::NoLlmTools)
        .await
        .unwrap_err();
    assert!(matches!(
        e.downcast_ref::<LlmFailure>(),
        Some(LlmFailure::Stopped(_))
    ));
    *s.policy.daily_left.lock().unwrap() = None;
    s.tk.disable("llm.fake").await.unwrap();
    assert!(s.with.llm().ready().await.unwrap_err().contains("llm.fake"));
    assert!(s.tk.transport.sent().is_empty());
}

struct LabelTool;

#[async_trait]
impl LlmTools for LabelTool {
    async fn run(&self, _: &str, _: &Value) -> std::result::Result<String, String> {
        Ok("MY-LABEL lost 40; token sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into())
    }
}

#[tokio::test]
async fn tool_results_pass_the_privacy_filter() {
    let s = setup(true).await;
    let chat = LlmChat {
        messages: vec![LlmMessage::system("s"), LlmMessage::user("q")],
        tools: vec![LlmToolDef {
            name: "t".into(),
            description: "d".into(),
            schema: json!({"type": "object"}),
        }],
        max_steps: 3,
    };
    let a = s.with.llm().chat(chat, &LabelTool).await.unwrap();
    assert!(!a.text.contains("MY-LABEL"), "{}", a.text);
    assert!(!a.text.contains("sk-ant-api03"), "{}", a.text);
}

// ---- the journal ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Store {
    rules_written: Mutex<Option<Value>>,
    advice: Mutex<Vec<(i64, String)>>,
}

#[async_trait]
impl NoteStore for Store {
    async fn notes(&self) -> Result<Vec<NoteRecord>> {
        Ok(vec![
            NoteRecord {
                account: 1,
                key: "k1".into(),
                text: "MY-LABEL chased".into(),
                tags: vec!["chase".into()],
                plan: Some(false),
                stop: None,
            },
            NoteRecord {
                account: 2,
                key: "k2".into(),
                text: "fine".into(),
                tags: vec![],
                plan: None,
                stop: None,
            },
        ])
    }
}

#[async_trait]
impl PlanStore for Store {
    async fn plans(&self) -> Result<Vec<PlanRecord>> {
        Ok(vec![PlanRecord {
            account: 1,
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: sealpilot_kernel::events::Dir::Long,
            opened_ms: 5,
            reason: "MY-LABEL range low".into(),
            stop: Some(95.0),
            target: None,
            updated_at: 1,
        }])
    }
}

#[async_trait]
impl JournalStore for Store {
    async fn stops(&self) -> Result<Vec<StopRecord>> {
        Ok(vec![StopRecord {
            account: 2,
            base: "ETH".into(),
            dir: sealpilot_kernel::events::Dir::Short,
            opened_ms: 9,
            stop: 3000.0,
            source: StopSource::Monitor,
        }])
    }
    async fn rules(&self) -> Result<Value> {
        Ok(json!({"max_loss_usd": 50, "label_note": "MY-LABEL"}))
    }
    async fn set_rules(&self, rules: Value) -> Result<Value> {
        *self.rules_written.lock().unwrap() = Some(rules.clone());
        Ok(rules)
    }
    async fn alerts(&self, _q: &AlertQuery) -> Result<Vec<AlertRecord>> {
        Ok(vec![AlertRecord {
            id: 7,
            ts: 1,
            account: Some(1),
            rule: "no_stop".into(),
            key: "no_stop|1".into(),
            message: json!({"account": "MY-LABEL", "inst": "BTC"}),
            text: "MY-LABEL: no stop".into(),
            advice: None,
        }])
    }
    async fn set_alert_advice(&self, id: i64, advice: &str) -> Result<()> {
        self.advice.lock().unwrap().push((id, advice.into()));
        Ok(())
    }
    async fn live(&self) -> Result<Option<LiveView>> {
        Ok(None)
    }
}

async fn journal_ctx(extra: &str) -> (TestKernel, Ctx, Arc<Store>) {
    let slot = Arc::new(Mutex::new(None));
    let store = Arc::new(Store::default());
    let tk = test_kernel()
        .plugin(holder("ai.reader", extra, slot.clone()))
        .journal(store.clone())
        .labels(&["MY-LABEL"])
        .start()
        .await
        .unwrap();
    // What journal.notes and journal.plans provide.
    tk.provide::<dyn NoteStore>("journal", store.clone())
        .unwrap();
    tk.provide::<dyn PlanStore>("journal", store.clone())
        .unwrap();
    tk.enable("ai.reader").await.unwrap();
    let ctx = slot.lock().unwrap().clone().unwrap();
    (tk, ctx, store)
}

#[tokio::test]
async fn journal_parts_that_are_off_read_as_empty() {
    let (tk, ctx, _) =
        journal_ctx("[permissions]\nread = [\"trades\", \"notes\", \"plans\"]\n[inject]\noptional = [\"notes\", \"plans\"]").await;
    let j = ctx.journal();
    assert_eq!(
        j.status(),
        JournalStatus {
            notes: true,
            plans: true
        }
    );
    assert_eq!(j.notes().await.unwrap().len(), 2);
    let plans = j.plans().await.unwrap();
    assert_eq!(
        plans[0].reason, "[account] range low",
        "labels are masked in plans"
    );
    let stops = j.stops().await.unwrap();
    assert_eq!(
        stops.len(),
        2,
        "the planned stop and the one the monitor saw"
    );
    assert_eq!(stops[0].source, StopSource::Plan);
    // The raw services are not for plugins, even with the grants and the inject entry.
    assert!(ctx.get::<dyn NoteStore>().is_none());
    assert!(ctx.get::<dyn PlanStore>().is_none());
    // journal.notes and journal.plans turned off: empty, not an error, and the status says why.
    assert!(tk.withdraw::<dyn NoteStore>("journal").await);
    assert!(tk.withdraw::<dyn PlanStore>("journal").await);
    let j = ctx.journal();
    assert_eq!(
        j.status(),
        JournalStatus {
            notes: false,
            plans: false
        }
    );
    assert!(j.notes().await.unwrap().is_empty());
    assert!(j.plans().await.unwrap().is_empty());
    let stops = j.stops().await.unwrap();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].source, StopSource::Monitor);
}

#[tokio::test]
async fn the_journal_follows_the_grants() {
    let (_tk, ctx, store) = journal_ctx("").await;
    let j = ctx.journal();
    assert!(j.notes().await.is_err());
    assert!(j.rules().await.is_err());
    assert!(j.alerts(AlertQuery::default()).await.is_err());
    assert!(j.set_rules(json!({})).await.is_err());
    assert!(j.set_alert_advice(7, "x").await.is_err());
    assert!(j.live().await.is_err());
    assert!(store.rules_written.lock().unwrap().is_none());

    let (_tk, ctx, _) =
        journal_ctx("[permissions]\nread = [\"trades\", \"notes\", \"rules\", \"alerts\"]").await;
    let j = ctx.journal();
    let notes = j.notes().await.unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].text, "[account] chased", "labels are masked");
    assert!(notes[0].tags.is_empty(), "tags need read:tags");
    assert!(!j.rules().await.unwrap().to_string().contains("MY-LABEL"));
    let a = &j.alerts(AlertQuery::default()).await.unwrap()[0];
    assert!(!a.text.contains("MY-LABEL") && a.message.get("account").is_none());
    assert!(
        j.set_rules(json!({})).await.is_err(),
        "writing needs write:rules"
    );

    let (_tk, ctx, store) = journal_ctx(
        "[permissions]\nread = [\"trades\", \"notes\", \"tags\"]\nwrite = [\"rules\", \"alerts\"]",
    )
    .await;
    let j = ctx.journal();
    assert_eq!(j.notes().await.unwrap()[0].tags, vec!["chase".to_string()]);
    j.set_rules(json!({"max_loss_usd": 40})).await.unwrap();
    assert_eq!(
        *store.rules_written.lock().unwrap(),
        Some(json!({"max_loss_usd": 40}))
    );
    j.set_alert_advice(7, "set a stop").await.unwrap();
    assert_eq!(store.advice.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn trade_scoped_plugins_see_their_accounts_only() {
    let (_tk, ctx, _) =
        journal_ctx("[permissions]\nread = [\"trades{accounts=[2]}\", \"notes\"]").await;
    let notes = ctx.journal().notes().await.unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].account, 2);
}

// ---- legacy settings rows ------------------------------------------------------------------------------------

#[tokio::test]
async fn legacy_settings_rows_belong_to_their_plugin_only() {
    let (a, b) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let tk = test_kernel()
        .plugin(holder("mcp.server", "", a.clone()))
        .plugin(holder("acme.other", "", b.clone()))
        .start()
        .await
        .unwrap();
    sqlx::query("CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .execute(tk.pool())
        .await
        .unwrap();
    tk.enable("mcp.server").await.unwrap();
    tk.enable("acme.other").await.unwrap();
    let mcp = a.lock().unwrap().clone().unwrap();
    let other = b.lock().unwrap().clone().unwrap();
    let row = mcp.legacy_setting("mcp").unwrap();
    assert_eq!(row.get().await.unwrap(), None);
    row.set("{\"enabled\":true}").await.unwrap();
    assert_eq!(
        row.get().await.unwrap().as_deref(),
        Some("{\"enabled\":true}")
    );
    assert!(mcp.legacy_setting("ai_key").is_err(), "only listed rows");
    assert!(
        other.legacy_setting("mcp").is_err(),
        "only the owning plugin"
    );
    assert!(mcp.legacy_setting("last_weekly_day").is_err());
}
