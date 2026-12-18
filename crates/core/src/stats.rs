//! Dashboard figures from closed trades.

use crate::history::{dir_name, local_day, tag_rules, HISTORY_RULES};
use crate::{Dir, RuleSettings, Trip};
use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub wins: usize,
    pub win_rate: f64,
    pub net: f64,
    pub gross: f64,
    pub fee: f64,
    pub funding: f64,
    pub avg_win: f64,
    pub avg_loss: f64,
    /// Sum of wins ÷ sum of losses; None without losses.
    pub profit_factor: Option<f64>,
    pub expectancy: f64,
}

pub fn summary(ts: &[&Trip]) -> Summary {
    let n = ts.len();
    if n == 0 {
        return Summary::default();
    }
    let wins: Vec<f64> = ts.iter().filter(|t| t.net > 0.0).map(|t| t.net).collect();
    let losses: Vec<f64> = ts.iter().filter(|t| t.net <= 0.0).map(|t| t.net).collect();
    let net: f64 = ts.iter().map(|t| t.net).sum();
    let sum_w: f64 = wins.iter().sum();
    let sum_l: f64 = losses.iter().sum();
    Summary {
        n,
        wins: wins.len(),
        win_rate: wins.len() as f64 / n as f64,
        net,
        gross: ts.iter().map(|t| t.gross).sum(),
        fee: ts.iter().map(|t| t.fee).sum(),
        funding: ts.iter().map(|t| t.funding).sum(),
        avg_win: if wins.is_empty() {
            0.0
        } else {
            sum_w / wins.len() as f64
        },
        avg_loss: if losses.is_empty() {
            0.0
        } else {
            sum_l / losses.len() as f64
        },
        profit_factor: if sum_l < 0.0 {
            Some(sum_w / -sum_l)
        } else {
            None
        },
        expectancy: net / n as f64,
    }
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub key: String,
    #[serde(flatten)]
    pub s: Summary,
}

#[derive(Debug, Serialize)]
pub struct RuleCost {
    pub rule: &'static str,
    pub n: usize,
    pub net: f64,
}

#[derive(Debug, Serialize)]
pub struct TripRow {
    pub account_id: i64,
    pub key: String,
    pub inst: String,
    pub base: String,
    pub dir: &'static str,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub entry_px: f64,
    pub exit_px: f64,
    pub max_qty: f64,
    pub notional: f64,
    pub gross: f64,
    pub fee: f64,
    pub funding: f64,
    pub net: f64,
    pub liquidated: bool,
    pub carried: bool,
    pub leverage: Option<f64>,
    pub adds: Option<u32>,
    pub adds_loser: Option<u32>,
    pub orders: Option<u32>,
    pub taker_share: Option<f64>,
    pub rules: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Dashboard {
    pub summary: Summary,
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// How many of the largest losses `without_top` leaves out.
    pub top_k: usize,
    pub without_top: Summary,
    /// Share of all losses that the `top_k` largest make up.
    pub top_loss_share: f64,
    /// (close time, cumulative net) per trade.
    pub equity: Vec<(i64, f64)>,
    pub max_drawdown: f64,
    pub monthly: Vec<Group>,
    pub yearly: Vec<Group>,
    pub hold: Vec<Group>,
    pub instruments: Vec<Group>,
    pub directions: Vec<Group>,
    pub rules: Vec<RuleCost>,
    pub clean: Summary,
    pub broken: Summary,
    /// Taker share weighted by fills, where fills are known.
    pub taker_share: Option<f64>,
    pub top_losses: Vec<TripRow>,
}

pub const HOLD_BUCKETS: &[(&str, f64, f64)] = &[
    ("<30m", 0.0, 0.5),
    ("30m-2h", 0.5, 2.0),
    ("2h-12h", 2.0, 12.0),
    ("12h-48h", 12.0, 48.0),
    (">48h", 48.0, f64::INFINITY),
];

/// Year and month (1–12) of a local time, from the local day number (proleptic Gregorian).
pub fn year_month(ms: i64, offset_min: i32) -> (i64, u32) {
    let z = local_day(ms, offset_min) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m)
}

pub fn trip_row(account_id: i64, t: &Trip, rules: Vec<&'static str>) -> TripRow {
    TripRow {
        account_id,
        key: t.key.clone(),
        inst: t.inst.clone(),
        base: t.base.clone(),
        dir: dir_name(t.dir),
        opened_ms: t.opened_ms,
        closed_ms: t.closed_ms,
        entry_px: t.entry_px,
        exit_px: t.exit_px,
        max_qty: t.max_qty,
        notional: t.notional,
        gross: t.gross,
        fee: t.fee,
        funding: t.funding,
        net: t.net,
        liquidated: t.liquidated,
        carried: t.carried,
        leverage: t.leverage,
        adds: t.facts.as_ref().map(|f| f.adds),
        adds_loser: t.facts.as_ref().map(|f| f.adds_loser),
        orders: t.facts.as_ref().map(|f| f.orders),
        taker_share: t.facts.as_ref().map(|f| f.taker_share),
        rules,
    }
}

fn grouped<K: Ord + Clone + ToString>(ts: &[&Trip], key: impl Fn(&Trip) -> K) -> Vec<Group> {
    let mut m: std::collections::BTreeMap<K, Vec<&Trip>> = std::collections::BTreeMap::new();
    for t in ts {
        m.entry(key(t)).or_default().push(t);
    }
    m.into_iter()
        .map(|(k, v)| Group {
            key: k.to_string(),
            s: summary(&v),
        })
        .collect()
}

/// `trips`: (account id, trade). `tags` from `tag_rules` are computed here over all given trades.
pub fn dashboard(
    trips: &[(i64, &Trip)],
    rules: &RuleSettings,
    offset_min: i32,
    top_k: usize,
) -> Dashboard {
    let refs: Vec<&Trip> = trips.iter().map(|(_, t)| *t).collect();
    let tags = tag_rules(&refs, rules, offset_min);
    let all = summary(&refs);

    let mut order: Vec<usize> = (0..refs.len()).collect();
    order.sort_by(|&a, &b| refs[a].net.total_cmp(&refs[b].net));
    let top: Vec<usize> = order
        .iter()
        .copied()
        .take(top_k)
        .filter(|&i| refs[i].net < 0.0)
        .collect();
    let rest: Vec<&Trip> = (0..refs.len())
        .filter(|i| !top.contains(i))
        .map(|i| refs[i])
        .collect();
    let all_losses: f64 = refs.iter().filter(|t| t.net < 0.0).map(|t| t.net).sum();
    let top_sum: f64 = top.iter().map(|&i| refs[i].net).sum();

    let mut by_close: Vec<&Trip> = refs.clone();
    by_close.sort_by_key(|t| t.closed_ms);
    let (mut cum, mut peak, mut dd) = (0.0f64, 0.0f64, 0.0f64);
    let equity: Vec<(i64, f64)> = by_close
        .iter()
        .map(|t| {
            cum += t.net;
            peak = peak.max(cum);
            dd = dd.max(peak - cum);
            (t.closed_ms, cum)
        })
        .collect();

    let rule_costs = HISTORY_RULES
        .iter()
        .map(|r| {
            let hit: Vec<&Trip> = (0..refs.len())
                .filter(|&i| tags[i].contains(r))
                .map(|i| refs[i])
                .collect();
            RuleCost {
                rule: r,
                n: hit.len(),
                net: hit.iter().map(|t| t.net).sum(),
            }
        })
        .collect();
    let clean: Vec<&Trip> = (0..refs.len())
        .filter(|&i| tags[i].is_empty())
        .map(|i| refs[i])
        .collect();
    let broken: Vec<&Trip> = (0..refs.len())
        .filter(|&i| !tags[i].is_empty())
        .map(|i| refs[i])
        .collect();

    let with_facts: Vec<_> = refs.iter().filter_map(|t| t.facts.as_ref()).collect();
    let fills: u32 = with_facts.iter().map(|f| f.fills).sum();
    let taker_share = (fills > 0).then(|| {
        with_facts
            .iter()
            .map(|f| f.taker_share * f.fills as f64)
            .sum::<f64>()
            / fills as f64
    });

    let mut instruments = grouped(&refs, |t| t.base.clone());
    instruments.sort_by(|a, b| a.s.net.total_cmp(&b.s.net));

    Dashboard {
        summary: all,
        first_ms: refs.iter().map(|t| t.opened_ms).min(),
        last_ms: refs.iter().map(|t| t.closed_ms).max(),
        top_k,
        without_top: summary(&rest),
        top_loss_share: if all_losses < 0.0 {
            top_sum / all_losses
        } else {
            0.0
        },
        equity,
        max_drawdown: dd,
        monthly: grouped(&refs, |t| {
            let (y, m) = year_month(t.closed_ms, offset_min);
            format!("{y}-{m:02}")
        }),
        yearly: grouped(&refs, |t| year_month(t.closed_ms, offset_min).0),
        hold: HOLD_BUCKETS
            .iter()
            .map(|(name, lo, hi)| {
                let v: Vec<&Trip> = refs
                    .iter()
                    .copied()
                    .filter(|t| {
                        (t.hold_ms() as f64 / 3_600_000.0) >= *lo
                            && (t.hold_ms() as f64 / 3_600_000.0) < *hi
                    })
                    .collect();
                Group {
                    key: name.to_string(),
                    s: summary(&v),
                }
            })
            .collect(),
        instruments,
        directions: [Dir::Long, Dir::Short]
            .iter()
            .map(|d| {
                let v: Vec<&Trip> = refs.iter().copied().filter(|t| t.dir == *d).collect();
                Group {
                    key: dir_name(*d).to_string(),
                    s: summary(&v),
                }
            })
            .collect(),
        rules: rule_costs,
        clean: summary(&clean),
        broken: summary(&broken),
        taker_share,
        top_losses: top
            .iter()
            .map(|&i| trip_row(trips[i].0, refs[i], tags[i].clone()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(net: f64, open_ms: i64, close_ms: i64) -> Trip {
        Trip {
            key: format!("{open_ms}"),
            inst: "ETHUSDT".into(),
            base: "ETH".into(),
            dir: Dir::Long,
            opened_ms: open_ms,
            closed_ms: close_ms,
            entry_px: 1.0,
            exit_px: 1.0,
            max_qty: 1.0,
            notional: 1.0,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated: false,
            carried: false,
            leverage: None,
            facts: None,
        }
    }

    #[test]
    fn summary_figures() {
        let a = t(30.0, 0, 1);
        let b = t(-10.0, 2, 3);
        let c = t(-20.0, 4, 5);
        let s = summary(&[&a, &b, &c]);
        assert_eq!(s.n, 3);
        assert_eq!(s.wins, 1);
        assert!((s.profit_factor.unwrap() - 1.0).abs() < 1e-9);
        assert!((s.avg_loss + 15.0).abs() < 1e-9);
    }

    #[test]
    fn calendar_months() {
        assert_eq!(year_month(0, 0), (1970, 1));
        // 2024-02-29 12:00 UTC
        assert_eq!(year_month(1_709_208_000_000, 0), (2024, 2));
        // 2024-12-31 20:00 UTC is already 2025-01 at UTC+8
        assert_eq!(year_month(1_735_675_200_000, 480), (2025, 1));
    }

    #[test]
    fn dashboard_top_losses_and_drawdown() {
        let ts = [
            t(100.0, 0, 10),
            t(-60.0, 20, 30),
            t(-10.0, 40, 50),
            t(50.0, 60, 70),
        ];
        let pairs: Vec<(i64, &Trip)> = ts.iter().map(|x| (1, x)).collect();
        let d = dashboard(&pairs, &RuleSettings::default(), 0, 1);
        assert_eq!(d.top_losses.len(), 1);
        assert_eq!(d.top_losses[0].net, -60.0);
        assert!((d.without_top.net - 140.0).abs() < 1e-9);
        assert!((d.max_drawdown - 70.0).abs() < 1e-9);
        assert!((d.top_loss_share - 60.0 / 70.0).abs() < 1e-9);
        assert_eq!(d.equity.last().unwrap().1, 80.0);
    }
}
