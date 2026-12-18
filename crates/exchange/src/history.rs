//! Trade history: OKX positions and fills, Binance USDⓈ-M fills and income (Portfolio Margin or classic futures),
//! and Binance's asynchronous history downloads.

use crate::{Client, Credentials, ExchangeError};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, FillFacts, Income, IncomeKind, PosSide, Side, Trip};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

const WEEK_MS: i64 = 7 * 86_400_000;
const STABLE: &[&str] = &["USDT", "USDC", "BUSD", "FDUSD", "USD"];

pub(crate) fn num(v: &Value, k: &str) -> f64 {
    match v.get(k) {
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub(crate) fn text(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn int(v: &Value, k: &str) -> i64 {
    match v.get(k) {
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}

pub(crate) async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

// ---------------------------------------------------------------- OKX

/// Contract size and its unit per instrument: (ctVal, ctValCcy, settleCcy).
pub type OkxContracts = HashMap<String, (f64, String, String)>;

impl Client {
    pub async fn okx_contracts(&self) -> Result<OkxContracts, ExchangeError> {
        let mut out = HashMap::new();
        for inst_type in ["SWAP", "FUTURES"] {
            let v = self
                .public_get(&format!(
                    "{}/api/v5/public/instruments?instType={inst_type}",
                    self.okx_base
                ))
                .await?;
            for i in v
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                out.insert(
                    text(i, "instId"),
                    (num(i, "ctVal"), text(i, "ctValCcy"), text(i, "settleCcy")),
                );
            }
        }
        Ok(out)
    }

    /// Every closed position, newest first, until `stop_before_ms` (exclusive) or the start of the history.
    pub async fn okx_positions_history(
        &self,
        c: &Credentials,
        stop_before_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        for inst_type in ["SWAP", "FUTURES"] {
            let mut after: Option<String> = None;
            loop {
                let mut q = vec![
                    ("instType", inst_type.to_string()),
                    ("limit", "100".to_string()),
                ];
                if let Some(a) = &after {
                    q.push(("after", a.clone()));
                }
                let page = self
                    .okx_get(c, "/api/v5/account/positions-history", &q)
                    .await?;
                let rows = page.as_array().cloned().unwrap_or_default();
                let n = rows.len();
                let mut reached = false;
                for r in rows {
                    if int(&r, "uTime") < stop_before_ms {
                        reached = true;
                        break;
                    }
                    out.push(r);
                }
                if reached || n < 100 {
                    break;
                }
                after = out.last().map(|r| text(r, "uTime"));
                pause(250).await;
            }
        }
        Ok(out)
    }

    /// Fills of the last three months (what OKX keeps), newer than `since_ms`.
    pub async fn okx_fills(
        &self,
        c: &Credentials,
        since_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        for inst_type in ["SWAP", "FUTURES"] {
            let mut after: Option<String> = None;
            loop {
                let mut q = vec![
                    ("instType", inst_type.to_string()),
                    ("limit", "100".to_string()),
                ];
                if let Some(a) = &after {
                    q.push(("after", a.clone()));
                }
                let page = self.okx_get(c, "/api/v5/trade/fills-history", &q).await?;
                let rows = page.as_array().cloned().unwrap_or_default();
                let n = rows.len();
                let mut reached = false;
                for r in rows {
                    if int(&r, "ts") <= since_ms {
                        reached = true;
                        break;
                    }
                    out.push(r);
                }
                if reached || n < 100 {
                    break;
                }
                after = out.last().map(|r| text(r, "billId"));
                pause(250).await;
            }
        }
        Ok(out)
    }

    pub async fn public_get(&self, url: &str) -> Result<Value, ExchangeError> {
        let r = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?;
        if r.status().as_u16() == 451 {
            return Err(ExchangeError::Restricted);
        }
        r.json()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))
    }

    pub async fn download(&self, url: &str) -> Result<Vec<u8>, ExchangeError> {
        let r = self
            .http
            .get(url)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?;
        if !r.status().is_success() {
            return Err(ExchangeError::Refused(format!(
                "download: HTTP {}",
                r.status()
            )));
        }
        Ok(r.bytes()
            .await
            .map_err(|e| ExchangeError::Network(e.without_url().to_string()))?
            .to_vec())
    }
}

/// Coin quantity of `contracts` (linear: ctVal is in the base coin; inverse: ctVal is in USD).
fn okx_qty(contracts: f64, px: f64, ct: Option<&(f64, String, String)>) -> f64 {
    match ct {
        Some((v, ccy, _)) if STABLE.contains(&ccy.as_str()) => {
            if px > 0.0 {
                contracts * v / px
            } else {
                0.0
            }
        }
        Some((v, _, _)) => contracts * v,
        None => contracts,
    }
}

/// OKX keeps whole positions with their result; map them straight to trades.
pub fn okx_trip(r: &Value, ct: &OkxContracts) -> Trip {
    let inst = text(r, "instId");
    let c = ct.get(&inst);
    let entry = num(r, "openAvgPx");
    let exit = num(r, "closeAvgPx");
    let qty = okx_qty(num(r, "openMaxPos"), entry, c);
    // Coin-margined contracts report PnL in the coin: convert at the close price.
    let to_usd = match c {
        Some((_, _, settle)) if !settle.is_empty() && !STABLE.contains(&settle.as_str()) => {
            exit.max(0.0)
        }
        _ => 1.0,
    };
    let dir = match text(r, "direction").as_str() {
        "short" => Dir::Short,
        _ => Dir::Long,
    };
    let ty = text(r, "type");
    Trip {
        key: format!("{}-{}", text(r, "posId"), text(r, "uTime")),
        base: base_of(&inst),
        inst,
        dir,
        opened_ms: int(r, "cTime"),
        closed_ms: int(r, "uTime"),
        entry_px: entry,
        exit_px: exit,
        max_qty: qty,
        notional: qty * entry,
        gross: num(r, "pnl") * to_usd,
        fee: num(r, "fee") * to_usd,
        funding: num(r, "fundingFee") * to_usd,
        net: num(r, "realizedPnl") * to_usd,
        liquidated: ty == "3" || ty == "4",
        carried: false,
        leverage: Some(num(r, "lever")).filter(|l| *l > 0.0),
        facts: None::<FillFacts>,
    }
}

pub fn okx_fill(r: &Value, ct: &OkxContracts) -> sealpilot_core::Fill {
    let inst = text(r, "instId");
    let px = num(r, "fillPx");
    let fee_ccy = text(r, "feeCcy");
    let fee = num(r, "fee");
    sealpilot_core::Fill {
        qty: okx_qty(num(r, "fillSz"), px, ct.get(&inst)),
        inst,
        ts: int(r, "ts"),
        side: if text(r, "side") == "sell" {
            Side::Sell
        } else {
            Side::Buy
        },
        pos_side: match text(r, "posSide").as_str() {
            "long" => PosSide::Long,
            "short" => PosSide::Short,
            _ => PosSide::Both,
        },
        px,
        fee: if STABLE.contains(&fee_ccy.as_str()) {
            fee
        } else {
            fee * px
        },
        realized: num(r, "fillPnl"),
        maker: text(r, "execType") == "M",
        trade_id: text(r, "tradeId"),
        order_id: text(r, "ordId"),
    }
}

// ---------------------------------------------------------------- Binance USDⓈ-M

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinanceFutures {
    /// Portfolio Margin (统一账户): papi, /papi/v1/um/…
    PortfolioMargin,
    /// Classic USDⓈ-M futures account: fapi, /fapi/v1/…
    UsdM,
}

impl BinanceFutures {
    pub fn from_kind(kind: &str) -> Option<Self> {
        match kind {
            "binance_pm" => Some(Self::PortfolioMargin),
            "binance_um" => Some(Self::UsdM),
            _ => None,
        }
    }
    pub(crate) fn base(self, c: &Client) -> String {
        match self {
            Self::PortfolioMargin => c.binance_papi_base.clone(),
            Self::UsdM => c.binance_fapi_base.clone(),
        }
    }
    pub(crate) fn path(self, p: &str) -> String {
        match self {
            Self::PortfolioMargin => format!("/papi/v1/um/{p}"),
            Self::UsdM => format!("/fapi/v1/{p}"),
        }
    }
}

impl Client {
    async fn bn_retry(
        &self,
        c: &Credentials,
        v: BinanceFutures,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let mut wait = 5_000;
        for _ in 0..5 {
            match self.binance_get(c, &v.base(self), &v.path(path), q).await {
                Err(ExchangeError::Refused(m))
                    if m.contains("429")
                        || m.contains("418")
                        || m.contains("Too many")
                        || m.contains("-1003") =>
                {
                    pause(wait).await;
                    wait *= 2;
                }
                other => return other,
            }
        }
        Err(ExchangeError::Refused(
            "rate limited by Binance; try again later".into(),
        ))
    }

    /// Income (funding, fees, realized PnL, liquidation fees, …) between two times, in 7-day pages.
    pub async fn binance_income(
        &self,
        c: &Credentials,
        v: BinanceFutures,
        since_ms: i64,
        until_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut end = until_ms;
        while end > since_ms {
            let start = (end - WEEK_MS + 1).max(since_ms);
            let mut cursor = start;
            loop {
                let q = [
                    ("startTime", cursor.to_string()),
                    ("endTime", end.to_string()),
                    ("limit", "1000".to_string()),
                ];
                let page = self.bn_retry(c, v, "income", &q).await?;
                let rows = page.as_array().cloned().unwrap_or_default();
                let n = rows.len();
                let mut max_t = cursor;
                for r in rows {
                    max_t = max_t.max(int(&r, "time"));
                    if seen.insert((text(&r, "tranId"), text(&r, "incomeType"), int(&r, "time"))) {
                        out.push(r);
                    }
                }
                if n < 1000 {
                    break;
                }
                cursor = max_t + 1;
            }
            end = start - 1;
            pause(150).await;
        }
        Ok(out)
    }

    /// Fills of one symbol newer than `since_ms` (Binance keeps about six months), in 7-day pages.
    pub async fn binance_user_trades(
        &self,
        c: &Credentials,
        v: BinanceFutures,
        symbol: &str,
        since_ms: i64,
        until_ms: i64,
    ) -> Result<Vec<Value>, ExchangeError> {
        let mut out: HashMap<String, Value> = HashMap::new();
        let mut end = until_ms;
        while end > since_ms {
            let start = (end - WEEK_MS + 1).max(since_ms);
            let q = [
                ("symbol", symbol.to_string()),
                ("startTime", start.to_string()),
                ("endTime", end.to_string()),
                ("limit", "1000".to_string()),
            ];
            let mut page = self
                .bn_retry(c, v, "userTrades", &q)
                .await?
                .as_array()
                .cloned()
                .unwrap_or_default();
            while !page.is_empty() {
                let full = page.len() >= 1000;
                let last_id = int(page.last().expect("non-empty"), "id");
                for r in page {
                    out.insert(text(&r, "id"), r);
                }
                if !full {
                    break;
                }
                let q = [
                    ("symbol", symbol.to_string()),
                    ("fromId", (last_id + 1).to_string()),
                    ("limit", "1000".to_string()),
                ];
                page = self
                    .bn_retry(c, v, "userTrades", &q)
                    .await?
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|r| int(r, "time") <= end)
                    .collect();
            }
            end = start - 1;
            pause(250).await;
        }
        let mut v: Vec<Value> = out.into_values().collect();
        v.sort_by_key(|r| (int(r, "time"), int(r, "id")));
        Ok(v)
    }

    /// Ask Binance to prepare a history file ("trade" or "income") for at most one year.
    /// Binance allows only a few of these per month and counts the website's exports too:
    /// call this once per period, never in a retry loop.
    pub async fn binance_async_request(
        &self,
        c: &Credentials,
        v: BinanceFutures,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<String, ExchangeError> {
        let q = [
            ("startTime", start_ms.to_string()),
            ("endTime", end_ms.to_string()),
        ];
        let r = self
            .binance_get(c, &v.base(self), &v.path(&format!("{kind}/asyn")), &q)
            .await?;
        let id = text(&r, "downloadId");
        if id.is_empty() {
            return Err(ExchangeError::Missing("downloadId"));
        }
        Ok(id)
    }

    /// The file's URL once Binance has prepared it.
    pub async fn binance_async_url(
        &self,
        c: &Credentials,
        v: BinanceFutures,
        kind: &str,
        download_id: &str,
    ) -> Result<Option<String>, ExchangeError> {
        let r = self
            .bn_retry(
                c,
                v,
                &format!("{kind}/asyn/id"),
                &[("downloadId", download_id.to_string())],
            )
            .await?;
        let url = text(&r, "url");
        Ok((text(&r, "status") == "completed" && !url.is_empty()).then_some(url))
    }
}

pub fn binance_fill(r: &Value) -> sealpilot_core::Fill {
    let asset = text(r, "commissionAsset");
    let fee = num(r, "commission");
    sealpilot_core::Fill {
        inst: text(r, "symbol"),
        ts: int(r, "time"),
        side: if text(r, "side") == "SELL" {
            Side::Sell
        } else {
            Side::Buy
        },
        pos_side: match text(r, "positionSide").as_str() {
            "LONG" => PosSide::Long,
            "SHORT" => PosSide::Short,
            _ => PosSide::Both,
        },
        px: num(r, "price"),
        qty: num(r, "qty"),
        // Fees paid in BNB are not converted (no price at hand): counted as 0.
        fee: if STABLE.contains(&asset.as_str()) || asset.is_empty() {
            -fee
        } else {
            0.0
        },
        realized: num(r, "realizedPnl"),
        maker: matches!(r.get("maker"), Some(Value::Bool(true)))
            || text(r, "maker").eq_ignore_ascii_case("true"),
        trade_id: text(r, "id"),
        order_id: text(r, "orderId"),
    }
}

/// Funding and liquidation fees; other income types are not needed to rebuild trades.
pub fn binance_income_row(r: &Value) -> Option<(Income, String)> {
    let kind = match text(r, "incomeType").as_str() {
        "FUNDING_FEE" => IncomeKind::Funding,
        "INSURANCE_CLEAR" => IncomeKind::LiquidationFee,
        _ => return None,
    };
    Some((
        Income {
            ts: int(r, "time"),
            kind,
            inst: text(r, "symbol"),
            amount: num(r, "income"),
        },
        text(r, "tranId"),
    ))
}
