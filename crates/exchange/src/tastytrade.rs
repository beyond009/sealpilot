//! tastytrade (US broker): stock and ETF positions, stop orders, open orders, the account's value and its stock
//! trades, read with GET requests only.
//!
//! Authentication (developer.tastytrade.com, "OAuth2 authentication"): every request carries a 15-minute OAuth
//! access token, minted from a personal grant's refresh token and the OAuth application's client secret at
//! `POST /oauth/token`. The transport does that ([`Attach::OAuth2`]; inside SealPilot the kernel), so this module
//! never holds the refresh token, the client secret or an access token. The account's stored fields are: key =
//! the account number (`5WT00001`, not secret), secret = the client secret, passphrase = the refresh token.
//!
//! Read-only: the OAuth application is created with scopes `read`, `trade` and `openid` to choose from; reads
//! need `read`, orders need `trade`. [`Client::tastytrade_check`] refuses a grant that can trade: it asks the
//! token endpoint for a token with only the `trade` scope (RFC 6749 §6 allows asking for a subset of the grant's
//! scopes; a read-only grant is refused) and reads the scopes a token carries when the server says. A grant the
//! check cannot confirm as read-only is refused too. Every other request asks for `read` only, so even the token
//! in use cannot trade.
//!
//! Sandbox (`api.cert.tastyworks.com`) and production credentials are separate; the check finds which one a
//! grant belongs to (account kind `tastytrade` or `tastytrade_sandbox`).
//!
//! Stocks: a position's quantity is shares, its result is in USD, there is no funding and no liquidation price.
//! Trades carry no realized result, so the plugin replays them ([`Book`], average cost per symbol). Options,
//! futures and crypto are not read yet. Corporate actions (splits, symbol changes, transfers in) are not
//! replayed: a sale of shares the replay never saw bought closes nothing.

use crate::book::{Book, Intent, RawFill, Row};
use crate::history::{num, text};
use crate::live::AccountView;
use crate::{
    Attach, Client, ExchangeError, HttpRequest, KeyCheck, KeyField, KeyProblem, Keys, OAuth2,
    ProblemCode, ScopeProbe,
};
use sealpilot_core::live::{Order, Position, Stop};
use sealpilot_core::trips::base_of;
use sealpilot_core::{Dir, Fill, Side};
use serde_json::Value;

pub const TASTYTRADE_API: &str = "https://api.tastyworks.com";
pub const TASTYTRADE_SANDBOX_API: &str = "https://api.cert.tastyworks.com";
/// The account kinds: production and the sandbox.
pub const KIND: &str = "tastytrade";
pub const KIND_SANDBOX: &str = "tastytrade_sandbox";
/// Transactions per page (the API allows up to 2000; its guides use 250).
const PER_PAGE: usize = 250;
const MAX_PAGES: usize = 400;
/// Order statuses that are still working.
const WORKING: &[&str] = &[
    "Received",
    "Routed",
    "In Flight",
    "Live",
    "Replace Requested",
    "Cancel Requested",
    "Contingent",
];

fn ms_of(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

/// The grant the transport uses: the refresh token is the passphrase field, the client secret the secret field.
pub fn tastytrade_grant(base: &str, scope: Option<&str>) -> OAuth2 {
    OAuth2 {
        token_url: format!("{base}/oauth/token"),
        refresh: KeyField::Passphrase,
        client_secret: Some(KeyField::Secret),
        scope: scope.map(str::to_string),
        json: true,
    }
}

/// An account number as it may go into a URL path: letters and digits only.
fn account_number(key: &str) -> Result<String, ExchangeError> {
    let n = key.trim().to_ascii_uppercase();
    if n.is_empty() || n.len() > 20 || !n.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(ExchangeError::Refused(format!(
            "tastytrade account numbers are letters and digits, not {:?}",
            key.trim()
        )));
    }
    Ok(n)
}

fn items(v: &Value) -> Vec<Value> {
    v.pointer("/data/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// A number with its `<field>-effect` (`Debit` is negative, `Credit` positive).
fn signed(v: &Value, k: &str) -> f64 {
    let x = num(v, k).abs();
    match text(v, &format!("{k}-effect")).as_str() {
        "Credit" => x,
        _ => -x,
    }
}

/// The scopes the check found and the probe's answer, as problems.
pub fn tastytrade_scope_problems(scopes: Option<&[String]>, probe: &ScopeProbe) -> Vec<KeyProblem> {
    let has = |s: &[String], x: &str| s.iter().any(|y| y == x);
    let mut out = Vec::new();
    let trade_claimed = scopes.is_some_and(|s| has(s, "trade"));
    let probe_trade = match probe {
        // The server gave a token for "trade" alone. If that token says it carries no "trade", the server
        // ignored the narrower request (and the grant has none); otherwise the grant can trade.
        ScopeProbe::Granted(Some(s)) => has(s, "trade"),
        ScopeProbe::Granted(None) => true,
        _ => false,
    };
    if trade_claimed || probe_trade {
        let detail = scopes
            .filter(|s| !s.is_empty())
            .map(|s| s.join(" "))
            .unwrap_or_else(|| "trade".into());
        out.push(KeyProblem::with(
            "tastytrade",
            ProblemCode::CanTrade,
            detail,
        ));
    } else if let ScopeProbe::Unclear(status) = probe {
        // Neither the token nor the probe says what the grant may do: not confirmed, so not accepted.
        if scopes.is_none() {
            out.push(KeyProblem::with(
                "tastytrade",
                ProblemCode::ScopeUnverified,
                format!("HTTP {status}"),
            ));
        }
    } else if matches!(probe, ScopeProbe::Granted(Some(_))) && scopes.is_none() {
        // The probe's token carried no "trade" but the grant's own token said nothing: still unconfirmed.
        out.push(KeyProblem::new("tastytrade", ProblemCode::ScopeUnverified));
    }
    if scopes.is_some_and(|s| !has(s, "read")) {
        out.push(KeyProblem::new("tastytrade", ProblemCode::CannotRead));
    }
    out
}

/// The account numbers a `/customers/me/accounts` answer lists (open accounts only).
pub fn tastytrade_accounts(v: &Value) -> Vec<String> {
    items(v)
        .iter()
        .filter(|i| i.pointer("/account/is-closed").and_then(Value::as_bool) != Some(true))
        .filter_map(|i| i.pointer("/account/account-number").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// Stock and ETF positions of a positions answer.
pub fn tastytrade_positions(v: &Value, account: i64) -> Vec<Position> {
    let mut out = Vec::new();
    for p in items(v) {
        if text(&p, "instrument-type") != "Equity" {
            continue;
        }
        let qty = num(&p, "quantity").abs();
        let dir = match text(&p, "quantity-direction").as_str() {
            "Long" => Dir::Long,
            "Short" => Dir::Short,
            _ => continue,
        };
        if qty <= 0.0 {
            continue;
        }
        let inst = text(&p, "symbol");
        let entry = num(&p, "average-open-price");
        let mult = Some(num(&p, "multiplier"))
            .filter(|m| *m > 0.0)
            .unwrap_or(1.0);
        let mark = [
            num(&p, "mark-price"),
            num(&p, "mark"),
            num(&p, "close-price"),
        ]
        .into_iter()
        .find(|m| *m > 0.0)
        .unwrap_or(entry);
        let sign = if dir == Dir::Long { 1.0 } else { -1.0 };
        let opened = ms_of(&text(&p, "created-at"));
        out.push(Position {
            account,
            base: base_of(&inst),
            inst,
            dir,
            qty: qty * mult,
            entry,
            mark,
            upl: (mark - entry) * qty * mult * sign,
            notional: qty * mult * mark,
            opened_ms: (opened > 0).then_some(opened),
            leverage: None,
            liq_px: None,
        });
    }
    out
}

/// Side, intent and the position side an action is about ("Sell to Close" sells, closes, a long).
fn action(a: &str) -> Option<(Side, Intent, Option<Dir>)> {
    Some(match a {
        "Buy to Open" => (Side::Buy, Intent::Open, Some(Dir::Long)),
        "Sell to Close" => (Side::Sell, Intent::Close, Some(Dir::Long)),
        "Sell to Open" => (Side::Sell, Intent::Open, Some(Dir::Short)),
        "Buy to Close" => (Side::Buy, Intent::Close, Some(Dir::Short)),
        "Buy" => (Side::Buy, Intent::Either, None),
        "Sell" => (Side::Sell, Intent::Either, None),
        _ => return None,
    })
}

/// The single stock leg of an order, if it has exactly one.
fn stock_leg(o: &Value) -> Option<&Value> {
    let legs = o.get("legs")?.as_array()?;
    match legs.as_slice() {
        [l] if text(l, "instrument-type") == "Equity" => Some(l),
        _ => None,
    }
}

/// Working stock orders of a live-orders answer.
pub fn tastytrade_orders(v: &Value, account: i64) -> Vec<Order> {
    let mut out = Vec::new();
    for o in items(v) {
        if !WORKING.contains(&text(&o, "status").as_str()) {
            continue;
        }
        let Some(leg) = stock_leg(&o) else { continue };
        let Some((side, intent, dir)) = action(&text(leg, "action")) else {
            continue;
        };
        let remaining = Some(num(leg, "remaining-quantity"))
            .filter(|q| *q > 0.0)
            .unwrap_or(num(leg, "quantity"));
        let px = Some(num(&o, "price"))
            .filter(|p| *p > 0.0)
            .unwrap_or(num(&o, "stop-trigger"));
        out.push(Order {
            account,
            inst: text(leg, "symbol"),
            side: if side == Side::Buy { "buy" } else { "sell" }.into(),
            dir,
            px,
            qty: remaining,
            kind: text(&o, "order-type")
                .to_ascii_lowercase()
                .replace(' ', "_"),
            reduce_only: intent == Intent::Close,
            id: text(&o, "id"),
        });
    }
    out
}

/// Stop orders that close part or all of a position on its losing side.
pub fn tastytrade_stops(v: &Value, positions: &[Position], account: i64) -> Vec<Stop> {
    let mut out = Vec::new();
    for o in items(v) {
        let kind = text(&o, "order-type");
        if !(kind == "Stop" || kind == "Stop Limit")
            || !WORKING.contains(&text(&o, "status").as_str())
        {
            continue;
        }
        // A bracket's stop waits for its entry to fill: it protects nothing yet.
        if text(&o, "status") == "Contingent" {
            continue;
        }
        let Some(leg) = stock_leg(&o) else { continue };
        let Some((side, intent, _)) = action(&text(leg, "action")) else {
            continue;
        };
        if intent == Intent::Open {
            continue;
        }
        // A sell closes a long, a buy closes a short.
        let dir = if side == Side::Sell {
            Dir::Long
        } else {
            Dir::Short
        };
        let inst = text(leg, "symbol");
        let Some(pos) = positions.iter().find(|p| p.inst == inst && p.dir == dir) else {
            continue;
        };
        let trigger = num(&o, "stop-trigger");
        let losing = trigger > 0.0
            && match dir {
                Dir::Long => trigger < pos.mark,
                Dir::Short => trigger > pos.mark,
            };
        if !losing {
            continue;
        }
        let qty = Some(num(leg, "remaining-quantity"))
            .filter(|q| *q > 0.0)
            .unwrap_or(num(leg, "quantity"));
        out.push(Stop {
            account,
            inst,
            dir,
            trigger,
            frac: if pos.qty > 0.0 {
                (qty / pos.qty).min(1.0)
            } else {
                0.0
            },
        });
    }
    out
}

/// Transactions as the replay takes them: stock trades only; everything else keeps its place in the cursor.
pub fn tastytrade_rows(raw: &[Value]) -> Vec<Row> {
    raw.iter()
        .map(|t| {
            let stock_trade =
                text(t, "transaction-type") == "Trade" && text(t, "instrument-type") == "Equity";
            let fill =
                action(&text(t, "action"))
                    .filter(|_| stock_trade)
                    .map(|(side, intent, _)| RawFill {
                        inst: text(t, "symbol"),
                        side,
                        qty: num(t, "quantity").abs(),
                        px: num(t, "price").abs(),
                        fee: [
                            "commission",
                            "clearing-fees",
                            "regulatory-fees",
                            "proprietary-index-option-fees",
                        ]
                        .iter()
                        .map(|k| signed(t, k))
                        .sum(),
                        maker: false,
                        order_id: text(t, "order-id"),
                        intent,
                        can_short: true,
                    });
            Row {
                ts: ms_of(&text(t, "executed-at")),
                id: text(t, "id"),
                fill,
            }
        })
        .collect()
}

impl Client {
    /// The API host of an account kind.
    pub fn tastytrade_base(&self, kind: &str) -> &str {
        if kind == KIND_SANDBOX {
            &self.tastytrade_sandbox_base
        } else {
            &self.tastytrade_base
        }
    }

    /// A GET of the API with a read-only access token the transport attaches.
    pub async fn tastytrade_get(
        &self,
        c: &dyn Keys,
        base: &str,
        path: &str,
        q: &[(&str, String)],
    ) -> Result<Value, ExchangeError> {
        let qs = crate::encode_query(q);
        let url = if qs.is_empty() {
            format!("{base}{path}")
        } else {
            format!("{base}{path}?{qs}")
        };
        let mut req = HttpRequest::get(url)
            // Every request must carry a `product/version` User-Agent.
            .header("User-Agent", crate::USER_AGENT)
            .header("Accept", "application/json");
        req.attach = Some(Attach::OAuth2(tastytrade_grant(base, Some("read"))));
        let r = self.transport.send(req, Some(c)).await?;
        let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        if !r.is_success() {
            let code = v
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("");
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("");
            return Err(ExchangeError::Refused(
                format!("tastytrade HTTP {} {code} {msg}", r.status)
                    .trim()
                    .to_string(),
            ));
        }
        if v.is_null() {
            return Err(ExchangeError::Network(format!(
                "tastytrade HTTP {}: not JSON",
                r.status
            )));
        }
        Ok(v)
    }

    /// Checks that the grant is read-only and that it reads the account number in the key field.
    pub async fn tastytrade_check(&self, c: &dyn Keys) -> Result<KeyCheck, ExchangeError> {
        let number = account_number(c.key())?;
        // Production first, then the sandbox: a grant works in one of them only.
        let mut first: Option<ExchangeError> = None;
        for kind in [KIND, KIND_SANDBOX] {
            let base = self.tastytrade_base(kind).to_string();
            let grant = tastytrade_grant(&base, None);
            let scopes = match self.transport.oauth2_scopes(&grant, c).await {
                Ok(s) => s,
                Err(e) => {
                    first.get_or_insert(e);
                    continue;
                }
            };
            let probe = self.transport.oauth2_probe(&grant, c, "trade").await?;
            let mut problems = tastytrade_scope_problems(scopes.as_deref(), &probe);
            if !problems.iter().any(|p| p.code == ProblemCode::CannotRead) {
                let listed = tastytrade_accounts(
                    &self
                        .tastytrade_get(c, &base, "/customers/me/accounts", &[])
                        .await?,
                );
                if !listed.iter().any(|n| n.eq_ignore_ascii_case(&number)) {
                    problems.push(KeyProblem::with(
                        "tastytrade",
                        ProblemCode::AccountNotListed,
                        number.clone(),
                    ));
                }
            }
            return Ok(KeyCheck {
                read_only: problems.is_empty(),
                problems,
                account_kind: kind.into(),
                ip_restricted: None,
            });
        }
        Err(first.unwrap_or(ExchangeError::Missing("tastytrade grant")))
    }

    pub async fn tastytrade_view(
        &self,
        c: &dyn Keys,
        kind: &str,
        account: i64,
    ) -> Result<AccountView, ExchangeError> {
        let base = self.tastytrade_base(kind).to_string();
        let n = account_number(c.key())?;
        let pos = self
            .tastytrade_get(
                c,
                &base,
                &format!("/accounts/{n}/positions"),
                &[("include-marks", "true".into())],
            )
            .await?;
        let positions = tastytrade_positions(&pos, account);
        let orders = self
            .tastytrade_get(c, &base, &format!("/accounts/{n}/orders/live"), &[])
            .await?;
        Ok(AccountView {
            stops: tastytrade_stops(&orders, &positions, account),
            orders: tastytrade_orders(&orders, account),
            positions,
        })
    }

    /// The account's net liquidating value, USD.
    pub async fn tastytrade_equity(
        &self,
        c: &dyn Keys,
        kind: &str,
    ) -> Result<Option<f64>, ExchangeError> {
        let base = self.tastytrade_base(kind).to_string();
        let n = account_number(c.key())?;
        let v = self
            .tastytrade_get(c, &base, &format!("/accounts/{n}/balances"), &[])
            .await?;
        Ok(v.get("data")
            .filter(|d| d.get("net-liquidating-value").is_some())
            .map(|d| num(d, "net-liquidating-value")))
    }

    /// Stock trades, oldest first, from `since_ms` on (the day before it, as the API filters by US Eastern
    /// date; the replay skips what it has seen) or all of them.
    pub async fn tastytrade_transactions(
        &self,
        c: &dyn Keys,
        kind: &str,
        since_ms: Option<i64>,
    ) -> Result<Vec<Value>, ExchangeError> {
        let base = self.tastytrade_base(kind).to_string();
        let n = account_number(c.key())?;
        let mut q = vec![
            ("sort", "Asc".to_string()),
            ("per-page", PER_PAGE.to_string()),
            ("type", "Trade".to_string()),
            ("instrument-type", "Equity".to_string()),
        ];
        if let Some(t) = since_ms {
            let day = chrono::DateTime::from_timestamp_millis(t - 86_400_000).unwrap_or_default();
            q.push(("start-date", day.format("%Y-%m-%d").to_string()));
        }
        let mut out = Vec::new();
        for page in 0..MAX_PAGES {
            if page > 0 {
                crate::history::pause(200).await;
            }
            let mut qq = q.clone();
            qq.push(("page-offset", page.to_string()));
            let v = self
                .tastytrade_get(c, &base, &format!("/accounts/{n}/transactions"), &qq)
                .await?;
            let rows = items(&v);
            let count = rows.len();
            out.extend(rows);
            let pages = v
                .pointer("/pagination/total-pages")
                .and_then(Value::as_u64)
                .map(|p| p as usize);
            let last = match pages {
                Some(p) => page + 1 >= p,
                None => count < PER_PAGE,
            };
            if last || count == 0 {
                break;
            }
        }
        Ok(out)
    }

    /// Reads the trades after the book's cursor and replays them.
    pub async fn tastytrade_advance(
        &self,
        c: &dyn Keys,
        kind: &str,
        book: &mut Book,
        now_ms: i64,
    ) -> Result<Vec<Fill>, ExchangeError> {
        let since = (book.cursor_ms > 0).then_some(book.cursor_ms);
        let raw = self.tastytrade_transactions(c, kind, since).await?;
        Ok(book.apply_rows(tastytrade_rows(&raw), now_ms))
    }
}

#[cfg(test)]
mod tests;
