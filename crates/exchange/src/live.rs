//! Open positions, stops and orders, read with GET requests only, in the shapes of `sealpilot_core::live`.

use crate::history::{int, num, text, BinanceFutures};
use crate::{Client, ExchangeError, HttpRequest, Keys};
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::Dir;
use serde_json::Value;
use std::collections::HashMap;

/// Positions, stops and open orders of one account.
#[derive(Debug, Default)]
pub struct AccountView {
    pub positions: Vec<Position>,
    pub stops: Vec<Stop>,
    pub orders: Vec<Order>,
}

/// The result of a closed position, once the exchange reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloseResult {
    pub pnl: f64,
    pub liquidated: bool,
}

fn arr(v: Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => Vec::new(),
    }
}

/// A stop sits below the price for a long and above it for a short.
fn loss_side(dir: Dir, trigger: f64, mark: f64) -> bool {
    trigger > 0.0
        && match dir {
            Dir::Long => trigger < mark,
            Dir::Short => trigger > mark,
        }
}

fn dir_of(pos_side: &str, fallback_long: bool) -> Dir {
    match pos_side.to_ascii_lowercase().as_str() {
        "long" => Dir::Long,
        "short" => Dir::Short,
        _ if fallback_long => Dir::Long,
        _ => Dir::Short,
    }
}

fn opt(x: f64) -> Option<f64> {
    (x.is_finite() && x > 0.0).then_some(x)
}

impl Client {
    // ------------------------------------------------------------ OKX

    /// Total equity of the trading account in USD (OKX `totalEq`).
    pub async fn okx_equity(&self, c: &dyn Keys) -> Result<f64, ExchangeError> {
        let data = arr(self.okx_get(c, "/api/v5/account/balance", &[]).await?);
        data.first()
            .filter(|b| b.get("totalEq").is_some())
            .map(|b| num(b, "totalEq"))
            .ok_or(ExchangeError::Missing("totalEq"))
    }

    pub async fn okx_view(&self, c: &dyn Keys, account: i64) -> Result<AccountView, ExchangeError> {
        let mut out = AccountView::default();
        let mut contracts: HashMap<(String, Dir), f64> = HashMap::new();
        let q_cond = [("ordType", "conditional,oco".to_string())];
        let q_trig = [("ordType", "trigger".to_string())];
        let q_move = [("ordType", "move_order_stop".to_string())];
        let (pos_res, algo_cond, algo_trig, algo_move, ord_res) = tokio::try_join!(
            self.okx_get(c, "/api/v5/account/positions", &[]),
            self.okx_get(c, "/api/v5/trade/orders-algo-pending", &q_cond),
            self.okx_get(c, "/api/v5/trade/orders-algo-pending", &q_trig),
            self.okx_get(c, "/api/v5/trade/orders-algo-pending", &q_move),
            self.okx_get(c, "/api/v5/trade/orders-pending", &[]),
        )?;
        for p in arr(pos_res) {
            let it = text(&p, "instType");
            let pos = num(&p, "pos");
            if !(it == "SWAP" || it == "FUTURES") || pos == 0.0 {
                continue;
            }
            let inst = text(&p, "instId");
            let dir = dir_of(&text(&p, "posSide"), pos > 0.0);
            let mark = opt(num(&p, "markPx")).unwrap_or(num(&p, "last"));
            let notional = num(&p, "notionalUsd").abs();
            let opened = int(&p, "cTime");
            out.positions.push(Position {
                account,
                base: base_of(&inst),
                inst: inst.clone(),
                dir,
                qty: if mark > 0.0 { notional / mark } else { 0.0 },
                entry: num(&p, "avgPx"),
                mark,
                upl: num(&p, "upl"),
                notional,
                opened_ms: (opened > 0).then_some(opened),
                leverage: opt(num(&p, "lever")),
                liq_px: opt(num(&p, "liqPx")),
            });
            contracts.insert((inst.clone(), dir), pos.abs());
            // Take-profit / stop-loss attached to the position.
            if let Some(Value::Array(algos)) = p.get("closeOrderAlgo") {
                for a in algos {
                    let trig = num(a, "slTriggerPx");
                    if loss_side(dir, trig, mark) {
                        let frac = opt(num(a, "closeFraction")).unwrap_or(1.0);
                        out.stops.push(Stop {
                            account,
                            inst: inst.clone(),
                            dir,
                            trigger: trig,
                            frac,
                        });
                    }
                }
            }
        }
        let marks: HashMap<(String, Dir), f64> = out
            .positions
            .iter()
            .map(|p| ((p.inst.clone(), p.dir), p.mark))
            .collect();
        for algo_res in [algo_cond, algo_trig, algo_move] {
            for a in arr(algo_res) {
                let inst = text(&a, "instId");
                let sell = text(&a, "side") == "sell";
                let dir = dir_of(&text(&a, "posSide"), sell);
                let Some(&mark) = marks.get(&(inst.clone(), dir)) else {
                    continue;
                };
                // Only orders that close the position: a sell closes a long, a buy closes a short.
                if sell != (dir == Dir::Long) {
                    continue;
                }
                let trig = match text(&a, "ordType").as_str() {
                    "conditional" | "oco" => num(&a, "slTriggerPx"),
                    "trigger" => num(&a, "triggerPx"),
                    _ => opt(num(&a, "moveTriggerPx")).unwrap_or(num(&a, "activePx")),
                };
                if !loss_side(dir, trig, mark) {
                    continue;
                }
                let frac = if num(&a, "closeFraction") >= 1.0 {
                    1.0
                } else {
                    let total = contracts.get(&(inst.clone(), dir)).copied().unwrap_or(0.0);
                    if total > 0.0 {
                        (num(&a, "sz") / total).min(1.0)
                    } else {
                        0.0
                    }
                };
                out.stops.push(Stop {
                    account,
                    inst,
                    dir,
                    trigger: trig,
                    frac,
                });
            }
        }
        for o in arr(ord_res) {
            let ps = text(&o, "posSide");
            out.orders.push(Order {
                account,
                inst: text(&o, "instId"),
                side: text(&o, "side"),
                dir: matches!(ps.as_str(), "long" | "short").then(|| dir_of(&ps, true)),
                px: num(&o, "px"),
                qty: num(&o, "sz"),
                kind: text(&o, "ordType"),
                reduce_only: text(&o, "reduceOnly") == "true",
                id: text(&o, "ordId"),
            });
        }
        Ok(out)
    }

    /// Trade results, fees and funding of derivatives since `start_ms`, from the account bills.
    pub async fn okx_realized_since(
        &self,
        c: &dyn Keys,
        start_ms: i64,
    ) -> Result<f64, ExchangeError> {
        let mut total = 0.0;
        let mut after: Option<String> = None;
        for _ in 0..20 {
            let mut q = vec![
                ("begin", start_ms.to_string()),
                ("limit", "100".to_string()),
            ];
            if let Some(a) = &after {
                q.push(("after", a.clone()));
            }
            let rows = arr(self.okx_get(c, "/api/v5/account/bills", &q).await?);
            for b in &rows {
                let it = text(b, "instType");
                if !(it == "SWAP" || it == "FUTURES") {
                    continue;
                }
                match text(b, "type").as_str() {
                    "2" => total += num(b, "pnl") + num(b, "fee"),
                    "8" => total += num(b, "balChg"),
                    _ => {}
                }
            }
            if rows.len() < 100 {
                break;
            }
            after = rows.last().map(|b| text(b, "billId"));
        }
        Ok(total)
    }

    pub async fn okx_close_result(
        &self,
        c: &dyn Keys,
        inst: &str,
        dir: Dir,
        opened_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let want = if dir == Dir::Long { "long" } else { "short" };
        for h in arr(self
            .okx_get(
                c,
                "/api/v5/account/positions-history",
                &[("instId", inst.into()), ("limit", "20".into())],
            )
            .await?)
        {
            let d = text(&h, "direction");
            if int(&h, "uTime") >= opened_ms - 60_000
                && (d == want || d.is_empty() || text(&h, "posSide") == want)
            {
                return Ok(Some(CloseResult {
                    pnl: num(&h, "realizedPnl"),
                    liquidated: matches!(text(&h, "type").as_str(), "3" | "4"),
                }));
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------------ Binance futures

    async fn bn(
        &self,
        c: &dyn Keys,
        v: BinanceFutures,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        self.binance_get(c, &v.base(self), path, q).await
    }

    pub async fn binance_view(
        &self,
        c: &dyn Keys,
        v: BinanceFutures,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let mut out = AccountView::default();
        let (risk_path, algo_path, orders_path) = match v {
            BinanceFutures::PortfolioMargin => (
                "/papi/v1/um/positionRisk",
                "/papi/v1/um/algo/openAlgoOrders",
                "/papi/v1/um/openOrders",
            ),
            BinanceFutures::UsdM => (
                "/fapi/v2/positionRisk",
                "/fapi/v1/openAlgoOrders",
                "/fapi/v1/openOrders",
            ),
        };
        let mut amounts: HashMap<(String, Dir), f64> = HashMap::new();
        let (risk_res, algo_res, orders_res) = tokio::join!(
            self.bn(c, v, risk_path, &[]),
            self.bn(c, v, algo_path, &[]),
            self.bn(c, v, orders_path, &[]),
        );
        for p in arr(risk_res?) {
            let amt = num(&p, "positionAmt");
            if amt == 0.0 {
                continue;
            }
            let sym = text(&p, "symbol");
            let dir = dir_of(&text(&p, "positionSide"), amt > 0.0);
            let mark = num(&p, "markPrice");
            let notional = opt(num(&p, "notional").abs()).unwrap_or(amt.abs() * mark);
            out.positions.push(Position {
                account,
                base: base_of(&sym),
                inst: sym.clone(),
                dir,
                qty: amt.abs(),
                entry: num(&p, "entryPrice"),
                mark,
                upl: num(&p, "unRealizedProfit"),
                notional,
                opened_ms: None,
                leverage: opt(num(&p, "leverage")),
                liq_px: opt(num(&p, "liquidationPrice")),
            });
            amounts.insert((sym, dir), amt.abs());
        }
        let marks: HashMap<(String, Dir), f64> = out
            .positions
            .iter()
            .map(|p| ((p.inst.clone(), p.dir), p.mark))
            .collect();
        // Stops live under algo orders since 2026; plain open orders may still hold older stop orders.
        let mut stop_rows = match algo_res {
            Ok(x) => arr(x),
            Err(ExchangeError::Refused(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        let plain = arr(orders_res?);
        for o in &plain {
            let kind = text(o, "type");
            if matches!(
                kind.as_str(),
                "STOP" | "STOP_MARKET" | "TRAILING_STOP_MARKET"
            ) {
                stop_rows.push(o.clone());
                continue;
            }
            let ps = text(o, "positionSide");
            out.orders.push(Order {
                account,
                inst: text(o, "symbol"),
                side: text(o, "side").to_lowercase(),
                dir: matches!(ps.as_str(), "LONG" | "SHORT").then(|| dir_of(&ps, true)),
                px: num(o, "price"),
                qty: num(o, "origQty"),
                kind,
                reduce_only: text(o, "reduceOnly") == "true",
                id: text(o, "orderId"),
            });
        }
        for o in stop_rows {
            let kind = [
                text(&o, "orderType"),
                text(&o, "strategyType"),
                text(&o, "type"),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            if !matches!(
                kind.as_str(),
                "STOP" | "STOP_MARKET" | "TRAILING_STOP_MARKET"
            ) {
                continue;
            }
            let sym = text(&o, "symbol");
            let sell = text(&o, "side") == "SELL";
            let dir = dir_of(&text(&o, "positionSide"), sell);
            let Some(&mark) = marks.get(&(sym.clone(), dir)) else {
                continue;
            };
            if sell != (dir == Dir::Long) {
                continue;
            }
            let trig = [
                num(&o, "triggerPrice"),
                num(&o, "stopPrice"),
                num(&o, "activatePrice"),
            ]
            .into_iter()
            .find(|x| *x > 0.0)
            .unwrap_or(0.0);
            if !loss_side(dir, trig, mark) {
                continue;
            }
            let frac = if text(&o, "closePosition") == "true" {
                1.0
            } else {
                let total = amounts.get(&(sym.clone(), dir)).copied().unwrap_or(0.0);
                let q = opt(num(&o, "quantity")).unwrap_or(num(&o, "origQty"));
                if total > 0.0 {
                    (q / total).min(1.0)
                } else {
                    0.0
                }
            };
            out.stops.push(Stop {
                account,
                inst: sym,
                dir,
                trigger: trig,
                frac,
            });
        }
        Ok(out)
    }

    const BN_PNL: [&'static str; 4] = [
        "REALIZED_PNL",
        "COMMISSION",
        "FUNDING_FEE",
        "INSURANCE_CLEAR",
    ];

    pub async fn binance_realized_since(
        &self,
        c: &dyn Keys,
        v: BinanceFutures,
        start_ms: i64,
        now_ms: i64,
    ) -> Result<f64, ExchangeError> {
        let rows = self.binance_income(c, v, start_ms, now_ms).await?;
        Ok(rows
            .iter()
            .filter(|r| Self::BN_PNL.contains(&text(r, "incomeType").as_str()))
            .map(|r| num(r, "income"))
            .sum())
    }

    pub async fn binance_close_result(
        &self,
        c: &dyn Keys,
        v: BinanceFutures,
        symbol: &str,
        opened_ms: i64,
        now_ms: i64,
    ) -> Result<Option<CloseResult>, ExchangeError> {
        let rows = self
            .binance_income(c, v, opened_ms - 60_000, now_ms)
            .await?;
        let rows: Vec<&Value> = rows
            .iter()
            .filter(|r| {
                text(r, "symbol") == symbol
                    && Self::BN_PNL.contains(&text(r, "incomeType").as_str())
            })
            .collect();
        if !rows.iter().any(|r| text(r, "incomeType") == "REALIZED_PNL") {
            return Ok(None);
        }
        Ok(Some(CloseResult {
            pnl: rows.iter().map(|r| num(r, "income")).sum(),
            liquidated: rows
                .iter()
                .any(|r| text(r, "incomeType") == "INSURANCE_CLEAR"),
        }))
    }

    /// Create (or with `renew`, keep alive) the user-data listen key. It grants reading the account's own events only.
    pub async fn binance_listen_key(
        &self,
        c: &dyn Keys,
        v: BinanceFutures,
        renew: bool,
    ) -> Result<String, ExchangeError> {
        let path = match v {
            BinanceFutures::PortfolioMargin => "/papi/v1/listenKey",
            BinanceFutures::UsdM => "/fapi/v1/listenKey",
        };
        let url = format!("{}{}", v.base(self), path);
        let req = HttpRequest::new(if renew { "PUT" } else { "POST" }, url)
            .header("X-MBX-APIKEY", c.key());
        let r = self.transport.send(req, Some(c)).await?;
        if r.status == 451 {
            return Err(ExchangeError::Restricted);
        }
        let ok = r.is_success();
        let v: Value =
            serde_json::from_slice(&r.body).map_err(|e| ExchangeError::Network(e.to_string()))?;
        if !ok {
            return Err(ExchangeError::Refused(format!(
                "Binance listen key: {}",
                text(&v, "msg")
            )));
        }
        Ok(text(&v, "listenKey"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_side() {
        assert!(loss_side(Dir::Long, 90.0, 100.0));
        assert!(
            !loss_side(Dir::Long, 110.0, 100.0),
            "a take-profit is not a stop"
        );
        assert!(loss_side(Dir::Short, 110.0, 100.0));
        assert!(!loss_side(Dir::Short, 0.0, 100.0));
    }

    #[test]
    fn direction_from_pos_side_or_sign() {
        assert_eq!(dir_of("long", false), Dir::Long);
        assert_eq!(dir_of("SHORT", true), Dir::Short);
        assert_eq!(dir_of("net", false), Dir::Short);
        assert_eq!(dir_of("BOTH", true), Dir::Long);
    }
}
