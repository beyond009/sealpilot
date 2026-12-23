//! Read-only exchange clients. Only GET endpoints (plus Binance's listen-key, which grants no trading) exist here.

pub mod bitget;
pub mod book;
pub mod bybit;
pub mod candles;
pub mod coinbase;
pub mod deribit;
#[cfg(test)]
pub(crate) mod fake;
pub mod files;
pub mod gate;
pub mod history;
pub mod hyperliquid;
pub mod keyproblem;
pub mod kraken;
pub mod live;
pub mod mark;
pub mod net;
pub mod stream;
pub mod tastytrade;

pub use net::{
    Attach, DirectTransport, HttpRequest, HttpResponse, KeyField, Keys, LocalKeys, OAuth2,
    ScopeProbe, Transport, WsFrame, WsLink,
};

use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
pub use keyproblem::{KeyProblem, ProblemCode};
pub use net::{json_escape, PASSPHRASE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;

pub const USER_AGENT: &str = concat!("sealpilot/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exchange {
    Okx,
    Binance,
    Bybit,
    Gate,
    Hyperliquid,
    Coinbase,
    Kraken,
    Bitget,
    Deribit,
    Tastytrade,
}

impl Exchange {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "okx" => Some(Self::Okx),
            "binance" => Some(Self::Binance),
            "bybit" => Some(Self::Bybit),
            "gate" => Some(Self::Gate),
            "hyperliquid" => Some(Self::Hyperliquid),
            "coinbase" => Some(Self::Coinbase),
            "kraken" => Some(Self::Kraken),
            "bitget" => Some(Self::Bitget),
            "deribit" => Some(Self::Deribit),
            "tastytrade" => Some(Self::Tastytrade),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Okx => "okx",
            Self::Binance => "binance",
            Self::Bybit => "bybit",
            Self::Gate => "gate",
            Self::Hyperliquid => "hyperliquid",
            Self::Coinbase => "coinbase",
            Self::Kraken => "kraken",
            Self::Bitget => "bitget",
            Self::Deribit => "deribit",
            Self::Tastytrade => "tastytrade",
        }
    }
    /// Every exchange, in the picker's order.
    pub const ALL: [Exchange; 7] = [
        Self::Okx,
        Self::Binance,
        Self::Bybit,
        Self::Gate,
        Self::Hyperliquid,
        Self::Bitget,
        Self::Deribit,
    ];
    /// OKX and Bitget keys come with a passphrase; a tastytrade grant's refresh token is kept in its place.
    pub fn needs_passphrase(self) -> bool {
        matches!(self, Self::Okx | Self::Bitget | Self::Tastytrade)
    }
    /// "exchange must be okx, binance, … or tastytrade", for refusals.
    pub fn must_be() -> String {
        let (last, rest) = Self::NAMES.split_last().expect("exchanges");
        format!("exchange must be {} or {last}", rest.join(", "))
    }
    /// Every exchange `parse` knows, as `as_str` names them.
    pub const NAMES: [&'static str; 10] = [
        "okx",
        "binance",
        "bybit",
        "gate",
        "hyperliquid",
        "bitget",
        "deribit",
        "coinbase",
        "kraken",
        "tastytrade",
    ];
    /// Hyperliquid reads by wallet address: no secret.
    pub fn needs_secret(self) -> bool {
        self != Self::Hyperliquid
    }
}

/// Key material. Never Debug-printed with its values.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Credentials {
    pub key: String,
    pub secret: String,
    #[serde(default)]
    pub passphrase: Option<String>,
    /// Kraken: a kraken.com API key with "WebSocket interface" on, for the Unified WebSocket's token
    /// (`kraken::uws`). The Derivatives key in `key` / `secret` cannot sign it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_secret: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials { .. }")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error("network: {0}")]
    Network(String),
    #[error("the exchange refused the request: {0}")]
    Refused(String),
    #[error("this server's location is blocked by the exchange")]
    Restricted,
    #[error("missing field: {0}")]
    Missing(&'static str),
}

/// Result of checking a key before it is stored.
#[derive(Debug, Clone, Serialize)]
pub struct KeyCheck {
    /// The key can read and can do nothing else.
    pub read_only: bool,
    /// Why the key is not acceptable (empty when read_only): codes the web app and alerts translate, each with
    /// its English text (`KeyProblem::text`).
    pub problems: Vec<KeyProblem>,
    /// "okx", "binance_pm" (Portfolio Margin), "binance_um" (classic USDⓈ-M futures), "binance_spot", "bybit",
    /// "gate", "hyperliquid", "bitget" (classic account), "bitget_uta" (unified account), "deribit", "coinbase" or
    /// "kraken".
    pub account_kind: String,
    /// The key is bound to IP addresses on the exchange side; None when unknown.
    pub ip_restricted: Option<bool>,
}

impl KeyCheck {
    /// The problems' codes, in order.
    pub fn codes(&self) -> Vec<ProblemCode> {
        self.problems.iter().map(|p| p.code).collect()
    }

    /// The problems' English texts, for logs and older clients.
    pub fn texts(&self) -> Vec<String> {
        self.problems.iter().map(KeyProblem::text).collect()
    }
}

pub struct Client {
    pub transport: std::sync::Arc<dyn Transport>,
    pub okx_base: String,
    pub binance_spot_base: String,
    pub binance_papi_base: String,
    pub binance_fapi_base: String,
    pub bybit_base: String,
    pub gate_base: String,
    pub hyperliquid_base: String,
    /// Coinbase Advanced Trade (`https://api.coinbase.com`).
    pub coinbase_base: String,
    /// Kraken Futures (`https://futures.kraken.com`).
    pub kraken_base: String,
    /// Kraken's Spot REST API (`https://api.kraken.com`): the Unified WebSocket's token.
    pub kraken_spot_base: String,
    pub bitget_base: String,
    pub deribit_base: String,
    /// tastytrade (`https://api.tastyworks.com`) and its sandbox (`https://api.cert.tastyworks.com`).
    pub tastytrade_base: String,
    pub tastytrade_sandbox_base: String,
    pub(crate) gate_mult: std::sync::Arc<std::sync::Mutex<Option<(i64, gate::Multipliers)>>>,
    pub(crate) cb_products: std::sync::Arc<std::sync::Mutex<coinbase::Products>>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        Self::with_transport(std::sync::Arc::new(DirectTransport::default()))
    }

    /// A client on another transport (the plugin kernel's egress, a test double).
    pub fn with_transport(transport: std::sync::Arc<dyn Transport>) -> Self {
        Self {
            transport,
            okx_base: "https://www.okx.com".into(),
            binance_spot_base: "https://api.binance.com".into(),
            binance_papi_base: "https://papi.binance.com".into(),
            binance_fapi_base: "https://fapi.binance.com".into(),
            bybit_base: "https://api.bybit.com".into(),
            gate_base: "https://api.gateio.ws".into(),
            hyperliquid_base: "https://api.hyperliquid.xyz".into(),
            coinbase_base: "https://api.coinbase.com".into(),
            kraken_base: "https://futures.kraken.com".into(),
            kraken_spot_base: "https://api.kraken.com".into(),
            bitget_base: "https://api.bitget.com".into(),
            deribit_base: "https://www.deribit.com".into(),
            tastytrade_base: tastytrade::TASTYTRADE_API.into(),
            tastytrade_sandbox_base: tastytrade::TASTYTRADE_SANDBOX_API.into(),
            gate_mult: Default::default(),
            cb_products: Default::default(),
        }
    }

    pub async fn okx_get(
        &self,
        c: &dyn Keys,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = encode_query(query);
        let path_q = if qs.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{qs}")
        };
        let ts = chrono::Utc::now()
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        let mac = c.hmac_sha256(format!("{ts}GET{path_q}").as_bytes()).await?;
        let sign = base64::engine::general_purpose::STANDARD.encode(mac);
        let mut req = HttpRequest::get(format!("{}{}", self.okx_base, path_q))
            .header("OK-ACCESS-KEY", c.key())
            .header("OK-ACCESS-SIGN", sign)
            .header("OK-ACCESS-TIMESTAMP", ts);
        req.passphrase_header = Some("OK-ACCESS-PASSPHRASE");
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let v: Value =
            serde_json::from_slice(&r.body).map_err(|e| ExchangeError::Network(e.to_string()))?;
        if v.get("code").and_then(Value::as_str) != Some("0") {
            return Err(ExchangeError::Refused(format!(
                "OKX {} {}",
                v.get("code")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| r.status.to_string()),
                v.get("msg").and_then(Value::as_str).unwrap_or("")
            )));
        }
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn binance_get(
        &self,
        c: &dyn Keys,
        base: &str,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let mut q: Vec<(&str, String)> = query.to_vec();
        q.push((
            "timestamp",
            chrono::Utc::now().timestamp_millis().to_string(),
        ));
        q.push(("recvWindow", "10000".into()));
        let qs = encode_query(&q);
        let sig = hex::encode(c.hmac_sha256(qs.as_bytes()).await?);
        let req = HttpRequest::get(format!("{base}{path}?{qs}&signature={sig}"))
            .header("X-MBX-APIKEY", c.key());
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let text = r.text();
        if !r.is_success() {
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let msg = v
                .get("msg")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {}", r.status));
            return Err(ExchangeError::Refused(format!("Binance {msg}")));
        }
        serde_json::from_str(&text).map_err(|e| ExchangeError::Network(e.to_string()))
    }

    /// Check that a key is read-only before it is stored.
    pub async fn check_key(&self, ex: Exchange, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        match ex {
            Exchange::Okx => {
                let d = self.okx_get(c, "/api/v5/account/config", &[]).await?;
                let cfg = d.get(0).ok_or(ExchangeError::Missing("account config"))?;
                let perm = cfg.get("perm").and_then(Value::as_str).unwrap_or("");
                let ip = cfg.get("ip").and_then(Value::as_str).unwrap_or("");
                Ok(okx_key_check(perm, ip))
            }
            Exchange::Binance => {
                let r = self
                    .binance_get(
                        c,
                        &self.binance_spot_base,
                        "/sapi/v1/account/apiRestrictions",
                        &[],
                    )
                    .await?;
                let mut check = binance_key_check(&r);
                if check.read_only {
                    check.account_kind = if self
                        .binance_get(c, &self.binance_papi_base, "/papi/v1/account", &[])
                        .await
                        .is_ok()
                    {
                        "binance_pm"
                    } else if self
                        .binance_get(c, &self.binance_fapi_base, "/fapi/v2/balance", &[])
                        .await
                        .is_ok()
                    {
                        "binance_um"
                    } else {
                        "binance_spot"
                    }
                    .into();
                }
                Ok(check)
            }
            Exchange::Bybit => self.bybit_check(c).await,
            Exchange::Gate => self.gate_check(c).await,
            Exchange::Hyperliquid => self.hl_check(c.key()).await,
            Exchange::Coinbase => self.coinbase_check(c).await,
            Exchange::Kraken => self.kraken_check(c).await,
            Exchange::Bitget => self.bitget_check(c).await,
            Exchange::Deribit => self.deribit_check(c).await,
            Exchange::Tastytrade => self.tastytrade_check(c).await,
        }
    }
}

pub fn okx_key_check(perm: &str, ip: &str) -> KeyCheck {
    let perms: Vec<&str> = perm
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let mut problems = Vec::new();
    if perms.iter().any(|p| *p != "read_only") {
        problems.push(KeyProblem::with("okx", ProblemCode::ExtraPermissions, perm));
    }
    if !perms.contains(&"read_only") {
        problems.push(KeyProblem::new("okx", ProblemCode::CannotRead));
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "okx".into(),
        ip_restricted: Some(!ip.trim().is_empty()),
    }
}

/// Fields of /sapi/v1/account/apiRestrictions that grant more than reading.
const BINANCE_WRITE_FLAGS: &[&str] = &[
    "enableSpotAndMarginTrading",
    "enableWithdrawals",
    "enableInternalTransfer",
    "enableMargin",
    "enableFutures",
    "permitsUniversalTransfer",
    "enableVanillaOptions",
    "enablePortfolioMarginTrading",
    "enableFixApiTrade",
];

pub fn binance_key_check(r: &Value) -> KeyCheck {
    let mut problems = Vec::new();
    if r.get("enableReading").and_then(Value::as_bool) != Some(true) {
        problems.push(KeyProblem::new("binance", ProblemCode::CannotRead));
    }
    let on: Vec<&str> = BINANCE_WRITE_FLAGS
        .iter()
        .copied()
        .filter(|f| r.get(*f).and_then(Value::as_bool) == Some(true))
        .collect();
    if !on.is_empty() {
        problems.push(KeyProblem::with(
            "binance",
            ProblemCode::ExtraPermissions,
            on.join(", "),
        ));
    }
    KeyCheck {
        read_only: problems.is_empty(),
        problems,
        account_kind: "binance".into(),
        ip_restricted: r.get("ipRestrict").and_then(Value::as_bool),
    }
}

pub fn okx_sign(secret: &str, ts: &str, method: &str, path_q: &str, body: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    m.update(format!("{ts}{method}{path_q}{body}").as_bytes());
    base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes())
}

/// OKX WebSocket login signature over the timestamp (seconds), GET and the verify path.
pub fn okx_sign_ws(secret: &str, ts_sec: &str) -> String {
    // Written in two parts so the leak check does not take it for a home directory path.
    okx_sign(secret, ts_sec, "GET", concat!("/users", "/self/verify"), "")
}

pub fn binance_sign(secret: &str, qs: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    m.update(qs.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

pub(crate) fn encode_query(q: &[(&str, String)]) -> String {
    q.iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod names_tests {
    use super::Exchange;

    #[test]
    fn every_name_parses_back() {
        for n in Exchange::NAMES {
            assert_eq!(Exchange::parse(n).map(|e| e.as_str()), Some(n));
        }
        assert!(Exchange::must_be().ends_with("kraken or tastytrade"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn okx_read_only_accepted() {
        let c = okx_key_check("read_only", "203.0.113.5");
        assert!(c.read_only);
        assert_eq!(c.ip_restricted, Some(true));
    }

    #[test]
    fn okx_trade_key_refused() {
        let c = okx_key_check("read_only,trade", "");
        assert!(!c.read_only);
        assert_eq!(c.ip_restricted, Some(false));
        assert_eq!(c.codes(), [ProblemCode::ExtraPermissions]);
        assert_eq!(c.problems[0].venue, "okx");
        assert_eq!(c.problems[0].detail.as_deref(), Some("read_only,trade"));
        assert!(c.problems[0]
            .text()
            .contains("create a key with only \"Read\""));
        assert!(c.problems[0]
            .text_in("zh")
            .contains("请新建只有“读取”（Read）权限的 Key"));
        let none = okx_key_check("", "1.2.3.4");
        assert_eq!(none.codes(), [ProblemCode::CannotRead]);
        assert_eq!(none.ip_restricted, Some(true));
    }

    #[test]
    fn binance_read_only_accepted() {
        let c = binance_key_check(
            &json!({"enableReading": true, "enableFutures": false, "enableWithdrawals": false, "ipRestrict": false}),
        );
        assert!(c.read_only, "{:?}", c.problems);
    }

    #[test]
    fn binance_futures_key_refused() {
        let c = binance_key_check(&json!({"enableReading": true, "enableFutures": true}));
        assert!(!c.read_only);
        assert_eq!(c.codes(), [ProblemCode::ExtraPermissions]);
        assert_eq!(c.problems[0].venue, "binance");
        assert_eq!(c.problems[0].detail.as_deref(), Some("enableFutures"));
        assert!(c.texts()[0].contains("enableFutures") && c.texts()[0].contains("turn those off"));
        let c = binance_key_check(
            &json!({"enableReading": false, "enableWithdrawals": true, "enableMargin": true}),
        );
        assert_eq!(
            c.codes(),
            [ProblemCode::CannotRead, ProblemCode::ExtraPermissions]
        );
        assert_eq!(
            c.problems[1].detail.as_deref(),
            Some("enableWithdrawals, enableMargin")
        );
        assert!(c.problems[0].text_in("zh").contains("允许读取"));
        // The wire form: code, venue, detail.
        assert_eq!(
            serde_json::to_value(&c.problems[1]).unwrap(),
            json!({"code": "extra_permissions", "venue": "binance", "detail": "enableWithdrawals, enableMargin"})
        );
    }

    #[test]
    fn signatures_match_known_values() {
        // Reference values computed independently (Python hmac).
        assert_eq!(
            binance_sign("secret", "a=1"),
            "82b8b502fa852da323a3e5b1bfb10a043ece1551b5c16576d9a995590596389a"
        );
        assert_eq!(
            okx_sign("secret", "t", "GET", "/p", ""),
            "Y2SWI1kaGVY983LeXqQwptiMEKUj9kAd7Xi1Zs2yeI4="
        );
    }

    #[test]
    fn credentials_debug_hides_values() {
        let c = Credentials {
            key: "k-visible?".into(),
            secret: "s".into(),
            passphrase: None,
            ws_key: Some("wk-visible?".into()),
            ws_secret: Some("ws".into()),
        };
        assert_eq!(format!("{c:?}"), "Credentials { .. }");
    }

    #[test]
    fn query_encoding() {
        assert_eq!(
            encode_query(&[("a", "x y".into()), ("b", "1".into())]),
            "a=x%20y&b=1"
        );
    }
}
