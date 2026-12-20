//! Why a key check failed, as a stable code the web app and the alerts translate.
//!
//! A problem is a [`ProblemCode`] (what is wrong), the venue (whose advice applies: each exchange names its
//! permissions differently) and an optional detail in the exchange's own words (flag names, scopes, a refusal
//! message), which is shown as is. [`render`] gives the text in English or Chinese; the English text is also kept
//! with every problem for logs, alerts and clients that do not know the codes. web/src/i18n-keycheck.ts holds
//! the same strings for the web app.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    /// The key cannot read (Coinbase: View; Kraken: General API "No Access").
    CannotRead,
    /// Permissions beyond reading are on; the detail lists them.
    ExtraPermissions,
    /// The key's permission type is not read-only (Bybit, Bitget unified).
    NotReadOnly,
    CanTrade,
    CanTransfer,
    CanWithdraw,
    /// Bitget classic: no read access to futures.
    CannotReadFutures,
    /// Deribit: a required read scope is missing; the detail names it.
    MissingScope,
    /// Bybit: a classic account.
    UnifiedOnly,
    /// Gate did not list the key among the account's keys.
    KeyNotListed,
    /// Gate refused to show the key's permissions; the detail is its answer.
    PermissionsHidden,
    /// Kraken did not report General API access.
    GeneralUnknown,
    /// Kraken did not report Withdrawal API access.
    WithdrawalUnknown,
    /// Hyperliquid: not an address.
    BadAddress,
    /// Hyperliquid: no account at the address.
    NoAccount,
    /// Hyperliquid: an API wallet instead of the account it trades for.
    ApiWallet,
    /// Hyperliquid: no balance and no trades (probably a typo).
    EmptyAccount,
    /// The exchange rejected the key on a re-check; the detail is its answer.
    Rejected,
    /// An OAuth grant whose scopes could not be confirmed read-only (neither the token nor the token endpoint
    /// said); refused, since it might trade. The detail is the endpoint's answer.
    ScopeUnverified,
    /// The grant does not reach the account number given in the key field (tastytrade).
    AccountNotListed,
}

impl ProblemCode {
    pub const ALL: [ProblemCode; 20] = [
        Self::CannotRead,
        Self::ExtraPermissions,
        Self::NotReadOnly,
        Self::CanTrade,
        Self::CanTransfer,
        Self::CanWithdraw,
        Self::CannotReadFutures,
        Self::MissingScope,
        Self::UnifiedOnly,
        Self::KeyNotListed,
        Self::PermissionsHidden,
        Self::GeneralUnknown,
        Self::WithdrawalUnknown,
        Self::BadAddress,
        Self::NoAccount,
        Self::ApiWallet,
        Self::EmptyAccount,
        Self::Rejected,
        Self::ScopeUnverified,
        Self::AccountNotListed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CannotRead => "cannot_read",
            Self::ExtraPermissions => "extra_permissions",
            Self::NotReadOnly => "not_read_only",
            Self::CanTrade => "can_trade",
            Self::CanTransfer => "can_transfer",
            Self::CanWithdraw => "can_withdraw",
            Self::CannotReadFutures => "cannot_read_futures",
            Self::MissingScope => "missing_scope",
            Self::UnifiedOnly => "unified_only",
            Self::KeyNotListed => "key_not_listed",
            Self::PermissionsHidden => "permissions_hidden",
            Self::GeneralUnknown => "general_unknown",
            Self::WithdrawalUnknown => "withdrawal_unknown",
            Self::BadAddress => "bad_address",
            Self::NoAccount => "no_account",
            Self::ApiWallet => "api_wallet",
            Self::EmptyAccount => "empty_account",
            Self::Rejected => "rejected",
            Self::ScopeUnverified => "scope_unverified",
            Self::AccountNotListed => "account_not_listed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }

    /// What is wrong, in English and Chinese. `{ex}` is the exchange's name.
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::CannotRead => ("the key cannot read", "Key 没有读取权限"),
            Self::ExtraPermissions => (
                "the key has more than read permission",
                "Key 拥有读取以外的权限",
            ),
            Self::NotReadOnly => ("the key is not read-only", "Key 不是只读的"),
            Self::CanTrade => ("the key can trade", "Key 可以交易"),
            Self::CanTransfer => ("the key can transfer funds", "Key 可以划转资金"),
            Self::CanWithdraw => ("the key can withdraw", "Key 可以提现"),
            Self::CannotReadFutures => ("the key cannot read futures", "Key 无法读取合约"),
            Self::MissingScope => (
                "the key lacks a required read scope",
                "Key 缺少必需的读取权限范围",
            ),
            Self::UnifiedOnly => (
                "only unified trading accounts are supported",
                "只支持统一交易账户",
            ),
            Self::KeyNotListed => (
                "{ex} did not list this key, so its permissions could not be checked",
                "{ex} 没有列出这个 Key，无法检查它的权限",
            ),
            Self::PermissionsHidden => (
                "{ex} would not show this key's permissions",
                "{ex} 不允许查看这个 Key 的权限",
            ),
            Self::GeneralUnknown => (
                "{ex} did not report the key's General API access",
                "{ex} 没有返回 Key 的 General API 权限",
            ),
            Self::WithdrawalUnknown => (
                "{ex} did not report the key's Withdrawal API access",
                "{ex} 没有返回 Key 的 Withdrawal API 权限",
            ),
            Self::BadAddress => (
                "a {ex} address is 0x followed by 40 hex digits",
                "{ex} 地址是 0x 加 40 位十六进制字符",
            ),
            Self::NoAccount => (
                "{ex} has no account at this address",
                "{ex} 上没有这个地址的账户",
            ),
            Self::ApiWallet => ("this is an API wallet", "这是一个 API 钱包"),
            Self::EmptyAccount => (
                "this address has no balance and no trades on {ex}",
                "这个地址在 {ex} 上既没有余额也没有交易",
            ),
            Self::Rejected => ("the exchange rejected the key", "交易所拒绝了这个 Key"),
            Self::ScopeUnverified => (
                "{ex} did not confirm that the grant cannot trade",
                "{ex} 没有确认这个授权不能交易",
            ),
            Self::AccountNotListed => (
                "{ex} did not list this account number for the grant",
                "{ex} 没有为这个授权列出这个账户号码",
            ),
        }
    }
}

/// What to do about a problem on a venue, in English and Chinese.
fn advice(venue: &str, code: ProblemCode) -> Option<(&'static str, &'static str)> {
    use ProblemCode::*;
    const OKX_READ: (&str, &str) = (
        "create a key with only \"Read\"",
        "请新建只有“读取”（Read）权限的 Key",
    );
    const BITGET_READ: (&str, &str) = (
        "create a key with \"Read-only\" permissions",
        "请新建“只读”（Read-only）权限的 Key",
    );
    const COINBASE_VIEW: (&str, &str) = (
        "create a key with only \"View\"",
        "请新建只有“查看”（View）权限的 Key",
    );
    const KRAKEN_GENERAL: (&str, &str) = (
        "create a key with General API \"Read Only\"",
        "请新建 General API 为“只读”（Read Only）的 Key",
    );
    Some(match (venue, code) {
        ("okx", ExtraPermissions | CannotRead) => OKX_READ,
        ("binance", CannotRead) => (
            "enable \"Enable Reading\"",
            "请开启“允许读取”（Enable Reading）",
        ),
        ("binance", ExtraPermissions) => ("turn those off", "请关闭这些权限"),
        ("bybit", NotReadOnly) => (
            "create a key with \"Read-Only\" selected",
            "请新建勾选“只读”（Read-Only）的 Key",
        ),
        ("bybit", UnifiedOnly) => (
            "upgrade to a unified trading account",
            "请升级为统一交易账户",
        ),
        ("gate", ExtraPermissions) => ("make every permission read-only", "请把每项权限都设为只读"),
        ("gate", PermissionsHidden) => (
            "give the key read-only access to \"Account\" as well",
            "请同时给 Key 开启“账户”（Account）的只读权限",
        ),
        ("bitget", ExtraPermissions | NotReadOnly) => BITGET_READ,
        ("bitget", CannotReadFutures) => (
            "give it read-only \"Futures\" permission",
            "请给它开启“合约”（Futures）只读权限",
        ),
        ("bitget", CanWithdraw) => ("turn withdrawals off", "请关闭提现权限"),
        ("deribit", ExtraPermissions) => (
            "create a key with read scopes only",
            "请新建只有读取（read）权限范围的 Key",
        ),
        ("deribit", MissingScope) => (
            "create a key with read access to Trade and Account",
            "请新建对“交易”（Trade）和“账户”（Account）有读取权限的 Key",
        ),
        ("coinbase", CannotRead) => (
            "give it the \"View\" permission",
            "请给它开启“查看”（View）权限",
        ),
        ("coinbase", CanTrade | CanTransfer) => COINBASE_VIEW,
        ("kraken", CanTrade | GeneralUnknown) => KRAKEN_GENERAL,
        ("kraken", CannotRead) => (
            "choose General API \"Read Only\"",
            "请把 General API 设为“只读”（Read Only）",
        ),
        ("kraken", CanWithdraw) => (
            "set Withdrawal API to \"No Access\"",
            "请把 Withdrawal API 设为“无权限”（No Access）",
        ),
        ("kraken", WithdrawalUnknown) => (
            "create a key with Withdrawal API \"No Access\"",
            "请新建 Withdrawal API 为“无权限”（No Access）的 Key",
        ),
        ("tastytrade", CanTrade | ScopeUnverified) => (
            "create an OAuth application with only the \"read\" scope, then a new grant",
            "请新建只勾选“read”权限范围的 OAuth 应用，再新建授权",
        ),
        ("tastytrade", CannotRead) => ("tick the \"read\" scope", "请勾选“read”权限范围"),
        ("tastytrade", AccountNotListed) => (
            "enter the number of an account this grant reads",
            "请填写这个授权能读取的账户号码",
        ),
        ("kraken_ws", CannotRead) => (
            "turn on \"WebSocket interface\" for the kraken.com key",
            "请为 Kraken 网站上的这个 Key 开启“WebSocket”权限",
        ),
        ("kraken_ws", CanTrade) => (
            "turn off \"Create & Modify Orders\" on the kraken.com key",
            "请关闭这个 Kraken 网站 Key 的下单（Create & Modify Orders）权限",
        ),
        ("kraken_ws", CanWithdraw) => (
            "turn off \"Withdraw Funds\" on the kraken.com key",
            "请关闭这个 Kraken 网站 Key 的提现（Withdraw Funds）权限",
        ),
        ("hyperliquid", ApiWallet) => (
            "enter the address of the account it trades for",
            "请填写它代为交易的账户地址",
        ),
        _ => return None,
    })
}

/// The exchange's display name.
pub fn venue_name(venue: &str) -> &str {
    match venue {
        "okx" => "OKX",
        "binance" => "Binance",
        "bybit" => "Bybit",
        "gate" => "Gate",
        "hyperliquid" => "Hyperliquid",
        "coinbase" => "Coinbase",
        "kraken" | "kraken_ws" => "Kraken",
        "bitget" => "Bitget",
        "deribit" => "Deribit",
        "tastytrade" => "tastytrade",
        "" => "the exchange",
        other => other,
    }
}

/// A problem's text in `lang` ("zh", otherwise English); `None` for a code this version does not know.
pub fn render(lang: &str, venue: &str, code: &str, detail: Option<&str>) -> Option<String> {
    let code = ProblemCode::parse(code)?;
    let zh = lang == "zh";
    let pick = |(en, z): (&'static str, &'static str)| if zh { z } else { en };
    let ex = match (venue, zh) {
        ("", true) => "交易所",
        _ => venue_name(venue),
    };
    let mut s = pick(code.text()).replace("{ex}", ex);
    if let Some(d) = detail.filter(|d| !d.is_empty()) {
        s = if zh {
            format!("{s}（{d}）")
        } else {
            format!("{s} ({d})")
        };
    }
    if let Some(a) = advice(venue, code) {
        s = if zh {
            format!("{s}；{}", pick(a))
        } else {
            format!("{s}; {}", pick(a))
        };
    }
    Some(s)
}

/// One reason a key is not acceptable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyProblem {
    pub code: ProblemCode,
    /// The exchange (`okx`, `binance`, …) whose advice applies.
    pub venue: &'static str,
    /// The exchange's own words (flags, scopes, an answer), shown as is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl KeyProblem {
    pub fn new(venue: &'static str, code: ProblemCode) -> Self {
        Self {
            code,
            venue,
            detail: None,
        }
    }

    pub fn with(venue: &'static str, code: ProblemCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            venue,
            detail: Some(detail.into()),
        }
    }

    /// The text in `lang` ("en" or "zh").
    pub fn text_in(&self, lang: &str) -> String {
        render(lang, self.venue, self.code.as_str(), self.detail.as_deref())
            .expect("every code renders")
    }

    /// The English text, for logs, alerts and older clients.
    pub fn text(&self) -> String {
        self.text_in("en")
    }
}

impl std::fmt::Display for KeyProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VENUES: [&str; 11] = [
        "okx",
        "binance",
        "bybit",
        "gate",
        "hyperliquid",
        "bitget",
        "deribit",
        "coinbase",
        "kraken",
        "tastytrade",
        "kraken_ws",
    ];

    #[test]
    fn codes_round_trip() {
        for c in ProblemCode::ALL {
            assert_eq!(ProblemCode::parse(c.as_str()), Some(c));
            assert_eq!(
                serde_json::to_value(c).unwrap(),
                serde_json::json!(c.as_str())
            );
        }
        assert_eq!(ProblemCode::parse("nope"), None);
        assert_eq!(render("zh", "okx", "nope", None), None);
    }

    #[test]
    fn chinese_texts_have_no_english_words_besides_names() {
        // Exchange UI labels stay quoted next to their translation; everything else is Chinese.
        let allowed = [
            "Key",
            "API",
            "General",
            "Withdrawal",
            "Read",
            "Only",
            "only",
            "Enable",
            "Reading",
            "Futures",
            "Account",
            "Trade",
            "View",
            "No",
            "Access",
            "read",
            "OAuth",
            "x",
            "WebSocket",
            "Create",
            "Modify",
            "Orders",
            "Withdraw",
            "Funds",
        ];
        for v in VENUES {
            for c in ProblemCode::ALL {
                let zh = render("zh", v, c.as_str(), None).unwrap();
                assert!(
                    zh.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
                    "{zh}"
                );
                for w in zh
                    .split(|ch: char| !ch.is_ascii_alphabetic())
                    .filter(|w| !w.is_empty())
                {
                    assert!(
                        allowed.contains(&w) || w == venue_name(v),
                        "{v}/{c:?}: {w} in {zh}"
                    );
                }
            }
        }
    }

    /// The web app's copy (web/src/i18n-keycheck.ts) says the same, key by key.
    #[test]
    fn the_web_strings_match() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web/src/i18n-keycheck.ts"
        );
        let src = std::fs::read_to_string(path).expect("web/src/i18n-keycheck.ts");
        let (en, zh) = src
            .split_once("export const keyCheckZh")
            .expect("two dictionaries");
        let entries = |part: &str| -> std::collections::HashMap<String, String> {
            part.lines()
                .filter_map(|l| {
                    let (k, v) = l.trim().split_once(": ")?;
                    let v = v.trim_end_matches(',');
                    let q = v.chars().next()?;
                    (q == '"' || q == '\'').then(|| (k.to_string(), v[1..v.len() - 1].to_string()))
                })
                .collect()
        };
        let (en, zh) = (entries(en), entries(zh));
        let mut advice_keys = 0;
        for c in ProblemCode::ALL {
            let k = format!("kp_{}", c.as_str());
            assert_eq!(en.get(&k).map(String::as_str), Some(c.text().0), "{k}");
            assert_eq!(zh.get(&k).map(String::as_str), Some(c.text().1), "{k}");
            for v in VENUES {
                let k = format!("kpa_{v}_{}", c.as_str());
                let want = advice(v, c);
                assert_eq!(en.get(&k).map(String::as_str), want.map(|a| a.0), "{k}");
                assert_eq!(zh.get(&k).map(String::as_str), want.map(|a| a.1), "{k}");
                advice_keys += usize::from(want.is_some());
            }
        }
        assert_eq!(
            en.keys().filter(|k| k.starts_with("kpa_")).count(),
            advice_keys,
            "no advice on the web that the server does not give"
        );
    }

    #[test]
    fn detail_and_advice_are_joined_per_language() {
        let p = KeyProblem::with("binance", ProblemCode::ExtraPermissions, "enableFutures");
        assert_eq!(
            p.text(),
            "the key has more than read permission (enableFutures); turn those off"
        );
        assert_eq!(
            p.text_in("zh"),
            "Key 拥有读取以外的权限（enableFutures）；请关闭这些权限"
        );
        assert_eq!(
            KeyProblem::new("gate", ProblemCode::KeyNotListed).text_in("zh"),
            "Gate 没有列出这个 Key，无法检查它的权限"
        );
        assert_eq!(
            render("zh", "", "rejected", Some("50111")).unwrap(),
            "交易所拒绝了这个 Key（50111）"
        );
    }
}
