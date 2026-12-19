//! Where alert text goes out: the one place the monitor (and the routes that test a channel) hand an alert to
//! delivery, so the notify wiring has a single seam to take over.

use crate::AppState;
use sealpilot_notify::{Channel, ChannelConfig, HttpChannel};

/// Send one message to every enabled channel and every browser that subscribed. Returns how many accepted it.
pub async fn deliver(state: &AppState, title: &str, text: &str) -> usize {
    let mut ok = 0;
    for (id, ch) in enabled_channels(state).await {
        match ch.send(title, text).await {
            Ok(()) => ok += 1,
            Err(e) => tracing::warn!("channel {id}: {e}"),
        }
    }
    ok + crate::push::send_to(state, None, title, text).await
}

async fn enabled_channels(state: &AppState) -> Vec<(i64, HttpChannel)> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, secret FROM channels WHERE enabled = 1")
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
    rows.into_iter()
        .filter_map(|(id, sealed)| {
            let plain = state.sealer.open(&format!("channel:{id}"), &sealed).ok()?;
            let cfg: ChannelConfig = serde_json::from_slice(&plain).ok()?;
            Some((id, HttpChannel::new(cfg)))
        })
        .collect()
}
