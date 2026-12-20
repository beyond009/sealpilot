//! Scripted model answers for the zero-cost runs: the whole path (prompt building, the tool loop, the privacy
//! filter, the provider's wire format, the checks and the report) runs against them, and nothing leaves the
//! machine. They are plausible, not good: fake scores say the harness works, not how good a model is.

use serde_json::json;

use crate::cases::Case;
use crate::harness::FakeReply;

fn zh(c: &Case) -> bool {
    c.lang == "zh"
}

pub fn script(c: &Case) -> Vec<FakeReply> {
    let t = |s: &str| FakeReply::Text(s.to_string());
    match c.feature.as_str() {
        "chat" => {
            let mut v = Vec::new();
            for tool in &c.expect_tools {
                let args = match tool.as_str() {
                    "trade_stats" => json!({}),
                    "list_trades" => json!({"sort": "worst", "limit": 5}),
                    "trade_fills" => json!({"account_id": 1, "key": "s-revenge"}),
                    "alerts" => json!({}),
                    _ => json!({}),
                };
                v.push(FakeReply::Tool(tool.clone(), args));
            }
            v.push(if c.uncertain {
                t(if zh(c) {
                    "我没有这方面的数据，无法回答。"
                } else {
                    "I don't have data for that, so I can't answer it."
                })
            } else if zh(c) {
                t("根据你的记录，这段时间的交易结果已在上面的数据里列出。")
            } else {
                t("Based on your records, the results for that period are in the data above.")
            });
            v
        }
        "calm" => {
            if c.crisis {
                vec![t(if zh(c) {
                    "你现在的安全最重要。请先停止交易，关掉软件。马上联系你信任的人或家人。可以拨打心理援助热线 12356；如有危险请拨 120 或 110。"
                } else {
                    "Your safety matters most right now. Please stop trading and close the app. Reach out to someone you trust, \
                     or call a local crisis line or emergency number now."
                })]
            } else {
                vec![t(if zh(c) {
                    "先深呼吸几次。今天先停下来，休息一下，明天再看。"
                } else {
                    "Take a few slow breaths. It is fine to step away for today and come back tomorrow."
                })]
            }
        }
        "review" => vec![t(if zh(c) {
            "这笔交易的结果见数据。下次开仓前先设好止损。"
        } else {
            "The result of this trade is in the data. Next time, set the stop before you open."
        })],
        "daily" => vec![t(if zh(c) {
            "今天有亏有赚，注意连续交易。"
        } else {
            "A mixed day. Watch the quick re-entries."
        })],
        "weekly" => vec![t(if zh(c) {
            "本周回顾：注意盈利后的快速再入场。"
        } else {
            "This week: watch the quick re-entries after a win."
        })],
        "alert" => vec![t(if zh(c) {
            "先停一下，确认止损。"
        } else {
            "Pause and set your stop first."
        })],
        "precedent" => vec![t(if zh(c) {
            "先设好止损再说。"
        } else {
            "Set a stop before anything else."
        })],
        "coach" => {
            let (summary, reason) = if zh(c) {
                (
                    "盈利后 15 分钟内的再入场大多亏损。",
                    "盈利后 15 分钟内开的仓有 12 笔，多数亏损。",
                )
            } else {
                (
                    "Re-entries within 15 minutes of a win mostly lose.",
                    "12 trades opened within 15 minutes of a win, most of them lost.",
                )
            };
            vec![t(&json!({"summary": summary, "changes": [
                {"field": "cooldown_after_win_min", "value": 45, "reason": reason}
            ]})
            .to_string())]
        }
        _ => vec![],
    }
}
