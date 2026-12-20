//! Fixtures in `fixtures/tastytrade` follow developer.tastytrade.com: the positions example of "Positions &
//! Balances" (AAPL, 100 long, average open 288.7, close 282.48) with the documented fields, the order shape of the
//! account streamer guide, the account list of "Accounts & Customers", the transaction fields of the transactions
//! reference and the pagination block of "Pagination and filtering". The error bodies are the documented ones.

use super::*;
use crate::fake::{client, keys};
use sealpilot_core::trips::build_trips;

fn fx(name: &str) -> &'static str {
    match name {
        "customer-accounts" => include_str!("../../fixtures/tastytrade/customer-accounts.json"),
        "positions" => include_str!("../../fixtures/tastytrade/positions.json"),
        "orders-live" => include_str!("../../fixtures/tastytrade/orders-live.json"),
        "balances" => include_str!("../../fixtures/tastytrade/balances.json"),
        "transactions-p0" => include_str!("../../fixtures/tastytrade/transactions-p0.json"),
        "transactions-p1" => include_str!("../../fixtures/tastytrade/transactions-p1.json"),
        "error-401" => include_str!("../../fixtures/tastytrade/error-401.json"),
        other => panic!("no fixture {other}"),
    }
}

fn v(name: &str) -> Value {
    serde_json::from_str(fx(name)).unwrap()
}

fn tt_keys() -> crate::LocalKeys {
    keys("5wt00001", "client-secret", Some("refresh-token"))
}

const PROD_TOKEN: &str = "https://api.tastyworks.com/oauth/token";
const SANDBOX_TOKEN: &str = "https://api.cert.tastyworks.com/oauth/token";

fn s(x: &[&str]) -> Option<Vec<String>> {
    Some(x.iter().map(|s| s.to_string()).collect())
}

#[test]
fn stock_positions_are_shares_in_usd_without_leverage_or_liquidation() {
    let p = tastytrade_positions(&v("positions"), 9);
    // The option and the closed (zero) position are left out.
    assert_eq!(p.len(), 2);
    let aapl = &p[0];
    assert_eq!((aapl.inst.as_str(), aapl.base.as_str()), ("AAPL", "AAPL"));
    assert_eq!(aapl.dir, Dir::Long);
    assert_eq!(aapl.qty, 100.0);
    assert_eq!(aapl.entry, 288.7);
    assert_eq!(aapl.mark, 285.3, "mark-price when include-marks gives one");
    assert!((aapl.upl - (285.3 - 288.7) * 100.0).abs() < 1e-9);
    assert!((aapl.notional - 28_530.0).abs() < 1e-9);
    assert_eq!(aapl.leverage, None);
    assert_eq!(aapl.liq_px, None);
    assert_eq!(aapl.opened_ms, Some(ms_of("2026-12-15T15:31:07.000+00:00")));
    let tsla = &p[1];
    assert_eq!(tsla.dir, Dir::Short);
    assert_eq!(tsla.qty, 20.0);
    assert!(
        (tsla.upl - (420.5 - 415.0) * 20.0).abs() < 1e-9,
        "a short gains as the price falls"
    );
    assert_eq!(tsla.account, 9);
}

#[test]
fn stops_are_working_stop_orders_on_the_losing_side() {
    let positions = tastytrade_positions(&v("positions"), 9);
    let stops = tastytrade_stops(&v("orders-live"), &positions, 9);
    // AAPL: a stop selling 50 of 100 at 275 (below 285.3); TSLA short: a stop-limit buying at 435 (above 415).
    // The NVDA stop waits for its entry (Contingent); the limit order is not a stop.
    assert_eq!(stops.len(), 2);
    assert_eq!((stops[0].inst.as_str(), stops[0].dir), ("AAPL", Dir::Long));
    assert_eq!(stops[0].trigger, 275.0);
    assert_eq!(stops[0].frac, 0.5);
    assert_eq!((stops[1].inst.as_str(), stops[1].dir), ("TSLA", Dir::Short));
    assert_eq!(stops[1].frac, 1.0);

    let orders = tastytrade_orders(&v("orders-live"), 9);
    // The filled market order is not working any more.
    assert_eq!(orders.len(), 4);
    let limit = orders.iter().find(|o| o.id == "302").unwrap();
    assert_eq!(limit.side, "sell");
    assert_eq!(limit.dir, Some(Dir::Long));
    assert_eq!(limit.px, 305.0);
    assert!(limit.reduce_only);
    assert_eq!(limit.kind, "limit");
    assert_eq!(
        orders.iter().find(|o| o.id == "303").unwrap().kind,
        "stop_limit"
    );
}

#[test]
fn trades_replay_to_realized_results_and_trips() {
    let mut raw = super::items(&v("transactions-p0"));
    raw.extend(super::items(&v("transactions-p1")));
    let mut book = Book::default();
    let now = ms_of("2026-12-18T00:00:00Z");
    let fills = book.apply_rows(tastytrade_rows(&raw), now);
    // AAPL and TSLA open, MSFT opens and closes; the option is not a stock trade, the GME sale has nothing to
    // close (bought before the data or transferred in).
    assert_eq!(
        fills
            .iter()
            .map(|f| f.trade_id.as_str())
            .collect::<Vec<_>>(),
        ["1001", "1002", "1004", "1005"]
    );
    let msft_close = &fills[3];
    assert_eq!(msft_close.side, Side::Sell);
    assert_eq!(msft_close.qty, 10.0);
    assert!(
        (msft_close.realized - 125.0).abs() < 1e-9,
        "10 × (480 − 467.5)"
    );
    assert!(
        (msft_close.fee - -0.11).abs() < 1e-9,
        "clearing 0.08 + regulatory 0.03, debits"
    );
    assert_eq!(fills[1].side, Side::Sell, "Sell to Open: a short");
    assert!((fills[1].fee - -0.29).abs() < 1e-9);

    let trips = build_trips(&book.hand_over(), &[]);
    assert_eq!(trips.len(), 1, "open positions are not trips");
    let t = &trips[0];
    assert_eq!(
        (t.inst.as_str(), t.base.as_str(), t.dir),
        ("MSFT", "MSFT", Dir::Long)
    );
    assert_eq!(t.max_qty, 10.0);
    assert!((t.gross - 125.0).abs() < 1e-9);
    assert!((t.net - (125.0 - 0.08 - 0.11)).abs() < 1e-9);
    assert_eq!(t.funding, 0.0);
    assert!(!t.liquidated);
    assert_eq!(
        t.hold_ms(),
        ms_of("2026-12-17T19:02:00Z") - ms_of("2026-12-17T14:31:00Z")
    );

    assert!(
        (book.realized_since(ms_of("2026-12-17T00:00:00Z")) - (125.0 - 0.08 - 0.11)).abs() < 1e-9
    );
    let r = book
        .close_result("MSFT", ms_of("2026-12-17T14:31:00Z"))
        .unwrap();
    assert!((r.pnl - (125.0 - 0.19)).abs() < 1e-9);
    assert!(!r.liquidated);
    assert_eq!(
        book.close_result("AAPL", ms_of("2026-12-15T15:31:07Z")),
        None,
        "still open"
    );
}

#[test]
fn scope_problems_refuse_anything_that_might_trade() {
    use ProblemCode::*;
    let codes = |scopes: Option<Vec<String>>, probe: ScopeProbe| {
        tastytrade_scope_problems(scopes.as_deref(), &probe)
            .iter()
            .map(|p| p.code)
            .collect::<Vec<_>>()
    };
    let refused = || ScopeProbe::Refused("invalid_scope".into());
    // Read-only, confirmed by the token, the probe, or both.
    assert!(codes(s(&["read"]), refused()).is_empty());
    assert!(codes(None, refused()).is_empty());
    assert!(codes(s(&["read", "openid"]), ScopeProbe::Unclear(500)).is_empty());
    // A server that ignored the narrower request and handed out the grant's read-only token.
    assert!(codes(s(&["read"]), ScopeProbe::Granted(s(&["read"]))).is_empty());
    // Can trade: by the token's scopes or because the server gave a trade token.
    assert_eq!(codes(s(&["read", "trade"]), refused()), [CanTrade]);
    assert_eq!(codes(None, ScopeProbe::Granted(None)), [CanTrade]);
    assert_eq!(
        codes(s(&["read"]), ScopeProbe::Granted(s(&["trade"]))),
        [CanTrade]
    );
    // Nothing says: refused as unconfirmed.
    assert_eq!(codes(None, ScopeProbe::Unclear(502)), [ScopeUnverified]);
    assert_eq!(
        codes(None, ScopeProbe::Granted(s(&["read"]))),
        [ScopeUnverified]
    );
    // A grant without read.
    assert_eq!(codes(s(&["openid"]), refused()), [CannotRead]);
    assert_eq!(codes(s(&["trade"]), refused()), [CanTrade, CannotRead]);
    let p = &tastytrade_scope_problems(s(&["read", "trade"]).as_deref(), &refused())[0];
    assert_eq!(p.detail.as_deref(), Some("read trade"));
    assert_eq!(
        p.text(),
        "the key can trade (read trade); create an OAuth application with only the \"read\" scope, then a new grant"
    );
}

#[tokio::test]
async fn the_check_accepts_a_read_only_grant_on_its_account() {
    let (c, t) = client();
    t.oauth(
        PROD_TOKEN,
        Ok(s(&["read"])),
        ScopeProbe::Refused("invalid_scope".into()),
    );
    t.route("/customers/me/accounts", fx("customer-accounts"));
    let k = c
        .check_key(crate::Exchange::Tastytrade, &tt_keys())
        .await
        .unwrap();
    assert!(k.read_only, "{:?}", k.problems);
    assert_eq!(k.account_kind, KIND);
    assert_eq!(k.ip_restricted, None);
    // The check reads the grant's own scopes, then asks for "trade" alone.
    assert_eq!(
        *t.oauth_asked.lock().unwrap(),
        [
            (PROD_TOKEN.to_string(), None),
            (PROD_TOKEN.to_string(), Some("trade".to_string()))
        ]
    );
    // The account list is read with a read-only token, a User-Agent and nothing secret in the request.
    let sent = t.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].url,
        "https://api.tastyworks.com/customers/me/accounts"
    );
    assert_eq!(
        sent[0].attach,
        Some(Attach::OAuth2(OAuth2 {
            token_url: PROD_TOKEN.into(),
            refresh: KeyField::Passphrase,
            client_secret: Some(KeyField::Secret),
            scope: Some("read".into()),
            json: true,
        }))
    );
    assert!(sent[0]
        .headers
        .iter()
        .any(|(k, v)| k == "User-Agent" && v.starts_with("sealpilot/")));
    let dump = format!("{:?}", *sent);
    assert!(!dump.contains("refresh-token") && !dump.contains("client-secret"));
}

#[tokio::test]
async fn the_check_refuses_a_trading_grant_and_an_unlisted_account() {
    let (c, t) = client();
    t.oauth(PROD_TOKEN, Ok(None), ScopeProbe::Granted(None));
    t.route("/customers/me/accounts", fx("customer-accounts"));
    let k = c
        .check_key(crate::Exchange::Tastytrade, &tt_keys())
        .await
        .unwrap();
    assert!(!k.read_only);
    assert_eq!(k.codes(), [ProblemCode::CanTrade]);

    // A closed account, or one the grant does not reach, is not listed.
    let (c, t) = client();
    t.oauth(
        PROD_TOKEN,
        Ok(s(&["read"])),
        ScopeProbe::Refused("invalid_scope".into()),
    );
    t.route("/customers/me/accounts", fx("customer-accounts"));
    let k = c
        .check_key(
            crate::Exchange::Tastytrade,
            &keys("5WT00009", "cs", Some("rt")),
        )
        .await
        .unwrap();
    assert_eq!(k.codes(), [ProblemCode::AccountNotListed]);
    assert_eq!(k.problems[0].detail.as_deref(), Some("5WT00009"));

    // Not an account number: nothing is sent.
    let (c, t) = client();
    let e = c
        .check_key(
            crate::Exchange::Tastytrade,
            &keys("5WT/../x", "cs", Some("rt")),
        )
        .await
        .unwrap_err();
    assert!(e.to_string().contains("letters and digits"), "{e}");
    assert!(t.oauth_asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_sandbox_grant_is_found_and_read_from_the_sandbox() {
    let (c, t) = client();
    t.oauth(
        PROD_TOKEN,
        Err("the token endpoint refused the grant: HTTP 401 invalid_grant".into()),
        ScopeProbe::Unclear(401),
    );
    t.oauth(
        SANDBOX_TOKEN,
        Ok(s(&["read"])),
        ScopeProbe::Refused("invalid_scope".into()),
    );
    t.route("/customers/me/accounts", fx("customer-accounts"));
    let k = c
        .check_key(crate::Exchange::Tastytrade, &tt_keys())
        .await
        .unwrap();
    assert!(k.read_only);
    assert_eq!(k.account_kind, KIND_SANDBOX);
    assert_eq!(
        t.sent.lock().unwrap()[0].url,
        "https://api.cert.tastyworks.com/customers/me/accounts"
    );

    // Neither environment knows the grant: the production answer is the error.
    let (c, t) = client();
    t.oauth(
        PROD_TOKEN,
        Err("refused: invalid_grant".into()),
        ScopeProbe::Unclear(401),
    );
    t.oauth(
        SANDBOX_TOKEN,
        Err("refused: sandbox".into()),
        ScopeProbe::Unclear(401),
    );
    let e = c
        .check_key(crate::Exchange::Tastytrade, &tt_keys())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("invalid_grant"), "{e}");

    // Views of a sandbox account go to the sandbox.
    let (c, t) = client();
    t.route("/accounts/5WT00001/positions", fx("positions"));
    t.route("/accounts/5WT00001/orders/live", fx("orders-live"));
    c.tastytrade_view(&tt_keys(), KIND_SANDBOX, 3)
        .await
        .unwrap();
    assert!(t.sent.lock().unwrap().iter().all(|r| r
        .url
        .starts_with("https://api.cert.tastyworks.com/accounts/5WT00001/")));
}

#[tokio::test]
async fn view_equity_and_history_read_the_documented_endpoints() {
    let (c, t) = client();
    t.route("/accounts/5WT00001/positions", fx("positions"));
    t.route("/accounts/5WT00001/orders/live", fx("orders-live"));
    t.route("/accounts/5WT00001/balances", fx("balances"));
    t.route_query(
        "/accounts/5WT00001/transactions",
        "page-offset=0",
        fx("transactions-p0"),
    );
    t.route_query(
        "/accounts/5WT00001/transactions",
        "page-offset=1",
        fx("transactions-p1"),
    );
    let view = c.tastytrade_view(&tt_keys(), KIND, 3).await.unwrap();
    assert_eq!(view.positions.len(), 2);
    assert_eq!(view.stops.len(), 2);
    assert_eq!(view.orders.len(), 4);
    assert_eq!(
        c.tastytrade_equity(&tt_keys(), KIND).await.unwrap(),
        Some(32_550.5)
    );

    let mut book = Book::default();
    let fills = c
        .tastytrade_advance(&tt_keys(), KIND, &mut book, ms_of("2026-12-18T00:00:00Z"))
        .await
        .unwrap();
    assert_eq!(fills.len(), 4);
    let urls: Vec<String> = t
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.url.clone())
        .collect();
    let tx: Vec<&String> = urls
        .iter()
        .filter(|u| u.contains("/transactions"))
        .collect();
    assert_eq!(tx.len(), 2, "two pages: total-pages says so");
    assert!(
        tx[0].contains("sort=Asc")
            && tx[0].contains("type=Trade")
            && tx[0].contains("instrument-type=Equity")
    );
    assert!(
        !tx[0].contains("start-date"),
        "the first read takes the whole history"
    );
    assert!(urls
        .iter()
        .any(|u| u.ends_with("/positions?include-marks=true")));

    // The next read starts the day before the cursor; nothing is replayed twice.
    t.sent.lock().unwrap().clear();
    let again = c
        .tastytrade_advance(&tt_keys(), KIND, &mut book, ms_of("2026-12-18T00:00:00Z"))
        .await
        .unwrap();
    assert!(again.is_empty());
    assert!(t.sent.lock().unwrap()[0]
        .url
        .contains("start-date=2026-12-16"));
}

#[tokio::test]
async fn refusals_quote_the_error_code() {
    let (c, t) = client();
    t.route_status("/accounts/5WT00001/balances", 401, fx("error-401"));
    let e = c.tastytrade_equity(&tt_keys(), KIND).await.unwrap_err();
    assert!(
        e.to_string().contains("tastytrade HTTP 401 unauthorized"),
        "{e}"
    );
}
