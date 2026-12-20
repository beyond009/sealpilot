//! The replay of a Coinbase account's fills ([`Book`]), kept in the plugin's key-value store so each closing
//! fill gets its result once, across restarts. One replay per adapter runs at a time.

use sealpilot_exchange::coinbase::Book;
use sealpilot_exchange::Keys;
use sealpilot_kernel::exchange::{ExchangeAccount, HistoryBatch, HistoryCursor};
use sealpilot_kernel::Result;

use crate::{adapter_err, fills_of, Adapter};

fn key(account: i64) -> String {
    format!("coinbase/book/{account}")
}

async fn load(ad: &Adapter, account: i64) -> Result<Book> {
    Ok(ad.ctx.kv().get(&key(account)).await?.unwrap_or_default())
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
    ad.client
        .coinbase_advance(k, &mut book, now_ms)
        .await
        .map_err(adapter_err)?;
    ad.ctx.kv().set(&key(a.id), &book).await?;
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
    let _one = ad.book_lock.lock().await;
    let mut book = load(ad, a.id).await?;
    if book.needs_restart(cur.last_fill_ms) {
        book = Book::default();
    }
    ad.client
        .coinbase_advance(k, &mut book, now_ms)
        .await
        .map_err(|e| adapter_err(e).context("Coinbase fills"))?;
    let fills = book.hand_over();
    ad.ctx.kv().set(&key(a.id), &book).await?;
    Ok(HistoryBatch {
        fills: fills_of(&fills)?,
        income: Vec::new(),
        trips: Vec::new(),
        source: "fills".into(),
        income_cursor: None,
    })
}
