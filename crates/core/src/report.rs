//! The daily report: one plain-text message. Pure: the caller gathers the inputs.

use crate::live::{LiveTrip, HOUR, MINUTE};
use crate::{Dir, Trip};
use std::collections::BTreeMap;

pub struct ReportInput<'a> {
    /// The trading day, e.g. "2026-12-18".
    pub date: String,
    /// Account name → realized result today (None: the account could not be read).
    pub day_pnl: Vec<(String, Option<f64>)>,
    pub daily_limit: f64,
    /// Trades closed today with their account name and the rules they broke.
    pub closed: Vec<(String, &'a Trip, Vec<&'static str>)>,
    /// Alerts sent today: rule → count.
    pub alerts: BTreeMap<String, usize>,
    /// Positions open now, with their account name.
    pub open: Vec<(String, &'a LiveTrip)>,
    pub now_ms: i64,
}

fn usd(v: f64) -> String {
    let sign = if v > 0.0 {
        "+"
    } else if v < 0.0 {
        "-"
    } else {
        ""
    };
    let a = v.abs();
    if a >= 100.0 {
        format!("{sign}{a:.0}")
    } else {
        format!("{sign}{a:.2}")
    }
}

fn held(ms: i64, zh: bool) -> String {
    let h = ms as f64 / HOUR as f64;
    if h >= 48.0 {
        if zh {
            format!("{:.1} 天", h / 24.0)
        } else {
            format!("{:.1} d", h / 24.0)
        }
    } else if h >= 1.0 {
        if zh {
            format!("{h:.1} 小时")
        } else {
            format!("{h:.1} h")
        }
    } else if zh {
        format!("{} 分钟", ms / MINUTE)
    } else {
        format!("{} min", ms / MINUTE)
    }
}

fn dir(d: Dir, zh: bool) -> &'static str {
    match (d, zh) {
        (Dir::Long, true) => "多",
        (Dir::Short, true) => "空",
        (Dir::Long, false) => "long",
        (Dir::Short, false) => "short",
    }
}

/// Rule names as the report shows them.
pub fn rule_name(rule: &str, zh: bool) -> &str {
    match (rule, zh) {
        ("no_stop", true) => "没挂止损",
        ("no_stop", false) => "no stop",
        ("risk_cap", true) => "止损处亏损超上限",
        ("risk_cap", false) => "loss at stop above limit",
        ("open_risk", true) => "总风险超限",
        ("open_risk", false) => "total risk above limit",
        ("add_loser", true) => "浮亏加仓",
        ("add_loser", false) => "added to a loser",
        ("long_hold", true) => "持仓过久",
        ("long_hold", false) => "held too long",
        ("crowded", true) => "同方向仓位过多",
        ("crowded", false) => "too many in one direction",
        ("win_rush", true) => "盈利后马上开仓",
        ("win_rush", false) => "new trade right after a win",
        ("daily_limit", true) => "单日亏损上限",
        ("daily_limit", false) => "daily loss limit",
        ("loss_cap", true) => "单笔亏损超上限",
        ("loss_cap", false) => "loss above per-trade limit",
        ("liquidation", true) => "强平",
        ("liquidation", false) => "liquidation",
        ("off_list", true) => "不在品种列表",
        ("off_list", false) => "not on my list",
        ("order", true) => "订单",
        ("order", false) => "orders",
        (r, _) => r,
    }
}

pub fn daily_report(r: &ReportInput, lang: &str) -> String {
    let zh = lang == "zh";
    let mut out = Vec::new();
    out.push(if zh {
        format!("📒 {} 交易日报", r.date)
    } else {
        format!("📒 Trading day {}", r.date)
    });

    let known: Vec<f64> = r.day_pnl.iter().filter_map(|(_, v)| *v).collect();
    let total: f64 = known.iter().sum();
    let parts: Vec<String> = r
        .day_pnl
        .iter()
        .map(|(n, v)| format!("{n} {}", v.map(usd).unwrap_or_else(|| "?".into())))
        .collect();
    let limit_note = if total <= -r.daily_limit {
        if zh {
            "，到了单日亏损上限"
        } else {
            ", at the daily loss limit"
        }
    } else {
        ""
    };
    if zh {
        out.push(format!(
            "今日已实现 {}（{}）{limit_note}",
            usd(total),
            parts.join("，")
        ));
    } else {
        out.push(format!(
            "Realized today {} ({}){limit_note}",
            usd(total),
            parts.join(", ")
        ));
    }

    if r.closed.is_empty() {
        out.push(if zh {
            "今天没有平仓。".into()
        } else {
            "No trades closed today.".into()
        });
    } else {
        let wins = r.closed.iter().filter(|(_, t, _)| t.net > 0.0).count();
        let net: f64 = r.closed.iter().map(|(_, t, _)| t.net).sum();
        let clean = r
            .closed
            .iter()
            .filter(|(_, _, tags)| tags.is_empty())
            .count();
        out.push(String::new());
        if zh {
            out.push(format!(
                "平仓 {} 笔，盈利 {wins} 笔，合计 {}；{clean} 笔没有违反规则：",
                r.closed.len(),
                usd(net)
            ));
        } else {
            out.push(format!(
                "Closed {} trades, {wins} winners, net {}; {clean} broke no rule:",
                r.closed.len(),
                usd(net)
            ));
        }
        for (name, t, tags) in &r.closed {
            let h = held(t.closed_ms - t.opened_ms, zh);
            let mut line = if zh {
                format!(
                    "· {name} {} {} {}，持仓 {h}",
                    t.base,
                    dir(t.dir, zh),
                    usd(t.net)
                )
            } else {
                format!(
                    "· {name} {} {} {}, held {h}",
                    t.base,
                    dir(t.dir, zh),
                    usd(t.net)
                )
            };
            if t.liquidated {
                line.push_str(if zh { "，强平" } else { ", liquidated" });
            }
            if !tags.is_empty() {
                let names: Vec<&str> = tags
                    .iter()
                    .filter(|x| **x != "liquidation")
                    .map(|x| rule_name(x, zh))
                    .collect();
                if !names.is_empty() {
                    line.push_str(&if zh {
                        format!("（{}）", names.join("、"))
                    } else {
                        format!(" ({})", names.join(", "))
                    });
                }
            }
            out.push(line);
        }
    }

    if !r.open.is_empty() {
        out.push(String::new());
        let no_stop = r.open.iter().filter(|(_, t)| t.stop_frac < 0.99).count();
        if zh {
            out.push(format!(
                "当前持仓 {} 个，{no_stop} 个止损没有覆盖全部仓位：",
                r.open.len()
            ));
        } else {
            out.push(format!(
                "{} positions open, {no_stop} without a full stop:",
                r.open.len()
            ));
        }
        for (name, t) in &r.open {
            let stop = if t.stop_frac < 0.99 {
                if zh {
                    format!("止损覆盖 {:.0}%", t.stop_frac * 100.0)
                } else {
                    format!("stop covers {:.0}%", t.stop_frac * 100.0)
                }
            } else if zh {
                format!("止损处 {}", usd(-t.stop_loss))
            } else {
                format!("at stop {}", usd(-t.stop_loss))
            };
            if zh {
                out.push(format!(
                    "· {name} {} {}，浮盈 {}，{stop}，已持仓 {}",
                    t.base,
                    dir(t.dir, zh),
                    usd(t.upl),
                    held(r.now_ms - t.opened_ms, zh)
                ));
            } else {
                out.push(format!(
                    "· {name} {} {}, unrealized {}, {stop}, open {}",
                    t.base,
                    dir(t.dir, zh),
                    usd(t.upl),
                    held(r.now_ms - t.opened_ms, zh)
                ));
            }
        }
    }

    let alerts: Vec<(&String, &usize)> = r
        .alerts
        .iter()
        .filter(|(k, _)| k.as_str() != "order")
        .collect();
    if !alerts.is_empty() {
        out.push(String::new());
        let parts: Vec<String> = alerts
            .iter()
            .map(|(k, n)| format!("{} {n}", rule_name(k, zh)))
            .collect();
        if zh {
            out.push(format!("今日提醒：{}", parts.join("，")));
        } else {
            out.push(format!("Alerts today: {}", parts.join(", ")));
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trips::FillFacts;

    fn trip(net: f64, liquidated: bool) -> Trip {
        Trip {
            key: "k".into(),
            inst: "BTC-USDT-SWAP".into(),
            base: "BTC".into(),
            dir: Dir::Long,
            opened_ms: 0,
            closed_ms: 2 * HOUR,
            entry_px: 100.0,
            exit_px: 101.0,
            max_qty: 1.0,
            notional: 100.0,
            gross: net,
            fee: 0.0,
            funding: 0.0,
            net,
            liquidated,
            carried: false,
            leverage: None,
            facts: None::<FillFacts>,
        }
    }

    #[test]
    fn report_lists_trades_rules_and_alerts() {
        let (a, b) = (trip(30.0, false), trip(-80.0, true));
        let r = ReportInput {
            date: "2026-12-18".into(),
            day_pnl: vec![("OKX".into(), Some(-50.0)), ("Binance".into(), None)],
            daily_limit: 150.0,
            closed: vec![
                ("OKX".into(), &a, vec![]),
                ("OKX".into(), &b, vec!["loss_cap", "liquidation"]),
            ],
            alerts: BTreeMap::from([("no_stop".to_string(), 2), ("order".to_string(), 9)]),
            open: vec![],
            now_ms: 3 * HOUR,
        };
        let en = daily_report(&r, "en");
        assert!(
            en.contains("Realized today -50.00 (OKX -50.00, Binance ?)"),
            "{en}"
        );
        assert!(
            en.contains("Closed 2 trades, 1 winners, net -50.00; 1 broke no rule"),
            "{en}"
        );
        assert!(
            en.contains("liquidated (loss above per-trade limit)"),
            "{en}"
        );
        assert!(en.contains("Alerts today: no stop 2"), "{en}");
        assert!(!en.contains("orders"), "order pushes are not alerts");
        let zh = daily_report(&r, "zh");
        assert!(zh.contains("持仓 2.0 小时，强平（单笔亏损超上限）"), "{zh}");
    }

    #[test]
    fn quiet_day() {
        let r = ReportInput {
            date: "d".into(),
            day_pnl: vec![("OKX".into(), Some(0.0))],
            daily_limit: 150.0,
            closed: vec![],
            alerts: BTreeMap::new(),
            open: vec![],
            now_ms: 0,
        };
        assert_eq!(
            daily_report(&r, "en"),
            "📒 Trading day d\nRealized today 0.00 (OKX 0.00)\nNo trades closed today."
        );
    }
}
