//! Reading the synced trade history. Downloading it is the `sync.history` plugin's job (through the kernel's
//! `TradeWriter`, see `plug::trade_writer`).

use crate::AppState;
use anyhow::Result;
use sealpilot_core::Trip;

pub async fn load_trips(state: &AppState, id: i64) -> Result<Vec<Trip>> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT data FROM trips WHERE account_id = ?")
        .bind(id)
        .fetch_all(&state.db)
        .await?;
    rows.iter().map(|d| Ok(serde_json::from_str(d)?)).collect()
}

/// All trades of all accounts, with their account id.
pub async fn load_all_trips(state: &AppState) -> Result<Vec<(i64, Trip)>> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT account_id, data FROM trips ORDER BY opened_ms")
            .fetch_all(&state.db)
            .await?;
    rows.into_iter()
        .map(|(a, d)| Ok((a, serde_json::from_str(&d)?)))
        .collect()
}
