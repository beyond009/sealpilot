//! `acme.stats`: an example analyzer plugin.
//!
//! - `analyze({"days": 30, "base": "BTC"})` returns statistics over the
//!   closed trades the plugin may read.
//! - `GET /stats?days=30` on its API route returns the same as JSON.
//! - Each `trade.closed@1` event bumps a counter in the plugin's KV store,
//!   reported as `closed_seen`.
//!
//! Permissions: `read:trades`, `route:api`.

use std::collections::BTreeMap;

use sealpilot_plugin::prelude::*;
use serde::{Deserialize, Serialize};

const DAY_MS: i64 = 86_400_000;
const SEEN_KEY: &str = "closed_seen";

/// Plugin configuration.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Accounts to include; empty means every granted account.
    pub accounts: Vec<String>,
    /// Default look-back in days when a request names none; 0 means all.
    pub days: u32,
}

/// `analyze` input.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Input {
    days: Option<u32>,
    base: Option<String>,
}

/// Figures for one group of trades.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Figures {
    pub trades: u32,
    pub wins: u32,
    pub losses: u32,
    pub win_rate: Option<f64>,
    pub net: f64,
    pub gross: f64,
    pub fees: f64,
    pub funding: f64,
    pub avg_win: Option<f64>,
    pub avg_loss: Option<f64>,
    pub profit_factor: Option<f64>,
    pub expectancy: Option<f64>,
    pub best: Option<f64>,
    pub worst: Option<f64>,
    /// Largest peak-to-trough fall of cumulative net PnL, as a positive number.
    pub max_drawdown: f64,
    pub avg_hold_minutes: Option<f64>,
    pub liquidations: u32,
}

/// The analysis result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stats {
    pub from_ms: Option<i64>,
    pub total: Figures,
    pub by_base: BTreeMap<String, Figures>,
    pub closed_seen: u64,
}

/// Computes figures over trades in any order.
pub fn figures(trades: &[&Trade]) -> Figures {
    let mut f = Figures::default();
    if trades.is_empty() {
        return f;
    }
    let mut sorted: Vec<&Trade> = trades.to_vec();
    sorted.sort_by_key(|t| (t.closed_ms, t.key.clone()));
    let (mut win_sum, mut loss_sum, mut hold_ms) = (0.0, 0.0, 0i64);
    let (mut equity, mut peak) = (0.0f64, 0.0f64);
    for t in &sorted {
        f.trades += 1;
        f.net += t.net;
        f.gross += t.gross;
        f.fees += t.fee;
        f.funding += t.funding;
        if t.liquidated {
            f.liquidations += 1;
        }
        if t.net > 0.0 {
            f.wins += 1;
            win_sum += t.net;
        } else if t.net < 0.0 {
            f.losses += 1;
            loss_sum += t.net;
        }
        f.best = Some(f.best.map_or(t.net, |b: f64| b.max(t.net)));
        f.worst = Some(f.worst.map_or(t.net, |w: f64| w.min(t.net)));
        hold_ms += (t.closed_ms - t.opened_ms).max(0);
        equity += t.net;
        peak = peak.max(equity);
        f.max_drawdown = f.max_drawdown.max(peak - equity);
    }
    let n = f64::from(f.trades);
    let decided = f.wins + f.losses;
    f.win_rate = (decided > 0).then(|| f64::from(f.wins) / f64::from(decided));
    f.avg_win = (f.wins > 0).then(|| win_sum / f64::from(f.wins));
    f.avg_loss = (f.losses > 0).then(|| loss_sum / f64::from(f.losses));
    f.profit_factor = (loss_sum < 0.0).then(|| win_sum / -loss_sum);
    f.expectancy = Some(f.net / n);
    f.avg_hold_minutes = Some(hold_ms as f64 / n / 60_000.0);
    f
}

/// Groups trades by base asset and computes everything.
pub fn stats(trades: &[Trade], from_ms: Option<i64>, closed_seen: u64) -> Stats {
    let all: Vec<&Trade> = trades.iter().collect();
    let mut groups: BTreeMap<String, Vec<&Trade>> = BTreeMap::new();
    for t in trades {
        groups.entry(t.base.clone()).or_default().push(t);
    }
    Stats {
        from_ms,
        total: figures(&all),
        by_base: groups.into_iter().map(|(k, v)| (k, figures(&v))).collect(),
        closed_seen,
    }
}

pub struct StatsPlugin {
    config: Config,
}

impl StatsPlugin {
    fn run(&self, days: Option<u32>, base: Option<String>) -> Result<Stats> {
        let days = days.unwrap_or(self.config.days);
        let mut filter = TradeFilter::all().accounts(self.config.accounts.clone());
        let from_ms = (days > 0).then(|| clock::now_ms() - i64::from(days) * DAY_MS);
        if let Some(ms) = from_ms {
            filter = filter.since(ms);
        }
        if let Some(b) = base {
            filter = filter.base(b);
        }
        let trades = trades::query(&filter)?;
        let seen = kv::get_json::<u64>(SEEN_KEY)?.unwrap_or(0);
        sp_log!(debug, "stats over {} trades", trades.len());
        Ok(stats(&trades, from_ms, seen))
    }
}

impl Plugin for StatsPlugin {
    type Config = Config;

    fn new(config: Config) -> Result<Self> {
        if config.days > 3650 {
            return Err(Error::invalid("days must be at most 3650"));
        }
        Ok(StatsPlugin { config })
    }

    fn on_event(&mut self, event: Event) -> Result<()> {
        if event.name == "trade.closed" {
            let seen = kv::get_json::<u64>(SEEN_KEY)?.unwrap_or(0);
            kv::set_json(SEEN_KEY, &(seen + 1))?;
        }
        Ok(())
    }
}

impl Analyzer for StatsPlugin {
    fn analyze(&mut self, input: &str) -> Result<String> {
        let input: Input = json::config(input)?;
        json::to_string(&self.run(input.days, input.base)?)
    }

    fn handle(&mut self, route: RouteKind, request: Request) -> Result<Response> {
        match (route, request.method, request.path()) {
            (RouteKind::Api, Method::Get, "/stats") => {
                let days = match request.query("days") {
                    Some(d) => Some(
                        d.parse::<u32>()
                            .map_err(|_| Error::invalid("days must be a number"))?,
                    ),
                    None => None,
                };
                let base = request.query("base").map(str::to_string);
                Response::json(200, &self.run(days, base)?)
            }
            _ => Ok(Response::not_found()),
        }
    }
}

sealpilot_plugin::export_analyzer!(StatsPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(key: &str, base: &str, closed_ms: i64, net: f64) -> Trade {
        Trade {
            account: "a".into(),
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

    #[test]
    fn figures_and_drawdown() {
        let trades = vec![
            trade("1", "BTC", 1, 10.0),
            trade("2", "BTC", 2, -4.0),
            trade("3", "ETH", 3, -6.0),
            trade("4", "ETH", 4, 5.0),
        ];
        let s = stats(&trades, None, 2);
        assert_eq!(s.total.trades, 4);
        assert_eq!(s.total.wins, 2);
        assert_eq!(s.total.win_rate, Some(0.5));
        assert_eq!(s.total.net, 5.0);
        assert_eq!(s.total.profit_factor, Some(1.5));
        assert_eq!(s.total.max_drawdown, 10.0);
        assert_eq!(s.total.best, Some(10.0));
        assert_eq!(s.total.worst, Some(-6.0));
        assert_eq!(s.total.avg_hold_minutes, Some(1.0));
        assert_eq!(s.by_base["BTC"].net, 6.0);
        assert_eq!(s.by_base["ETH"].trades, 2);
        assert_eq!(s.closed_seen, 2);
    }

    #[test]
    fn empty() {
        let s = stats(&[], Some(5), 0);
        assert_eq!(s.total, Figures::default());
        assert!(s.by_base.is_empty());
    }
}
