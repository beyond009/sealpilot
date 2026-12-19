//! A recording `HostApi` and helpers shared by the integration tests.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use sealpilot_wasm_host::{
    Call, CompileCache, Completion, Dir, EventEnvelope, Fill, Grants, HostApi, HostConfig,
    HttpRequest, HttpResponse, LlmRequest, LogLevel, Notification, PluginError, PluginSpec, Reply,
    SignInput, Trade, TradeFilter, TradeScope, WasmHost,
};

pub fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.wasm"));
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run scripts/build-wasm-plugins.sh", path.display()))
}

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

#[derive(Default)]
pub struct Mock {
    pub logs: Mutex<Vec<(String, LogLevel, String)>>,
    pub kv: Mutex<BTreeMap<(String, String), Vec<u8>>>,
    pub fetches: Mutex<Vec<(String, HttpRequest)>>,
    pub scopes: Mutex<Vec<(TradeScope, TradeFilter)>>,
    pub signed: Mutex<Vec<(String, String)>>,
    pub emitted: Mutex<Vec<EventEnvelope>>,
    pub notified: Mutex<Vec<Notification>>,
    pub llm_calls: Mutex<u32>,
}

#[async_trait]
impl HostApi for Mock {
    async fn log(&self, plugin: &str, level: LogLevel, message: &str) {
        self.logs
            .lock()
            .unwrap()
            .push((plugin.into(), level, message.into()));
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
        self.scopes.lock().unwrap().push((scope.clone(), filter));
        Ok(vec![
            trade("1", "BTC", 1, 10.0),
            trade("2", "BTC", 2, -4.0),
            trade("3", "ETH", 3, -6.0),
            trade("4", "ETH", 4, 5.0),
        ])
    }

    async fn fills_query(
        &self,
        _plugin: &str,
        _scope: &TradeScope,
        _filter: TradeFilter,
    ) -> Result<Vec<Fill>, PluginError> {
        Ok(Vec::new())
    }

    async fn kv_get(&self, plugin: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        Ok(self
            .kv
            .lock()
            .unwrap()
            .get(&(plugin.into(), key.into()))
            .cloned())
    }

    async fn kv_set(&self, plugin: &str, key: &str, value: Vec<u8>) -> Result<(), PluginError> {
        self.kv
            .lock()
            .unwrap()
            .insert((plugin.into(), key.into()), value);
        Ok(())
    }

    async fn kv_remove(&self, plugin: &str, key: &str) -> Result<(), PluginError> {
        self.kv.lock().unwrap().remove(&(plugin.into(), key.into()));
        Ok(())
    }

    async fn kv_list(&self, plugin: &str, prefix: &str) -> Result<Vec<String>, PluginError> {
        Ok(self
            .kv
            .lock()
            .unwrap()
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
        self.fetches.lock().unwrap().push((plugin.into(), request));
        Ok(HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: b"pong".to_vec(),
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
        self.signed
            .lock()
            .unwrap()
            .push((plugin.into(), reference.into()));
        Ok(match input {
            SignInput::HmacSha256(_) => vec![0xab; 32],
            SignInput::Ed25519(_) => vec![0xcd; 64],
            SignInput::Eip712(_) => vec![0xef; 65],
        })
    }

    async fn llm_complete(
        &self,
        _plugin: &str,
        _request: LlmRequest,
    ) -> Result<Completion, PluginError> {
        *self.llm_calls.lock().unwrap() += 1;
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
        self.notified.lock().unwrap().push(notification);
        Ok(())
    }

    async fn events_emit(&self, _plugin: &str, event: EventEnvelope) -> Result<(), PluginError> {
        self.emitted.lock().unwrap().push(event);
        Ok(())
    }
}

/// A host with test-friendly settings: no compile cache, no auto-disable.
pub fn host() -> (WasmHost, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    let config = HostConfig {
        cache: CompileCache::Disabled,
        failure_policy: None,
        ..HostConfig::default()
    };
    (WasmHost::new(config, mock.clone()).unwrap(), mock)
}

pub fn grants(perms: &[&str]) -> Grants {
    Grants::parse(perms).unwrap()
}

/// Loads the example analyzer and the hostile analyzer with useful grants.
pub async fn load_analyzers(host: &WasmHost, hostile: Grants) {
    host.load(
        PluginSpec::new("acme.stats").grants(grants(&["read:trades", "route:api"])),
        fixture("acme-stats"),
    )
    .await
    .unwrap();
    host.load(
        PluginSpec::new("test.hostile").grants(hostile),
        fixture("hostile-analyzer"),
    )
    .await
    .unwrap();
}

pub async fn analyze(
    host: &WasmHost,
    id: &str,
    input: &str,
) -> Result<String, sealpilot_wasm_host::HostError> {
    match host.run(id, Call::Analyze(input.into())).await? {
        Reply::Text(s) => Ok(s),
        other => panic!("unexpected reply {other:?}"),
    }
}

/// The host is still healthy: a good plugin and the hostile plugin's
/// harmless command both work.
pub async fn assert_healthy(host: &WasmHost) {
    let stats = analyze(host, "acme.stats", "{}")
        .await
        .expect("good plugin works");
    let v: serde_json::Value = serde_json::from_str(&stats).unwrap();
    assert_eq!(v["total"]["trades"], 4);
    assert_eq!(analyze(host, "test.hostile", "ok").await.unwrap(), "ok");
}
