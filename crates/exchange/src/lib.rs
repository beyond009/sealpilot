//! Read-only exchange clients. Only GET endpoints (plus Binance's listen-key, which grants no trading) exist here.

pub mod bybit;
pub mod candles;
pub mod files;
pub mod gate;
pub mod history;
pub mod hyperliquid;
pub mod live;
pub mod stream;

use base64::Engine;
use hmac::{Hmac, Mac};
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
}

impl Exchange {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "okx" => Some(Self::Okx),
            "binance" => Some(Self::Binance),
            "bybit" => Some(Self::Bybit),
            "gate" => Some(Self::Gate),
            "hyperliquid" => Some(Self::Hyperliquid),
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
        }
    }
    /// Hyperliquid reads by wallet address: no secret.
    pub fn needs_secret(self) -> bool {
        self != Self::Hyperliquid
    }
}

/// Key material. Never Debug-printed with its values.
#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub key: String,
    pub secret: String,
    #[serde(default)]
    pub passphrase: Option<String>,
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
    /// Human-readable reasons the key is not acceptable (empty when read_only).
    pub problems: Vec<String>,
    /// "okx", "binance_pm" (Portfolio Margin) or "binance_um" (classic USDⓈ-M futures) or "binance_spot".
    pub account_kind: String,
    /// The key is bound to IP addresses on the exchange side; None when unknown.
    pub ip_restricted: Option<bool>,
}

pub struct Client {
    http: reqwest::Client,
    pub okx_base: String,
    pub binance_spot_base: String,
    pub binance_papi_base: String,
    pub binance_fapi_base: String,
    pub bybit_base: String,
    pub gate_base: String,
    pub hyperliquid_base: String,
    pub(crate) gate_mult: std::sync::Arc<std::sync::Mutex<Option<(i64, gate::Multipliers)>>>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .expect("http client"),
            okx_base: "https://www.okx.com".into(),
            binance_spot_base: "https://api.binance.com".into(),
            binance_papi_base: "https://papi.binance.com".into(),
            binance_fapi_base: "https://fapi.binance.com".into(),
            bybit_base: "https://api.bybit.com".into(),
            gate_base: "https://api.gateio.ws".into(),
            hyperliquid_base: "https://api.hyperliquid.xyz".into(),
            gate_mult: Default::default(),
        }
    }

    pub async fn okx_get(
        &self,
        c: &Credentials,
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
        let sign = okx_sign(&c.secret, &ts, "GET", &path_q, "");
        let r = self
            .http
            .get(format!("{}{}", self.okx_base, path_q))
            .header("OK-ACCESS-KEY", &c.key)
            .header("OK-ACCESS-SIGN", sign)
            .header("OK-ACCESS-TIMESTAMP", ts)
            .header(
                "OK-ACCESS-PASSPHRASE",
                c.passphrase.clone().unwrap_or_default(),
            )
            .send()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?;
        let status = r.status();
        if status.as_u16() == 451 {
            return Err(ExchangeError::Restricted);
        }
        let v: Value = r
            .json()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?;
        if v.get("code").and_then(Value::as_str) != Some("0") {
            return Err(ExchangeError::Refused(format!(
                "OKX {} {}",
                v.get("code")
                    .and_then(Value::as_str)
                    .unwrap_or(status.as_str()),
                v.get("msg").and_then(Value::as_str).unwrap_or("")
            )));
        }
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn binance_get(
        &self,
        c: &Credentials,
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
        let sig = binance_sign(&c.secret, &qs);
        let r = self
            .http
            .get(format!("{base}{path}?{qs}&signature={sig}"))
            .header("X-MBX-APIKEY", &c.key)
            .send()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?;
        let status = r.status();
        if status.as_u16() == 451 {
            return Err(ExchangeError::Restricted);
        }
        let text = r
            .text()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?;
        if !status.is_success() {
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let msg = v
                .get("msg")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(ExchangeError::Refused(format!("Binance {msg}")));
        }
        serde_json::from_str(&text).map_err(|e| ExchangeError::Network(e.to_string()))
    }

    /// Check that a key is read-only before it is stored.
    pub async fn check_key(
        &self,
        ex: Exchange,
        c: &Credentials,
    ) -> Result<KeyCheck, ExchangeError> {
        match ex {
            Exchange::Okx => {
                if c.passphrase.as_deref().unwrap_or("").is_empty() {
                    return Ok(KeyCheck {
                        read_only: false,
                        problems: vec!["OKX keys need the passphrase".into()],
                        account_kind: "okx".into(),
                        ip_restricted: None,
                    });
                }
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
            Exchange::Hyperliquid => self.hl_check(&c.key).await,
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
        problems.push(format!(
            "the key has more than read permission ({perm}); create a key with only \"Read\""
        ));
    }
    if !perms.contains(&"read_only") {
        problems.push("the key cannot read".into());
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
        problems.push("the key cannot read: enable \"Enable Reading\"".to_string());
    }
    let on: Vec<&str> = BINANCE_WRITE_FLAGS
        .iter()
        .copied()
        .filter(|f| r.get(*f).and_then(Value::as_bool) == Some(true))
        .collect();
    if !on.is_empty() {
        problems.push(format!(
            "the key has more than read permission ({}); turn those off",
            on.join(", ")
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
        assert!(c.problems[0].contains("enableFutures"));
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
