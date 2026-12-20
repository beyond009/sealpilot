//! The printable yearly review: one self-contained HTML page (inline styles and SVG charts, no script, no
//! outside resource), laid out for A4 so the browser's "Save as PDF" gives a clean document.
//!
//! Built only from figures the app already computes (`sealpilot_core::stats::dashboard` over the year's
//! trades) and, when the journal plugins are on, the owner's notes.

use std::collections::HashMap;
use std::fmt::Write as _;

use sealpilot_core::history::dir_name;
use sealpilot_core::query::local_time;
use sealpilot_core::stats::{dashboard, year_month, Dashboard};
use sealpilot_core::{RuleSettings, Trip};
use sealpilot_kernel::NoteRecord;

use crate::tax::Summary;

pub struct Input<'a> {
    pub year: i64,
    pub tz: i32,
    pub lang: &'a str,
    pub generated_ms: i64,
    /// "All accounts" or the account's label.
    pub scope: String,
    /// Trips that closed in the year: (account, trip).
    pub trips: &'a [(i64, Trip)],
    pub rules: &'a RuleSettings,
    /// The owner's notes, or `None` while `journal.notes` is off.
    pub notes: Option<&'a [NoteRecord]>,
    /// How many position plans were written in the year, or `None` while `journal.plans` is off.
    pub plans: Option<usize>,
    pub tax: &'a Summary,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `$1,234.56`, `-$12.30`.
pub fn money(x: f64) -> String {
    let neg = x < -0.005;
    let cents = (x.abs() * 100.0).round() as i64;
    let (whole, frac) = (cents / 100, cents % 100);
    let digits = whole.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}${grouped}.{frac:02}", if neg { "-" } else { "" })
}

fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn tone(x: f64) -> &'static str {
    if x > 0.005 {
        "pos"
    } else if x < -0.005 {
        "neg"
    } else {
        ""
    }
}

struct T {
    zh: bool,
}

impl T {
    fn s(&self, en: &'static str, zh: &'static str) -> &'static str {
        if self.zh {
            zh
        } else {
            en
        }
    }
}

fn rule_name(id: &str, zh: bool) -> String {
    let (en, z) = match id {
        "loss_cap" => ("Loss over the cap", "亏损超过上限"),
        "long_hold" => ("Held too long", "持仓过久"),
        "add_loser" => ("Added to a loser", "亏损加仓"),
        "daily_limit" => (
            "Traded past the daily loss limit",
            "超过当日亏损上限后继续交易",
        ),
        "win_rush" => ("Bigger size right after a win", "盈利后立即加大仓位"),
        "crowded" => ("Too many in one direction", "同方向持仓过多"),
        "liquidation" => ("Liquidated", "被强平"),
        "off_list" => ("Off the watch list", "不在关注列表"),
        other => return other.replace('_', " "),
    };
    if zh { z } else { en }.to_string()
}

/// A line chart of cumulative net by close time.
fn equity_svg(d: &Dashboard) -> String {
    let (w, h, pad) = (720.0f64, 220.0f64, 36.0f64);
    if d.equity.len() < 2 {
        return String::new();
    }
    let t0 = d.equity.first().map(|p| p.0).unwrap_or(0) as f64;
    let t1 = d.equity.last().map(|p| p.0).unwrap_or(1) as f64;
    let lo = d.equity.iter().map(|p| p.1).fold(0.0f64, f64::min);
    let hi = d.equity.iter().map(|p| p.1).fold(0.0f64, f64::max);
    let span = (hi - lo).max(1.0);
    let x = |t: f64| pad + (t - t0) / (t1 - t0).max(1.0) * (w - pad * 2.0);
    let y = |v: f64| h - pad - (v - lo) / span * (h - pad * 2.0);
    let mut path = String::new();
    for (i, (t, v)) in d.equity.iter().enumerate() {
        let _ = write!(
            path,
            "{}{:.1},{:.1}",
            if i == 0 { "M" } else { " L" },
            x(*t as f64),
            y(*v)
        );
    }
    let last = d.equity.last().map(|p| p.1).unwrap_or(0.0);
    let color = if last >= 0.0 { "#3f7d5c" } else { "#a5524a" };
    format!(
        r##"<svg class="chart" viewBox="0 0 {w} {h}" role="img"><line x1="{pad}" x2="{x2}" y1="{y0:.1}" y2="{y0:.1}" class="zero"/><text x="4" y="{yh:.1}" class="ax">{hi_s}</text><text x="4" y="{yl:.1}" class="ax">{lo_s}</text><path d="{path}" fill="none" stroke="{color}" stroke-width="2" stroke-linejoin="round"/></svg>"##,
        x2 = w - pad,
        y0 = y(0.0),
        yh = y(hi) + 4.0,
        yl = y(lo) + 4.0,
        hi_s = esc(&money(hi)),
        lo_s = esc(&money(lo)),
    )
}

/// Bars of net P&L for the twelve months of the year.
fn monthly_svg(d: &Dashboard, year: i64, zh: bool) -> String {
    let by: HashMap<&str, f64> = d
        .monthly
        .iter()
        .map(|g| (g.key.as_str(), g.s.net))
        .collect();
    let vals: Vec<f64> = (1..=12)
        .map(|m| *by.get(format!("{year}-{m:02}").as_str()).unwrap_or(&0.0))
        .collect();
    let (w, h, pad) = (720.0f64, 200.0f64, 28.0f64);
    let max = vals.iter().map(|v| v.abs()).fold(1.0f64, f64::max);
    let has_neg = vals.iter().any(|v| *v < 0.0);
    let zero = if has_neg { h / 2.0 } else { h - pad };
    let scale = if has_neg {
        (h / 2.0 - pad) / max
    } else {
        (h - pad * 2.0) / max
    };
    let bw = (w - pad * 2.0) / 12.0;
    let mut out = format!(r#"<svg class="chart" viewBox="0 0 {w} {h}" role="img">"#);
    let _ = write!(
        out,
        r#"<line x1="{pad}" x2="{}" y1="{zero:.1}" y2="{zero:.1}" class="zero"/>"#,
        w - pad
    );
    for (i, v) in vals.iter().enumerate() {
        let x = pad + bw * i as f64 + bw * 0.18;
        let bh = v.abs() * scale;
        let y = if *v >= 0.0 { zero - bh } else { zero };
        let cls = if *v >= 0.0 { "bar pos" } else { "bar neg" };
        let _ = write!(
            out,
            r#"<rect x="{x:.1}" y="{y:.1}" width="{:.1}" height="{bh:.1}" class="{cls}" rx="2"/>"#,
            bw * 0.64
        );
        let label = if zh {
            format!("{}月", i + 1)
        } else {
            ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"][i].to_string()
        };
        let _ = write!(
            out,
            r#"<text x="{:.1}" y="{:.1}" class="ax mid">{label}</text>"#,
            x + bw * 0.32,
            h - 6.0
        );
    }
    out.push_str("</svg>");
    out
}

fn hold(ms: i64, zh: bool) -> String {
    let h = ms as f64 / 3_600_000.0;
    if h < 1.0 {
        format!("{:.0}{}", h * 60.0, if zh { " 分钟" } else { " min" })
    } else if h < 48.0 {
        format!("{h:.1}{}", if zh { " 小时" } else { " h" })
    } else {
        format!("{:.1}{}", h / 24.0, if zh { " 天" } else { " d" })
    }
}

const CSS: &str = r#"
:root { --text:#23262b; --muted:#6b7078; --line:#e3e5e8; --soft:#f5f6f7; --pos:#3f7d5c; --neg:#a5524a; --accent:#4a6a8a; }
* { box-sizing: border-box; }
body { margin: 0; background: #eceef0; color: var(--text); font: 14px/1.5 "Archivo", "Helvetica Neue", Arial, "PingFang SC", "Microsoft YaHei", sans-serif; }
.page { max-width: 820px; margin: 24px auto; background: #fff; padding: 40px 48px; border-radius: 10px; box-shadow: 0 1px 3px rgba(0,0,0,.08); }
.bar-top { max-width: 820px; margin: 16px auto 0; padding: 0 16px; color: var(--muted); font-size: 13px; }
h1 { font-size: 26px; margin: 0 0 4px; letter-spacing: -.01em; }
h2 { font-size: 16px; margin: 28px 0 10px; padding-bottom: 6px; border-bottom: 1px solid var(--line); }
.sub { color: var(--muted); margin: 0; }
.kpis { display: grid; grid-template-columns: repeat(4, 1fr); gap: 10px; margin-top: 18px; }
.kpi { background: var(--soft); border-radius: 8px; padding: 10px 12px; }
.kpi b { display: block; font-size: 18px; font-variant-numeric: tabular-nums; }
.kpi span { color: var(--muted); font-size: 12px; }
.pos { color: var(--pos); } .neg { color: var(--neg); }
table { width: 100%; border-collapse: collapse; font-variant-numeric: tabular-nums; }
th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--line); font-size: 13px; }
th { color: var(--muted); font-weight: 600; font-size: 12px; }
td.n, th.n { text-align: right; }
.chart { width: 100%; height: auto; display: block; }
.chart .zero { stroke: var(--line); stroke-width: 1; }
.chart .ax { fill: var(--muted); font-size: 11px; }
.chart .mid { text-anchor: middle; }
.chart .bar.pos { fill: #7fa792; } .chart .bar.neg { fill: #c48d86; }
.two { display: grid; grid-template-columns: 1fr 1fr; gap: 24px; }
.note { color: var(--muted); font-size: 12px; }
blockquote { margin: 8px 0; padding: 6px 12px; border-left: 3px solid var(--line); color: #3c4047; }
.empty { color: var(--muted); }
.legal { margin-top: 28px; padding: 12px 14px; background: var(--soft); border-radius: 8px; font-size: 12px; color: var(--muted); }
section { break-inside: avoid; }
@page { size: A4; margin: 14mm; }
@media print {
  body { background: #fff; }
  .page { margin: 0; padding: 0; box-shadow: none; max-width: none; }
  .bar-top { display: none; }
  h2 { break-after: avoid; }
}
@media (max-width: 640px) {
  .page { padding: 22px 18px; margin: 0; border-radius: 0; }
  .kpis { grid-template-columns: repeat(2, 1fr); }
  .two { grid-template-columns: 1fr; }
}
"#;

/// The whole page.
pub fn render(i: &Input) -> String {
    let zh = i.lang == "zh";
    let t = T { zh };
    let pairs: Vec<(i64, &Trip)> = i.trips.iter().map(|(a, t)| (*a, t)).collect();
    let d = dashboard(&pairs, i.rules, i.tz, 5);
    let s = &d.summary;
    let mut h = String::with_capacity(32 << 10);
    let title = if zh {
        format!("{} 年度交易回顾", i.year)
    } else {
        format!("{} trading review", i.year)
    };
    let _ = write!(
        h,
        r#"<!DOCTYPE html><html lang="{lang}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title}</title><style>{CSS}</style></head><body><p class="bar-top">{hint}</p><main class="page">"#,
        lang = if zh { "zh-CN" } else { "en" },
        title = esc(&title),
        hint = t.s(
            "To keep it as a PDF, use your browser's Print (Ctrl/⌘ P) and choose “Save as PDF”.",
            "要保存为 PDF：使用浏览器的打印（Ctrl/⌘ P），选择“另存为 PDF”。"
        ),
    );
    let _ = write!(
        h,
        r#"<h1>{}</h1><p class="sub">{} · {} · {}</p>"#,
        esc(&title),
        esc(&i.scope),
        if zh {
            format!("{} 笔已平仓交易", s.n)
        } else {
            format!("{} closed trades", s.n)
        },
        esc(&format!(
            "{} {}",
            t.s("generated", "生成于"),
            local_time(i.generated_ms, i.tz)
        )),
    );
    if s.n == 0 {
        let _ = write!(
            h,
            r#"<p class="empty">{}</p>"#,
            t.s("No trade closed in this year.", "这一年没有已平仓的交易。")
        );
    }
    // Key figures.
    let kpi = |h: &mut String, label: &str, value: String, cls: &str| {
        let _ = write!(
            h,
            r#"<div class="kpi"><b class="{cls}">{}</b><span>{}</span></div>"#,
            esc(&value),
            esc(label)
        );
    };
    h.push_str(r#"<div class="kpis">"#);
    kpi(
        &mut h,
        t.s("Net after costs", "扣除成本后净盈亏"),
        money(s.net),
        tone(s.net),
    );
    kpi(&mut h, t.s("Win rate", "胜率"), pct(s.win_rate), "");
    kpi(
        &mut h,
        t.s("Profit factor", "盈亏比（总盈利/总亏损）"),
        s.profit_factor
            .map(|p| format!("{p:.2}"))
            .unwrap_or_else(|| "—".into()),
        "",
    );
    kpi(
        &mut h,
        t.s("Largest drawdown", "最大回撤"),
        money(-d.max_drawdown),
        tone(-d.max_drawdown),
    );
    kpi(
        &mut h,
        t.s("Realised P&L", "已实现盈亏"),
        money(s.gross),
        tone(s.gross),
    );
    kpi(&mut h, t.s("Fees", "手续费"), money(s.fee), tone(s.fee));
    kpi(
        &mut h,
        t.s("Funding", "资金费"),
        money(s.funding),
        tone(s.funding),
    );
    kpi(
        &mut h,
        t.s("Per trade", "每笔期望"),
        money(s.expectancy),
        tone(s.expectancy),
    );
    h.push_str("</div>");

    if s.n > 0 {
        let _ = write!(
            h,
            "<section><h2>{}</h2>{}</section>",
            t.s("Equity curve", "权益曲线"),
            equity_svg(&d)
        );
        let _ = write!(
            h,
            "<section><h2>{}</h2>{}",
            esc(t.s("Monthly P&L", "月度盈亏")),
            monthly_svg(&d, i.year, zh)
        );
        // Best and worst month.
        let best = d.monthly.iter().max_by(|a, b| a.s.net.total_cmp(&b.s.net));
        let worst = d.monthly.iter().min_by(|a, b| a.s.net.total_cmp(&b.s.net));
        if let (Some(b), Some(w)) = (best, worst) {
            let _ = write!(
                h,
                r#"<p class="note">{} {} ({}) · {} {} ({})</p>"#,
                t.s("Best month", "最好的月份"),
                esc(&b.key),
                esc(&money(b.s.net)),
                t.s("worst", "最差"),
                esc(&w.key),
                esc(&money(w.s.net)),
            );
        }
        h.push_str("</section>");

        // What broken rules cost.
        let _ = write!(
            h,
            "<section><h2>{}</h2>",
            t.s("What broken rules cost", "违反规则的代价")
        );
        let costs: Vec<_> = d.rules.iter().filter(|r| r.n > 0).collect();
        if costs.is_empty() {
            let _ = write!(
                h,
                r#"<p class="empty">{}</p>"#,
                t.s(
                    "No trade broke a rule that can be judged from history.",
                    "没有可从历史判断的违规交易。"
                )
            );
        } else {
            let _ = write!(
                h,
                r#"<table><tr><th>{}</th><th class="n">{}</th><th class="n">{}</th></tr>"#,
                t.s("Rule", "规则"),
                t.s("Trades", "笔数"),
                t.s("Net of those trades", "这些交易的净盈亏")
            );
            for r in &costs {
                let _ = write!(
                    h,
                    r#"<tr><td>{}</td><td class="n">{}</td><td class="n {}">{}</td></tr>"#,
                    esc(&rule_name(r.rule, zh)),
                    r.n,
                    tone(r.net),
                    esc(&money(r.net))
                );
            }
            h.push_str("</table>");
            let _ = write!(
                h,
                r#"<p class="note">{} {} ({} {}) · {} {} ({} {})</p>"#,
                t.s("Clean trades", "守规则的交易"),
                esc(&money(d.clean.net)),
                d.clean.n,
                t.s("trades", "笔"),
                t.s("trades that broke a rule", "违规的交易"),
                esc(&money(d.broken.net)),
                d.broken.n,
                t.s("trades", "笔"),
            );
        }
        h.push_str("</section>");

        // Best and worst trades.
        let mut sorted: Vec<&(i64, Trip)> = i.trips.iter().collect();
        sorted.sort_by(|a, b| b.1.net.total_cmp(&a.1.net));
        let table = |h: &mut String, title: &str, rows: &[&(i64, Trip)]| {
            let _ = write!(
                h,
                r#"<div><h2>{}</h2><table><tr><th>{}</th><th>{}</th><th class="n">{}</th><th class="n">{}</th></tr>"#,
                esc(title),
                t.s("Closed", "平仓"),
                t.s("Trade", "交易"),
                t.s("Held", "持仓"),
                t.s("Net", "净盈亏")
            );
            for (_, tr) in rows {
                let dir = if zh {
                    if dir_name(tr.dir) == "long" {
                        "多"
                    } else {
                        "空"
                    }
                } else {
                    dir_name(tr.dir)
                };
                let _ = write!(
                    h,
                    r#"<tr><td>{}</td><td>{} {}</td><td class="n">{}</td><td class="n {}">{}</td></tr>"#,
                    esc(&local_time(tr.closed_ms, i.tz)[..10]),
                    esc(&tr.base),
                    dir,
                    esc(&hold(tr.hold_ms(), zh)),
                    tone(tr.net),
                    esc(&money(tr.net))
                );
            }
            h.push_str("</table></div>");
        };
        h.push_str(r#"<section class="two">"#);
        let best: Vec<_> = sorted
            .iter()
            .copied()
            .filter(|x| x.1.net > 0.0)
            .take(5)
            .collect();
        let worst: Vec<_> = sorted
            .iter()
            .rev()
            .copied()
            .filter(|x| x.1.net < 0.0)
            .take(5)
            .collect();
        table(&mut h, t.s("Best trades", "最好的交易"), &best);
        table(&mut h, t.s("Worst trades", "最差的交易"), &worst);
        h.push_str("</section>");

        // By coin (the tax summary's lines).
        let _ = write!(
            h,
            r#"<section><h2>{}</h2><table><tr><th>{}</th><th class="n">{}</th><th class="n">{}</th><th class="n">{}</th><th class="n">{}</th><th class="n">{}</th></tr>"#,
            t.s("By coin", "按币种"),
            t.s("Coin", "币种"),
            t.s("Trades", "笔数"),
            t.s("Realised", "已实现"),
            t.s("Fees", "手续费"),
            t.s("Funding", "资金费"),
            t.s("Net", "净盈亏"),
        );
        for l in i.tax.assets.iter().take(15) {
            let _ = write!(
                h,
                r#"<tr><td>{}</td><td class="n">{}</td><td class="n">{}</td><td class="n">{}</td><td class="n">{}</td><td class="n {}">{}</td></tr>"#,
                esc(&l.asset),
                l.trades,
                esc(&money(l.realised)),
                esc(&money(l.fees)),
                esc(&money(l.funding)),
                tone(l.net),
                esc(&money(l.net))
            );
        }
        if i.tax.assets.len() > 15 {
            let _ = write!(
                h,
                r#"<tr><td colspan="6" class="note">{} {}</td></tr>"#,
                i.tax.assets.len() - 15,
                t.s(
                    "more coins in the yearly summary export",
                    "个币种见年度汇总导出"
                )
            );
        }
        h.push_str("</table></section>");
    }

    // Journal highlights.
    if i.notes.is_some() || i.plans.is_some() {
        let _ = write!(
            h,
            "<section><h2>{}</h2>",
            t.s("Journal highlights", "日志要点")
        );
        if let Some(notes) = i.notes {
            let keys: HashMap<(i64, &str), &Trip> = i
                .trips
                .iter()
                .map(|(a, t)| ((*a, t.key.as_str()), t))
                .collect();
            let year_notes: Vec<(&NoteRecord, &Trip)> = notes
                .iter()
                .filter_map(|n| keys.get(&(n.account, n.key.as_str())).map(|t| (n, *t)))
                .collect();
            let written = year_notes
                .iter()
                .filter(|(n, _)| !n.text.trim().is_empty())
                .count();
            let marked: Vec<bool> = year_notes.iter().filter_map(|(n, _)| n.plan).collect();
            let followed = marked.iter().filter(|p| **p).count();
            let _ = write!(
                h,
                "<p>{}</p>",
                esc(&if zh {
                    format!(
                        "{} 笔交易写了笔记；{} 笔标记了是否按计划，其中 {} 笔按计划。",
                        written,
                        marked.len(),
                        followed
                    )
                } else {
                    format!("{written} trades have a note; {} were marked for the plan, {followed} as followed.", marked.len())
                })
            );
            if !marked.is_empty() {
                let net_of = |want: bool| -> (usize, f64) {
                    let v: Vec<f64> = year_notes
                        .iter()
                        .filter(|(n, _)| n.plan == Some(want))
                        .map(|(_, t)| t.net)
                        .collect();
                    (v.len(), v.iter().sum())
                };
                let (ny, sy) = net_of(true);
                let (nn, sn) = net_of(false);
                let _ = write!(
                    h,
                    r#"<p class="note">{} {} ({}) · {} {} ({})</p>"#,
                    t.s("Followed the plan:", "按计划："),
                    esc(&money(sy)),
                    ny,
                    t.s("off plan:", "未按计划："),
                    esc(&money(sn)),
                    nn
                );
            }
            // Tags by use, with what their trades made.
            let mut tags: HashMap<&str, (usize, f64)> = HashMap::new();
            for (n, tr) in &year_notes {
                for tg in &n.tags {
                    let e = tags.entry(tg.as_str()).or_default();
                    e.0 += 1;
                    e.1 += tr.net;
                }
            }
            if !tags.is_empty() {
                let mut tv: Vec<_> = tags.into_iter().collect();
                tv.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
                let _ = write!(
                    h,
                    r#"<table><tr><th>{}</th><th class="n">{}</th><th class="n">{}</th></tr>"#,
                    t.s("Tag", "标签"),
                    t.s("Trades", "笔数"),
                    t.s("Net", "净盈亏")
                );
                for (tg, (n, net)) in tv.iter().take(8) {
                    let _ = write!(
                        h,
                        r#"<tr><td>#{}</td><td class="n">{n}</td><td class="n {}">{}</td></tr>"#,
                        esc(tg),
                        tone(*net),
                        esc(&money(*net))
                    );
                }
                h.push_str("</table>");
            }
            // Notes on the best and the worst trade.
            let mut with_text: Vec<&(&NoteRecord, &Trip)> = year_notes
                .iter()
                .filter(|(n, _)| !n.text.trim().is_empty())
                .collect();
            with_text.sort_by(|a, b| b.1.net.total_cmp(&a.1.net));
            let mut quoted = Vec::new();
            if let Some(f) = with_text.first() {
                quoted.push(*f);
            }
            if with_text.len() > 1 {
                if let Some(l) = with_text.last() {
                    quoted.push(*l);
                }
            }
            for (n, tr) in quoted {
                let text: String = n.text.trim().chars().take(280).collect();
                let _ = write!(
                    h,
                    r#"<blockquote>{}<br><span class="note">{} {} · {}</span></blockquote>"#,
                    esc(&text).replace('\n', "<br>"),
                    esc(&tr.base),
                    esc(&local_time(tr.closed_ms, i.tz)[..10]),
                    esc(&money(tr.net))
                );
            }
        }
        if let Some(p) = i.plans {
            let _ = write!(
                h,
                r#"<p class="note">{}</p>"#,
                esc(&if zh {
                    format!("这一年写了 {p} 个持仓计划。")
                } else {
                    format!("{p} position plans were written this year.")
                })
            );
        }
        h.push_str("</section>");
    }

    let _ = write!(
        h,
        r#"<p class="legal">{}</p></main></body></html>"#,
        t.s(
            "Generated on your own SealPilot server; nothing in this page left it. Figures are round trips netted as the app computes them (realized P&L, fees and funding inside each trade), dated by close in your time zone. This is a record of your trading, not tax advice: check the rules where you are taxed with a professional.",
            "由你自己的 SealPilot 服务器生成，页面中的任何内容都没有离开服务器。数字按应用计算的往返交易净额（每笔交易内的已实现盈亏、手续费和资金费），按你所在时区的平仓日期归属。这是你的交易记录，不构成税务建议：请向专业人士确认你所在地的税务规定。"
        )
    );
    h
}

/// The year of a time in the owner's zone.
pub fn year_of(ms: i64, tz: i32) -> i64 {
    year_month(ms, tz).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_format() {
        assert_eq!(money(1234.5), "$1,234.50");
        assert_eq!(money(-12.304), "-$12.30");
        assert_eq!(money(0.001), "$0.00");
        assert_eq!(money(1_000_000.0), "$1,000,000.00");
    }
}
