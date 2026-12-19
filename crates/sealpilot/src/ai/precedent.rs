//! "前车之鉴" (precedent): when a new position opens, the past trades opened in the most similar
//! situation, and how they went.
//!
//! The situation of an opening is a few facts SealPilot can know at that moment: asset and
//! direction, minutes since the last winning close, the day's closed result so far, positions
//! already open in the same direction, size against the usual size, and the hour. Every past trade
//! gets the same facts, and the closest ones are counted. When they went clearly worse than the
//! user's trades usually do, a short note goes out, quoting the user's own notes on them. The
//! figures are SealPilot's; the model, when connected, adds at most one sentence.

use super::tools::{round, Data};
use super::{ready, Feature, Run};
use crate::api::load_rules;
use crate::auth::Authed;
use crate::{now_ms, ApiError, AppState};
use axum::extract::State;
use axum::Json;
use sealpilot_core::history::{dir_name, local_day};
use sealpilot_core::live::LiveTrip;
use sealpilot_core::{Dir, RuleSettings, Trip};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;

const MIN: i64 = 60_000;
/// Fewer similar trades than this say nothing.
pub const MIN_SIMILAR: usize = 8;
/// How many of the closest trades are counted.
const TOP: usize = 30;
/// Out of 11 (see `score`).
const MIN_SCORE: u32 = 7;
/// Notes pushed per hour at most.
const HOURLY: i64 = 6;
/// A position seen later than this after it opened (a restart, a new account) gets no note.
pub const FRESH_MS: i64 = 15 * MIN;

/// What is known about an opening at the moment it happens.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Moment {
    pub base: String,
    pub dir: &'static str,
    /// Minutes since the last winning close (None: no win before).
    pub since_win_min: Option<i64>,
    /// Closed result of the local day before this opening.
    pub day_so_far: f64,
    /// Other positions open in the same direction.
    pub same_dir_open: usize,
    /// Size against the median size of past trades.
    pub size_ratio: f64,
    /// Local hour, 0–23.
    pub hour: i64,
}

impl Moment {
    fn after_win(&self) -> u8 {
        match self.since_win_min {
            Some(m) if m < 15 => 0,
            Some(m) if m < 60 => 1,
            _ => 2,
        }
    }
    fn day(&self, limit: f64) -> u8 {
        if self.day_so_far >= 0.0 {
            0
        } else if -self.day_so_far < limit * 0.5 {
            1
        } else {
            2
        }
    }
    fn crowd(&self) -> usize {
        self.same_dir_open.min(2)
    }
    fn size(&self) -> u8 {
        if self.size_ratio < 0.67 {
            0
        } else if self.size_ratio <= 1.5 {
            1
        } else {
            2
        }
    }
}

/// How alike two openings are, 0–11: asset 3, direction 1, time since a win 2, the day so far 2,
/// same-direction positions 1, size 1, hour within 2 h 1.
pub fn score(a: &Moment, b: &Moment, limit: f64) -> u32 {
    let mut s = 0;
    if a.base == b.base {
        s += 3;
    }
    if a.dir == b.dir {
        s += 1;
    }
    if a.after_win() == b.after_win() {
        s += 2;
    }
    if a.day(limit) == b.day(limit) {
        s += 2;
    }
    if a.crowd() == b.crowd() {
        s += 1;
    }
    if a.size() == b.size() {
        s += 1;
    }
    let dh = (a.hour - b.hour).rem_euclid(24);
    if dh.min(24 - dh) <= 2 {
        s += 1;
    }
    s
}

fn hour_of(ms: i64, tz: i32) -> i64 {
    (ms + tz as i64 * MIN).div_euclid(3_600_000).rem_euclid(24)
}

/// Facts about the closed history, to place any opening in it.
pub struct History<'a> {
    data: &'a Data,
    /// (closed_ms, net), by close time.
    closes: Vec<(i64, f64)>,
    /// Close times of winning trades, sorted.
    wins: Vec<i64>,
    median_size: f64,
    /// Each past trade's own moment, in the order of `data.trips`.
    pub moments: Vec<Moment>,
}

impl<'a> History<'a> {
    pub fn new(data: &'a Data) -> History<'a> {
        let mut closes: Vec<(i64, f64)> = data
            .trips
            .iter()
            .map(|(_, t)| (t.closed_ms, t.net))
            .collect();
        closes.sort_by_key(|c| c.0);
        let wins: Vec<i64> = closes.iter().filter(|c| c.1 > 0.0).map(|c| c.0).collect();
        let mut sizes: Vec<f64> = data
            .trips
            .iter()
            .map(|(_, t)| t.notional)
            .filter(|n| *n > 0.0)
            .collect();
        sizes.sort_by(f64::total_cmp);
        let median_size = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
        let mut h = History {
            data,
            closes,
            wins,
            median_size,
            moments: Vec::new(),
        };
        let trips: Vec<&Trip> = data.trips.iter().map(|(_, t)| t).collect();
        h.moments = trips
            .iter()
            .map(|t| {
                let open = trips
                    .iter()
                    .filter(|o| {
                        !std::ptr::eq(**o, *t)
                            && o.dir == t.dir
                            && o.opened_ms <= t.opened_ms
                            && o.closed_ms > t.opened_ms
                    })
                    .count();
                h.moment(&t.base, t.dir, t.opened_ms, open, t.notional)
            })
            .collect();
        h
    }

    /// The moment of an opening at `opened_ms`, from trades closed before it.
    pub fn moment(&self, base: &str, dir: Dir, opened_ms: i64, open: usize, size: f64) -> Moment {
        let tz = self.data.tz;
        let i = self.wins.partition_point(|c| *c <= opened_ms);
        let since_win_min = i.checked_sub(1).map(|k| (opened_ms - self.wins[k]) / MIN);
        let day = local_day(opened_ms, tz);
        let end = self.closes.partition_point(|c| c.0 <= opened_ms);
        let day_so_far = self.closes[..end]
            .iter()
            .rev()
            .take_while(|c| local_day(c.0, tz) == day)
            .map(|c| c.1)
            .sum();
        Moment {
            base: base.to_uppercase(),
            dir: dir_name(dir),
            since_win_min,
            day_so_far,
            same_dir_open: open,
            size_ratio: if self.median_size > 0.0 {
                size / self.median_size
            } else {
                1.0
            },
            hour: hour_of(opened_ms, tz),
        }
    }
}

/// What the history says about one opening.
#[derive(Debug, Serialize)]
pub struct Precedent {
    pub account_id: i64,
    pub base: String,
    pub dir: &'static str,
    pub opened_ms: i64,
    pub moment: Moment,
    pub similar: usize,
    pub wins: usize,
    pub win_rate: f64,
    pub net: f64,
    pub avg: f64,
    /// The same figures over all past trades, to compare with.
    pub base_win_rate: f64,
    pub base_avg: f64,
    /// Conditions of this opening worth naming (time since a win, a losing day, positions already open, size).
    pub conditions: Vec<Value>,
    /// The closest few, newest first.
    pub examples: Vec<Value>,
    /// The newest note the user wrote on one of them.
    pub quote: Option<String>,
    /// The user's tag most often on them (at least 3 times).
    pub top_tag: Option<(String, usize)>,
    /// The similar trades went clearly worse than usual: worth a note.
    pub bad: bool,
}

pub fn judge(
    h: &History,
    account_id: i64,
    m: Moment,
    opened_ms: i64,
    rules: &RuleSettings,
) -> Precedent {
    let limit = rules.daily_loss_limit_usd.max(1.0);
    let d = h.data;
    let mut ranked: Vec<(u32, usize)> = h
        .moments
        .iter()
        .enumerate()
        .filter(|(i, _)| d.trips[*i].1.closed_ms <= opened_ms)
        .map(|(i, x)| (score(&m, x, limit), i))
        .filter(|(s, _)| *s >= MIN_SCORE)
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(d.trips[b.1].1.closed_ms.cmp(&d.trips[a.1].1.closed_ms))
    });
    ranked.truncate(TOP);
    let idx: Vec<usize> = ranked.iter().map(|r| r.1).collect();
    let n = idx.len();
    let wins = idx.iter().filter(|&&i| d.trips[i].1.net > 0.0).count();
    let net: f64 = idx.iter().map(|&i| d.trips[i].1.net).sum();
    let all = d.trips.len().max(1);
    let base_win_rate = d.trips.iter().filter(|(_, t)| t.net > 0.0).count() as f64 / all as f64;
    let base_avg = d.trips.iter().map(|(_, t)| t.net).sum::<f64>() / all as f64;
    let win_rate = if n > 0 { wins as f64 / n as f64 } else { 0.0 };
    let avg = if n > 0 { net / n as f64 } else { 0.0 };

    let mut conditions = Vec::new();
    if let Some(mins) = m.since_win_min.filter(|x| *x < 60) {
        conditions.push(json!({"kind": "after_win", "minutes": mins}));
    }
    if m.day_so_far < 0.0 {
        conditions.push(json!({"kind": "day_down", "usd": round(-m.day_so_far, 0)}));
    }
    if m.same_dir_open > 0 {
        conditions.push(json!({"kind": "same_dir_open", "count": m.same_dir_open}));
    }
    if m.size_ratio > 1.5 {
        conditions.push(json!({"kind": "large", "times": round(m.size_ratio, 1)}));
    }

    let mut by_new = idx.clone();
    by_new.sort_by_key(|&i| std::cmp::Reverse(d.trips[i].1.closed_ms));
    let quote = by_new.iter().find_map(|&i| {
        d.notes[i]
            .as_ref()
            .map(|n| n.text.trim())
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(80).collect::<String>())
    });
    let mut tags: std::collections::BTreeMap<&str, usize> = Default::default();
    for &i in &idx {
        for t in d.notes[i].iter().flat_map(|n| n.tags.iter()) {
            *tags.entry(t.as_str()).or_default() += 1;
        }
    }
    let top_tag = tags
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .filter(|(_, c)| *c >= 3)
        .map(|(t, c)| (t.to_string(), c));
    let examples = by_new
        .iter()
        .take(5)
        .map(|&i| {
            let (a, t) = &d.trips[i];
            json!({"account_id": a, "key": t.key, "base": t.base, "dir": dir_name(t.dir),
                "opened_ms": t.opened_ms, "closed_ms": t.closed_ms, "net": round(t.net, 2)})
        })
        .collect();
    let bad = n >= MIN_SIMILAR && net < 0.0 && win_rate + 0.05 < base_win_rate;
    Precedent {
        account_id,
        base: m.base.clone(),
        dir: m.dir,
        opened_ms,
        moment: m,
        similar: n,
        wins,
        win_rate,
        net,
        avg,
        base_win_rate,
        base_avg,
        conditions,
        examples,
        quote,
        top_tag,
        bad,
    }
}

fn money(x: f64) -> String {
    let s = format!("{:.0}", x.abs());
    if x < 0.0 {
        format!("−{s}")
    } else {
        s
    }
}

/// The note, in the alert language. No account names: positions are named by asset and direction.
pub fn render(p: &Precedent, lang: &str) -> String {
    let zh = lang == "zh";
    let dir = match (p.dir, zh) {
        ("long", true) => "多",
        ("short", true) => "空",
        ("long", false) => "long",
        _ => "short",
    };
    let mut out = if zh {
        format!("🧭 前车之鉴 · {} {dir}\n", p.base)
    } else {
        format!("🧭 Been here before · {} {dir}\n", p.base)
    };
    let conds: Vec<String> = p
        .conditions
        .iter()
        .map(|c| {
            let n = |k: &str| c[k].as_f64().unwrap_or(0.0);
            match (c["kind"].as_str().unwrap_or_default(), zh) {
                ("after_win", true) => format!("盈利平仓后 {} 分钟", n("minutes")),
                ("after_win", false) => format!("{} min after a winning close", n("minutes")),
                ("day_down", true) => format!("当天已亏 {} USD", n("usd")),
                ("day_down", false) => format!("the day already down {} USD", n("usd")),
                ("same_dir_open", true) => format!("同方向已有 {} 个仓位", n("count")),
                ("same_dir_open", false) => {
                    format!("{} other position(s) open the same way", n("count"))
                }
                ("large", true) => format!("仓位是平时的 {} 倍", n("times")),
                (_, _) => format!("{}× your usual size", n("times")),
            }
        })
        .collect();
    if !conds.is_empty() {
        out += &if zh {
            format!("这笔开仓时：{}。\n", conds.join("，"))
        } else {
            format!("Opened {}.\n", conds.join(", "))
        };
    }
    out += &if zh {
        format!(
            "过去 {} 笔最相似的交易：胜率 {:.0}%（你平时 {:.0}%），合计 {} USD。",
            p.similar,
            p.win_rate * 100.0,
            p.base_win_rate * 100.0,
            money(p.net)
        )
    } else {
        format!(
            "Your {} most similar past trades: {:.0}% won (usually {:.0}%), {} USD in total.",
            p.similar,
            p.win_rate * 100.0,
            p.base_win_rate * 100.0,
            money(p.net)
        )
    };
    if let Some((tag, c)) = &p.top_tag {
        out += &if zh {
            format!("\n其中 {c} 笔你标了「{tag}」。")
        } else {
            format!("\n{c} of them you tagged \"{tag}\".")
        };
    }
    if let Some(q) = &p.quote {
        out += &if zh {
            format!("\n你当时写过：「{q}」")
        } else {
            format!("\nYou wrote then: \"{q}\"")
        };
    }
    out
}

/// The opening of each position in `new`, judged against the history; `live` is every position open now.
async fn judge_open(
    s: &AppState,
    rules: &RuleSettings,
    new: &[LiveTrip],
    live: &[LiveTrip],
) -> anyhow::Result<Vec<Precedent>> {
    let data = Data::load(s, rules.clone()).await?;
    let h = History::new(&data);
    Ok(new
        .iter()
        .map(|t| {
            let open = live
                .iter()
                .filter(|o| o.key != t.key && o.dir == t.dir && o.opened_ms <= t.opened_ms)
                .count();
            let m = h.moment(
                &t.base,
                t.dir,
                t.opened_ms,
                open,
                t.notional.max(t.max_notional),
            );
            judge(&h, t.account, m, t.opened_ms, rules)
        })
        .collect())
}

fn pos_key(t: &LiveTrip) -> String {
    format!(
        "{}|{}|{}|{}",
        t.account,
        t.inst,
        dir_name(t.dir),
        t.opened_ms
    )
}

/// Called by the monitor with the positions that opened since its last check. Runs in the background.
pub fn on_open(s: Arc<AppState>, new: Vec<LiveTrip>, live: Vec<LiveTrip>, rules: RuleSettings) {
    let now = now_ms();
    let new: Vec<LiveTrip> = new
        .into_iter()
        .filter(|t| now - t.opened_ms <= FRESH_MS)
        .collect();
    if new.is_empty() {
        return;
    }
    tokio::spawn(async move {
        if let Err(e) = notify(&s, &new, &live, &rules).await {
            tracing::debug!("precedent: {e}");
        }
    });
}

async fn notify(
    s: &AppState,
    new: &[LiveTrip],
    live: &[LiveTrip],
    rules: &RuleSettings,
) -> anyhow::Result<()> {
    let Ok((set, cfg)) = ready(s, Feature::Precedent).await else {
        return Ok(());
    };
    let found = judge_open(s, rules, new, live).await?;
    for (t, p) in new.iter().zip(found) {
        let stored = sqlx::query(
            "INSERT OR IGNORE INTO ai_precedents (ts, pos_key, account_id, base, dir, opened_ms, result) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(now_ms())
        .bind(pos_key(t))
        .bind(t.account)
        .bind(&p.base)
        .bind(p.dir)
        .bind(t.opened_ms)
        .bind(serde_json::to_string(&p)?)
        .execute(&s.db)
        .await?;
        if stored.rows_affected() == 0 || !p.bad {
            continue;
        }
        let id = stored.last_insert_rowid();
        let hour: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM ai_precedents WHERE sent = 1 AND ts >= ?")
                .bind(now_ms() - 3_600_000)
                .fetch_one(&s.db)
                .await?;
        if hour >= HOURLY {
            continue;
        }
        let lang = if rules.alert_lang == "zh" { "zh" } else { "en" };
        let mut text = render(&p, lang);
        if let Some(line) = takeaway(s, &set, &cfg, &p, lang).await {
            text += &format!("\n💡 {line}");
        }
        sqlx::query("UPDATE ai_precedents SET sent = 1, text = ? WHERE id = ?")
            .bind(&text)
            .bind(id)
            .execute(&s.db)
            .await?;
        crate::monitor::deliver(s, "SealPilot", &text).await;
    }
    Ok(())
}

/// One sentence from the model on what to do about risk now. None if it fails or is slow:
/// the note goes out without it.
async fn takeaway(
    s: &AppState,
    set: &super::AiSettings,
    cfg: &sealpilot_ai::Config,
    p: &Precedent,
    lang: &str,
) -> Option<String> {
    let system = format!(
        "You are SealPilot's risk coach. The user just opened a crypto futures position, and their own history shows \
         that trades opened in a similar situation went badly. In one short, calm sentence, say what to do about risk \
         right now (for example: size down, set the stop at the planned loss, wait out the cool-down). \
         Plain text. Never predict prices or tell them to close or which way to trade. {}",
        super::lang_line(lang)
    );
    let limit = if lang == "zh" {
        "40 个汉字以内"
    } else {
        "under 25 words"
    };
    let mut facts = serde_json::to_value(p).ok()?;
    facts.as_object_mut()?.remove("account_id");
    let prompt = format!("One sentence ({limit}).\n\nFacts (JSON):\n{facts}");
    let mut cfg = cfg.clone();
    cfg.timeout = cfg.timeout.min(std::time::Duration::from_secs(20));
    let run = Run::new(s, set, Feature::Precedent).await;
    let r = sealpilot_ai::complete(&s.push_http, &cfg, &system, &prompt, &|| run.gate(), &|u| {
        run.meter(u)
    })
    .await;
    run.finish().await;
    let t = r.ok()?.text;
    let t = t.trim().lines().next().unwrap_or_default().trim();
    (!t.is_empty()).then(|| t.chars().take(120).collect())
}

/// id, ts, base, dir, opened_ms, sent, result (JSON), text
type StoredRow = (i64, i64, String, String, i64, i64, String, Option<String>);

/// GET /api/ai/precedents: the latest openings judged, newest first.
pub async fn list(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let rows: Vec<StoredRow> = sqlx::query_as(
        "SELECT id, ts, base, dir, opened_ms, sent, result, text FROM ai_precedents ORDER BY ts DESC LIMIT 30",
    )
    .fetch_all(&s.db)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, ts, base, dir, opened_ms, sent, result, text)| {
            json!({"id": id, "ts": ts, "base": base, "dir": dir, "opened_ms": opened_ms, "sent": sent != 0,
                "result": serde_json::from_str::<Value>(&result).unwrap_or(Value::Null), "text": text})
        })
        .collect();
    Ok(Json(json!({"items": items})))
}

/// POST /api/ai/precedents/preview: what the positions open now would get, without storing or sending
/// anything (and without the model).
pub async fn preview(_: Authed, State(s): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let set = super::load(&s).await;
    if !set.on(Feature::Precedent) {
        return Err(ApiError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "turn on \"Been here before\" in the AI settings first",
        ));
    }
    let rules = load_rules(&s).await?;
    let live: Vec<LiveTrip> = s
        .monitor
        .view
        .lock()
        .expect("view lock")
        .as_ref()
        .map(|v| {
            v.trips
                .iter()
                .filter(|t| t.closed_ms.is_none())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let found = judge_open(&s, &rules, &live, &live).await.map_err(|e| {
        tracing::warn!("precedent preview: {e}");
        ApiError::internal()
    })?;
    let lang = if rules.alert_lang == "zh" { "zh" } else { "en" };
    let items: Vec<Value> = found
        .iter()
        .map(|p| json!({"result": p, "text": render(p, lang)}))
        .collect();
    Ok(Json(json!({"items": items, "open": live.len()})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::tools::Note;

    fn trip(i: i64, base: &str, dir: Dir, open_min: i64, hold_min: i64, net: f64) -> Trip {
        let o = 1_765_000_000_000 + open_min * MIN;
        Trip {
            key: format!("k{i}"),
            inst: format!("{base}-USDT-SWAP"),
            base: base.into(),
            dir,
            opened_ms: o,
            closed_ms: o + hold_min * MIN,
            entry_px: 100.0,
            exit_px: 100.0,
            max_qty: 1.0,
            notional: 100.0,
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
    fn finds_the_bad_habit() {
        // Habit: right after a win, open SOL long again, and lose. Otherwise trade normally and win more often.
        let mut trips = Vec::new();
        let mut t = 0;
        for i in 0..12 {
            trips.push((1, trip(i * 2, "BTC", Dir::Long, t, 30, 50.0)));
            t += 35; // the win closed at t - 5
            trips.push((1, trip(i * 2 + 1, "SOL", Dir::Long, t, 20, -60.0)));
            t += 600;
        }
        for i in 0..20 {
            trips.push((
                1,
                trip(
                    100 + i,
                    "ETH",
                    Dir::Short,
                    t,
                    60,
                    if i % 3 == 0 { -20.0 } else { 30.0 },
                ),
            ));
            t += 900;
        }
        let mut notes = vec![None; trips.len()];
        notes[3] = Some(Note {
            text: "chased it again".into(),
            tags: vec!["chase".into()],
            ..Default::default()
        });
        for k in [1, 5, 7] {
            notes[k] = Some(Note {
                tags: vec!["chase".into()],
                ..Default::default()
            });
        }
        let tags = vec![Vec::new(); trips.len()];
        let data = Data {
            trips,
            tags,
            notes,
            tz: 0,
        };
        let h = History::new(&data);
        let rules = RuleSettings::default();
        // A new SOL long, 4 minutes after a win.
        let now = 1_765_000_000_000 + (t + 100) * MIN;
        let mut data2_closes = h.closes.clone();
        data2_closes.push((now - 4 * MIN, 25.0));
        let h2 = History {
            closes: data2_closes.clone(),
            wins: data2_closes
                .iter()
                .filter(|c| c.1 > 0.0)
                .map(|c| c.0)
                .collect(),
            moments: h.moments.clone(),
            data: &data,
            median_size: h.median_size,
        };
        let m = h2.moment("sol", Dir::Long, now, 0, 100.0);
        assert_eq!(m.since_win_min, Some(4));
        let p = judge(&h2, 1, m, now, &rules);
        assert!(p.bad, "{p:?}");
        assert_eq!(p.similar, 12);
        assert_eq!(p.wins, 0);
        assert_eq!(p.quote.as_deref(), Some("chased it again"));
        assert_eq!(p.top_tag, Some(("chase".into(), 4)));
        let text = render(&p, "zh");
        assert!(text.contains("🧭 前车之鉴 · SOL 多"), "{text}");
        assert!(text.contains("盈利平仓后 4 分钟"), "{text}");
        assert!(text.contains("胜率 0%"), "{text}");
        assert!(text.contains("合计 −720 USD"), "{text}");
        assert!(text.contains("你当时写过：「chased it again」"), "{text}");

        // A plain ETH short, hours after anything: its look-alikes did fine, so no note.
        let m = h.moment("ETH", Dir::Short, now + 600 * MIN, 0, 100.0);
        let p = judge(&h, 1, m, now + 600 * MIN, &rules);
        assert!(!p.bad, "{p:?}");
    }

    #[test]
    fn hours_wrap_around_midnight() {
        let a = Moment {
            base: "BTC".into(),
            dir: "long",
            since_win_min: None,
            day_so_far: 0.0,
            same_dir_open: 0,
            size_ratio: 1.0,
            hour: 23,
        };
        let b = Moment {
            hour: 1,
            ..a.clone()
        };
        assert_eq!(score(&a, &b, 100.0), 11);
        let c = Moment {
            hour: 5,
            ..a.clone()
        };
        assert_eq!(score(&a, &c, 100.0), 10);
    }
}
