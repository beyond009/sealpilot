//! The replay of an account's fills ([`Book`]) for venues whose fills carry no realized result: Coinbase and
//! tastytrade. The book is kept in the plugin's key-value store (`<exchange>/book/<account>`) so each closing fill
//! gets its result once, across restarts. One replay per adapter runs at a time.

use sealpilot_core::Fill;
use sealpilot_exchange::book::Book;
use sealpilot_exchange::{Exchange, ExchangeError, Keys};
use sealpilot_kernel::exchange::{AdapterError, ExchangeAccount, HistoryBatch, HistoryCursor};
use sealpilot_kernel::Result;

use crate::{adapter_err, fills_of, Adapter};

fn key(ex: Exchange, account: i64) -> String {
    format!("{}/book/{account}", ex.as_str())
}

async fn load(ad: &Adapter, account: i64) -> Result<Book> {
    Ok(ad
        .ctx
        .kv()
        .get(&key(ad.exchange, account))
        .await?
        .unwrap_or_default())
}

/// Reads the venue's fills after the book's cursor and replays them.
async fn read_new(
    ad: &Adapter,
    a: &ExchangeAccount,
    k: &dyn Keys,
    book: &mut Book,
    now_ms: i64,
) -> std::result::Result<Vec<Fill>, ExchangeError> {
    match ad.exchange {
        Exchange::Coinbase => ad.client.coinbase_advance(k, book, now_ms).await,
        Exchange::Tastytrade => ad.client.tastytrade_advance(k, &a.kind, book, now_ms).await,
        _ => Err(ExchangeError::Missing("a fill replay for this exchange")),
    }
}

fn what(ex: Exchange) -> &'static str {
    match ex {
        Exchange::Tastytrade => "tastytrade transactions",
        _ => "Coinbase fills",
    }
}

/// Reads the account's new fills, replays them and keeps the book.
pub(crate) async fn advance(
    ad: &Adapter,
    a: &ExchangeAccount,
    k: &dyn Keys,
    now_ms: i64,
) -> Result<Book> {
    let _one = ad.book_lock.lock().await;
    let mut book = load(ad, a.id).await?;
    read_new(ad, a, k, &mut book, now_ms)
        .await
        .map_err(adapter_err)?;
    ad.ctx.kv().set(&key(ad.exchange, a.id), &book).await?;
    Ok(book)
}

/// The replayed fills not yet handed to the history store. If the store lacks fills handed before, the replay
/// starts over from the first fill (the store skips the ones it has).
pub(crate) async fn history(
    ad: &Adapter,
    a: &ExchangeAccount,
    k: &dyn Keys,
    cur: &HistoryCursor,
    now_ms: i64,
) -> Result<HistoryBatch> {
    if !matches!(ad.exchange, Exchange::Coinbase | Exchange::Tastytrade) {
        return Err(AdapterError::Unsupported("a fill replay".into()).into());
    }
    let _one = ad.book_lock.lock().await;
    let mut book = load(ad, a.id).await?;
    if book.needs_restart(cur.last_fill_ms) {
        book = Book::default();
    }
    read_new(ad, a, k, &mut book, now_ms)
        .await
        .map_err(|e| adapter_err(e).context(what(ad.exchange)))?;
    let fills = book.hand_over();
    ad.ctx.kv().set(&key(ad.exchange, a.id), &book).await?;
    Ok(HistoryBatch {
        fills: fills_of(&fills)?,
        income: Vec::new(),
        trips: Vec::new(),
        source: "fills".into(),
        income_cursor: None,
    })
}
