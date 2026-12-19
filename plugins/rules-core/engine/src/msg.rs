//! What an alert says ([`Message`]) and its text in English and Chinese ([`render`]). A message is also a
//! translation key ([`Message::key`], the `type` tag) with parameters ([`Message::params`], the other fields), so
//! the browser renders it in the reader's language with the same wording.

use crate::{Dir, HOUR, MINUTE};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    NoStop {
        pos: PosText,
        covered: f64,
        age_ms: i64,
    },
    RiskCap {
        pos: PosText,
        loss: f64,
        limit: f64,
    },
    AddLoser {
        pos: PosText,
        from: f64,
        to: f64,
        upl_before: f64,
    },
    LongHold {
        pos: PosText,
        age_ms: i64,
        limit_h: f64,
    },
    Crowded {
        pos: PosText,
        count: usize,
        limit: u32,
        others: Vec<String>,
    },
    OffList {
        pos: PosText,
    },
    AfterDailyLimit {
        pos: PosText,
    },
    WinRush {
        pos: PosText,
        after_ms: i64,
        size: f64,
        win_size: f64,
    },
    OpenRisk {
        total: f64,
        cap: f64,
        mult: f64,
    },
    DailyLimit {
        day_pnl: f64,
        limit: f64,
    },
    LossCap {
        trip: TripText,
        pnl: f64,
        limit: f64,
    },
    Liquidated {
        trip: TripText,
        pnl: Option<f64>,
    },
    /// From the streams: a liquidation fill, an account risk level, a price near liquidation.
    LiquidationFill {
        account: String,
        inst: String,
        side: String,
        qty: f64,
        px: f64,
    },
    RiskLevel {
        account: String,
        level: String,
    },
    NearLiquidation {
        account: String,
        inst: String,
        mark: f64,
        liq: f64,
    },
    /// Account equity at or below the floor set for the trial period.
    EquityFloor {
        account: String,
        equity: f64,
        floor: f64,
    },
    /// From a rule the user wrote (see docs/custom-rules.md).
    Custom {
        rule: String,
        text: String,
    },
    OrderUpdate {
        account: String,
        inst: String,
        side: String,
        status: String,
        qty: f64,
        px: f64,
        kind: String,
        reduce_only: bool,
        pnl: f64,
    },
}

/// The position as an alert shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PosText {
    pub account: String,
    pub inst: String,
    pub base: String,
    pub dir: Dir,
    pub qty: f64,
    pub entry: f64,
    pub upl: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TripText {
    pub account: String,
    pub inst: String,
    pub dir: Dir,
    pub held_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub rule: String,
    pub key: String,
    pub ts: i64,
    pub message: Message,
}

impl Message {
    /// The translation key: the message's `type` tag (`no_stop`, `risk_cap`, …).
    pub fn key(&self) -> String {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(m)) => m
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            _ => String::new(),
        }
    }

    /// The parameters: every field but `type`, as JSON.
    pub fn params(&self) -> serde_json::Value {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(mut m)) => {
                m.remove("type");
                serde_json::Value::Object(m)
            }
            _ => serde_json::Value::Null,
        }
    }

    /// The message from a key and parameters (the inverse of [`key`](Self::key) and [`params`](Self::params)).
    pub fn from_parts(key: &str, params: &serde_json::Value) -> Option<Message> {
        let mut m = params.as_object().cloned().unwrap_or_default();
        m.insert("type".into(), serde_json::Value::String(key.into()));
        serde_json::from_value(serde_json::Value::Object(m)).ok()
    }

    /// The account name the message shows.
    pub fn account(&self) -> Option<&str> {
        match self {
            Message::NoStop { pos, .. }
            | Message::RiskCap { pos, .. }
            | Message::AddLoser { pos, .. }
            | Message::LongHold { pos, .. }
            | Message::Crowded { pos, .. }
            | Message::OffList { pos }
            | Message::AfterDailyLimit { pos }
            | Message::WinRush { pos, .. } => Some(&pos.account),
            Message::LossCap { trip, .. } | Message::Liquidated { trip, .. } => Some(&trip.account),
            Message::LiquidationFill { account, .. }
            | Message::RiskLevel { account, .. }
            | Message::NearLiquidation { account, .. }
            | Message::EquityFloor { account, .. }
            | Message::OrderUpdate { account, .. } => Some(account),
            Message::OpenRisk { .. } | Message::DailyLimit { .. } | Message::Custom { .. } => None,
        }
    }

    /// Puts an account name in the message (a sink that knows the real label, after an engine masked it).
    pub fn set_account(&mut self, name: &str) {
        let slot = match self {
            Message::NoStop { pos, .. }
            | Message::RiskCap { pos, .. }
            | Message::AddLoser { pos, .. }
            | Message::LongHold { pos, .. }
            | Message::Crowded { pos, .. }
            | Message::OffList { pos }
            | Message::AfterDailyLimit { pos }
            | Message::WinRush { pos, .. } => &mut pos.account,
            Message::LossCap { trip, .. } | Message::Liquidated { trip, .. } => &mut trip.account,
            Message::LiquidationFill { account, .. }
            | Message::RiskLevel { account, .. }
            | Message::NearLiquidation { account, .. }
            | Message::EquityFloor { account, .. }
            | Message::OrderUpdate { account, .. } => account,
            Message::OpenRisk { .. } | Message::DailyLimit { .. } | Message::Custom { .. } => {
                return
            }
        };
        *slot = name.to_string();
    }
}

/// How serious a broken rule is (`rule.broken@1` severity): `breach`, `warn` or `info`.
pub fn severity(rule: &str) -> &'static str {
    match rule {
        // As the monitor has always mapped them (`daily_limit` is a warning).
        "liquidation" | "risk_cap" | "daily_loss" | "daily_stop" | "equity_floor" => "breach",
        "plan_prompt" | "note" => "info",
        _ => "warn",
    }
}

/// Rule names as the daily report shows them.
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
        ("equity_floor", true) => "账户权益跌破下限",
        ("equity_floor", false) => "equity below the floor",
        ("risk_level", true) => "保证金风险",
        ("risk_level", false) => "margin risk",
        ("custom", true) => "自定义规则",
        ("custom", false) => "custom rule",
        ("order", true) => "订单",
        ("order", false) => "orders",
        (r, _) => r,
    }
}

// ---------------------------------------------------------------- text

pub(crate) fn usd(v: f64) -> String {
    let sign = if v > 0.0 {
        "+"
    } else if v < 0.0 {
        "-"
    } else {
        ""
    };
    let a = v.abs();
    let s = if a >= 100.0 {
        format!("{a:.0}")
    } else {
        format!("{a:.2}")
    };
    // thousands separators on the integer part
    let (int, frac) = s
        .split_once('.')
        .map(|(i, f)| (i.to_string(), format!(".{f}")))
        .unwrap_or((s.clone(), String::new()));
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{sign}{grouped}{frac}")
}

fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    // keep about six significant digits
    if v.abs() >= 1000.0 {
        format!("{v:.1}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        s.to_string()
    }
}

fn dur(ms: i64, zh: bool) -> String {
    let h = ms as f64 / HOUR as f64;
    match (h >= 48.0, h >= 1.0, zh) {
        (true, _, true) => format!("{:.1} 天", h / 24.0),
        (true, _, false) => format!("{:.1} days", h / 24.0),
        (false, true, true) => format!("{h:.1} 小时"),
        (false, true, false) => format!("{h:.1} h"),
        (false, false, true) => format!("{} 分钟", ms / MINUTE),
        (false, false, false) => format!("{} min", ms / MINUTE),
    }
}

fn dir_text(d: Dir, zh: bool) -> &'static str {
    match (d, zh) {
        (Dir::Long, true) => "多",
        (Dir::Short, true) => "空",
        (Dir::Long, false) => "long",
        (Dir::Short, false) => "short",
    }
}

fn pos_text(p: &PosText, zh: bool) -> String {
    if zh {
        format!(
            "{} {} {} {} {} @ {}，浮盈 {}",
            p.account,
            p.inst,
            dir_text(p.dir, zh),
            num(p.qty),
            p.base,
            num(p.entry),
            usd(p.upl)
        )
    } else {
        format!(
            "{} {} {} {} {} @ {}, unrealized {}",
            p.account,
            p.inst,
            dir_text(p.dir, zh),
            num(p.qty),
            p.base,
            num(p.entry),
            usd(p.upl)
        )
    }
}

fn trip_text(t: &TripText, zh: bool) -> String {
    format!("{} {} {}", t.account, t.inst, dir_text(t.dir, zh))
}

/// The alert as one line of text.
pub fn render(m: &Message, lang: &str) -> String {
    let zh = lang == "zh";
    match m {
        Message::EquityFloor {
            account,
            equity,
            floor,
        } => {
            if zh {
                format!(
                    "🛑 {account} 权益 ${} 已到下限 ${}，暂停交易并复盘",
                    usd(*equity).trim_start_matches('+'),
                    usd(*floor).trim_start_matches('+')
                )
            } else {
                format!(
                    "🛑 {account} equity ${} is at the floor ${}: stop trading and review",
                    usd(*equity).trim_start_matches('+'),
                    usd(*floor).trim_start_matches('+')
                )
            }
        }
        Message::Custom { rule, text } => {
            if zh {
                format!("{rule}：{text}")
            } else {
                format!("{rule}: {text}")
            }
        }
        Message::NoStop {
            pos,
            covered,
            age_ms,
        } => {
            let what = match (*covered == 0.0, zh) {
                (true, true) => "没有止损单".to_string(),
                (true, false) => "No stop".to_string(),
                (false, true) => format!("止损只覆盖 {:.0}% 仓位", covered * 100.0),
                (false, false) => {
                    format!("Stops cover only {:.0}% of the position", covered * 100.0)
                }
            };
            if zh {
                format!(
                    "⚠️ {what}：{}（已开仓 {}）",
                    pos_text(pos, zh),
                    dur(*age_ms, zh)
                )
            } else {
                format!(
                    "⚠️ {what}: {} (open for {})",
                    pos_text(pos, zh),
                    dur(*age_ms, zh)
                )
            }
        }
        Message::RiskCap { pos, loss, limit } => {
            if zh {
                format!(
                    "⚠️ 止损处亏损 {}，超过单笔上限 {}：{}。减仓或把止损挪近",
                    usd(-loss),
                    usd(*limit).trim_start_matches('+'),
                    pos_text(pos, zh)
                )
            } else {
                format!("⚠️ Loss at the stop is {}, above the per-trade limit of {}: {}. Cut the size or move the stop closer", usd(-loss), usd(*limit).trim_start_matches('+'), pos_text(pos, zh))
            }
        }
        Message::AddLoser {
            pos,
            from,
            to,
            upl_before,
        } => {
            if zh {
                format!(
                    "⚠️ 浮亏时加仓：{} {} {} 从 {} 加到 {} {}，加仓前浮盈 {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh),
                    num(*from),
                    num(*to),
                    pos.base,
                    usd(*upl_before)
                )
            } else {
                format!(
                    "⚠️ Added to a loser: {} {} {} from {} to {} {}, unrealized before {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh),
                    num(*from),
                    num(*to),
                    pos.base,
                    usd(*upl_before)
                )
            }
        }
        Message::LongHold {
            pos,
            age_ms,
            limit_h,
        } => {
            if zh {
                format!(
                    "⏰ 持仓已满 {}（上限 {limit_h} 小时）：{}",
                    dur(*age_ms, zh),
                    pos_text(pos, zh)
                )
            } else {
                format!(
                    "⏰ Held for {} (limit {limit_h} h): {}",
                    dur(*age_ms, zh),
                    pos_text(pos, zh)
                )
            }
        }
        Message::Crowded {
            pos,
            count,
            limit,
            others,
        } => {
            if zh {
                format!(
                    "⚠️ 同方向已有 {count} 个{}单（上限 {limit}）：新开 {} {}。现有：{}",
                    dir_text(pos.dir, zh),
                    pos.account,
                    pos.inst,
                    others.join(", ")
                )
            } else {
                format!(
                    "⚠️ {count} {} positions open (limit {limit}): new {} {}. Already open: {}",
                    dir_text(pos.dir, zh),
                    pos.account,
                    pos.inst,
                    others.join(", ")
                )
            }
        }
        Message::OffList { pos } => {
            if zh {
                format!(
                    "ℹ️ 不在你的品种列表里：{} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            } else {
                format!(
                    "ℹ️ Not on your instrument list: {} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            }
        }
        Message::AfterDailyLimit { pos } => {
            if zh {
                format!(
                    "🛑 今天已到单日亏损上限，又开了新仓：{} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            } else {
                format!(
                    "🛑 Today's loss limit was reached and a new position opened: {} {} {}",
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            }
        }
        Message::WinRush {
            pos,
            after_ms,
            size,
            win_size,
        } => {
            let bigger = *size > win_size * 1.05;
            if zh {
                let extra = if bigger {
                    format!(
                        "，仓位 {} 比上一笔 {} 更大",
                        usd(*size).trim_start_matches('+'),
                        usd(*win_size).trim_start_matches('+')
                    )
                } else {
                    String::new()
                };
                format!(
                    "⚠️ 盈利平仓后 {} 就开新仓：{} {} {}{extra}",
                    dur(*after_ms, zh),
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            } else {
                let extra = if bigger {
                    format!(
                        ", size {} is bigger than the winner's {}",
                        usd(*size).trim_start_matches('+'),
                        usd(*win_size).trim_start_matches('+')
                    )
                } else {
                    String::new()
                };
                format!(
                    "⚠️ New position {} after a winning trade: {} {} {}{extra}",
                    dur(*after_ms, zh),
                    pos.account,
                    pos.inst,
                    dir_text(pos.dir, zh)
                )
            }
        }
        Message::OpenRisk { total, cap, mult } => {
            if zh {
                format!(
                    "⚠️ 所有止损合计风险 {}，超过 {}（{mult} 倍单笔上限）",
                    usd(*total).trim_start_matches('+'),
                    usd(*cap).trim_start_matches('+')
                )
            } else {
                format!(
                    "⚠️ All stops together risk {}, above {} ({mult}× the per-trade limit)",
                    usd(*total).trim_start_matches('+'),
                    usd(*cap).trim_start_matches('+')
                )
            }
        }
        Message::DailyLimit { day_pnl, limit } => {
            if zh {
                format!(
                    "🛑 今日已实现 {}，到了单日亏损上限 {}：今天停手",
                    usd(*day_pnl),
                    usd(*limit).trim_start_matches('+')
                )
            } else {
                format!(
                    "🛑 Realized today: {}, at the daily loss limit of {}. Stop for today",
                    usd(*day_pnl),
                    usd(*limit).trim_start_matches('+')
                )
            }
        }
        Message::LossCap { trip, pnl, limit } => {
            if zh {
                format!(
                    "⚠️ 单笔亏损 {} 超过上限 {}：{}，持仓 {}",
                    usd(*pnl),
                    usd(*limit).trim_start_matches('+'),
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            } else {
                format!(
                    "⚠️ Loss of {} is above the per-trade limit of {}: {}, held {}",
                    usd(*pnl),
                    usd(*limit).trim_start_matches('+'),
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            }
        }
        Message::Liquidated { trip, pnl } => {
            let r = pnl.map(usd).unwrap_or_else(|| "?".into());
            if zh {
                format!(
                    "💥 被强平：{}，结果 {r}，持仓 {}",
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            } else {
                format!(
                    "💥 Liquidated: {}, result {r}, held {}",
                    trip_text(trip, zh),
                    dur(trip.held_ms, zh)
                )
            }
        }
        Message::LiquidationFill {
            account,
            inst,
            side,
            qty,
            px,
        } => {
            if zh {
                format!(
                    "💥 强平成交：{account} {inst} {} {} @ {}",
                    if side == "buy" { "买" } else { "卖" },
                    num(*qty),
                    num(*px)
                )
            } else {
                format!(
                    "💥 Liquidation fill: {account} {inst} {side} {} @ {}",
                    num(*qty),
                    num(*px)
                )
            }
        }
        Message::RiskLevel { account, level } => {
            let zh_level = match level.as_str() {
                "MARGIN_CALL" => "追加保证金",
                "SUPPLY_MARGIN" => "保证金不足",
                "REDUCE_ONLY" => "只能减仓",
                _ => "强平中",
            };
            if zh {
                format!("🚨 {account} 账户风险等级：{zh_level}")
            } else {
                format!("🚨 {account} account risk level: {level}")
            }
        }
        Message::NearLiquidation {
            account,
            inst,
            mark,
            liq,
        } => {
            if zh {
                format!(
                    "🚨 接近强平：{account} {inst}，标记价 {}，强平价 {}",
                    num(*mark),
                    num(*liq)
                )
            } else {
                format!(
                    "🚨 Near liquidation: {account} {inst}, mark {}, liquidation price {}",
                    num(*mark),
                    num(*liq)
                )
            }
        }
        Message::OrderUpdate {
            account,
            inst,
            side,
            status,
            qty,
            px,
            kind,
            reduce_only,
            pnl,
        } => {
            let st = match (status.as_str(), zh) {
                ("new", true) => "挂单",
                ("filled", true) => "成交",
                ("canceled", true) => "撤单",
                ("new", false) => "New order",
                ("filled", false) => "Filled",
                ("canceled", false) => "Cancelled",
                (s, _) => s,
            };
            let side = match (side.as_str(), zh) {
                ("buy", true) => "买",
                ("sell", true) => "卖",
                (s, _) => s,
            };
            let reduce = match (*reduce_only, zh) {
                (true, true) => "（只减仓）",
                (true, false) => " (reduce only)",
                _ => "",
            };
            let result = if status == "filled" && *pnl != 0.0 {
                if zh {
                    format!("，盈亏 {}", usd(*pnl))
                } else {
                    format!(", result {}", usd(*pnl))
                }
            } else {
                String::new()
            };
            format!(
                "{st}{}{account} {inst} {side} {} @ {} {kind}{reduce}{result}",
                if zh { "：" } else { ": " },
                num(*qty),
                num(*px)
            )
        }
    }
}

#[cfg(test)]
mod rule_name_tests {
    use super::rule_name;

    #[test]
    fn every_rule_the_monitor_raises_has_a_name() {
        for id in [
            "equity_floor",
            "risk_level",
            "custom",
            "no_stop",
            "daily_limit",
        ] {
            assert_ne!(rule_name(id, true), id);
            assert_ne!(rule_name(id, false), id);
        }
        assert_eq!(rule_name("equity_floor", false), "equity below the floor");
    }
}
