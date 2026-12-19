//! The random-entry benchmark's results, as the live monitor's trial line reads them until it is wired to
//! `sealpilot.trial` (docs/rfc/notes/trial-wiring.md). The benchmark itself is `sealpilot.bench`.

use crate::AppState;
use sealpilot_core::trial::Bench;

pub async fn load(s: &AppState) -> Bench {
    let rows: Vec<(i64, String, Option<f64>)> =
        sqlx::query_as("SELECT account_id, trip_key, control FROM trade_benchmarks")
            .fetch_all(&s.db)
            .await
            .unwrap_or_default();
    rows.into_iter().map(|(a, k, c)| ((a, k), c)).collect()
}
