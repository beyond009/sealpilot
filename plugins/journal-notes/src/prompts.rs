//! The journal's prompts: the messages the monitor sends when a position opens (write the plan) or closes (write a
//! note), with a link back to the position, and the daily report's line about trades with nothing written.

/// The position a prompt is about.
pub struct PromptPosition<'a> {
    pub account: i64,
    pub base: &'a str,
    /// `long` or `short`.
    pub dir: &'a str,
    pub opened_ms: i64,
}

fn dir_word(dir: &str, zh: bool) -> &'static str {
    match (dir == "short", zh) {
        (false, true) => "多单",
        (true, true) => "空单",
        (false, false) => "long",
        (true, false) => "short",
    }
}

fn dir_slug(dir: &str) -> &'static str {
    if dir == "short" {
        "short"
    } else {
        "long"
    }
}

/// Percent-encodes a path segment.
pub fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn link(url: Option<&str>, page: &str, p: &PromptPosition) -> Option<String> {
    url.map(|u| {
        format!(
            "{u}/#{page}/{}/{}/{}/{}",
            p.account,
            enc(p.base),
            dir_slug(p.dir),
            p.opened_ms
        )
    })
}

fn with_link(head: String, link: Option<String>) -> String {
    match link {
        Some(l) => format!("{head}\n{l}"),
        None => head,
    }
}

/// The message when a position opens: write the plan now.
pub fn open_prompt(p: &PromptPosition, account: &str, lang: &str, url: Option<&str>) -> String {
    let zh = lang == "zh";
    let head = if zh {
        format!(
            "{} {}开仓了（{account}）。趁现在写下计划：为什么进、止损在哪、目标在哪。",
            p.base,
            dir_word(p.dir, true)
        )
    } else {
        format!(
            "{} {} opened ({account}). Write the plan while it is fresh: why in, where the stop is, where the target is.",
            p.base,
            dir_word(p.dir, false)
        )
    };
    with_link(head, link(url, "live/plan", p))
}

/// The message when a position closes: a line or two while it is fresh.
pub fn close_prompt(
    p: &PromptPosition,
    account: &str,
    pnl: Option<f64>,
    lang: &str,
    url: Option<&str>,
) -> String {
    let zh = lang == "zh";
    let result = pnl.map(|x| format!("{}{:.2}", if x > 0.0 { "+" } else { "" }, x));
    let (base, d) = (p.base, dir_word(p.dir, zh));
    let head = match (zh, result) {
        (true, Some(r)) => {
            format!("{base} {d}已平仓（{account}），{r}。趁还记得，写两句笔记。")
        }
        (true, None) => format!("{base} {d}已平仓（{account}）。趁还记得，写两句笔记。"),
        (false, Some(r)) => format!(
            "{base} {d} closed ({account}), {r}. A line or two of notes while you still remember."
        ),
        (false, None) => format!(
            "{base} {d} closed ({account}). A line or two of notes while you still remember."
        ),
    };
    with_link(head, link(url, "trades/t", p))
}

/// The daily report's line: `missing` of today's `n` closed trades have nothing written. None when none miss.
pub fn report_line(n: usize, missing: usize, lang: &str) -> Option<String> {
    if missing == 0 || n == 0 {
        return None;
    }
    Some(if lang == "zh" {
        format!("今天平仓的 {n} 笔里，还有 {missing} 笔没写笔记。趁还记得，在交易页写两句。")
    } else {
        format!("{missing} of today's {n} closed trades have no notes yet. A line or two on the trades page, while you still remember.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_link_to_the_position() {
        let p = PromptPosition {
            account: 3,
            base: "BTC",
            dir: "short",
            opened_ms: 1700000000000,
        };
        let o = open_prompt(&p, "main", "zh", Some("https://x.org"));
        assert!(o.starts_with("BTC 空单开仓了（main）"), "{o}");
        assert!(
            o.ends_with("\nhttps://x.org/#live/plan/3/BTC/short/1700000000000"),
            "{o}"
        );
        let c = close_prompt(&p, "main", Some(-12.345), "en", None);
        assert_eq!(
            c,
            "BTC short closed (main), -12.35. A line or two of notes while you still remember."
        );
        let c = close_prompt(&p, "main", None, "zh", Some("https://x.org"));
        assert_eq!(
            c,
            "BTC 空单已平仓（main）。趁还记得，写两句笔记。\nhttps://x.org/#trades/t/3/BTC/short/1700000000000"
        );
        assert_eq!(enc("1000 PEPE"), "1000%20PEPE");
        assert_eq!(report_line(2, 0, "zh"), None);
        assert!(report_line(2, 1, "zh")
            .unwrap()
            .contains("2 笔里，还有 1 笔"));
    }
}
