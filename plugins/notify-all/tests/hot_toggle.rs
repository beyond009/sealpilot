//! P2 acceptance: channels hot-toggle with no data migration.

mod support;

use std::time::Duration;

use sealpilot_kernel::testing::eventually;
use sealpilot_kernel::{AdoptedChanged, PluginState};
use serde_json::json;
use support::*;

#[tokio::test]
async fn disabling_a_channel_plugin_takes_effect_on_the_next_alert_and_reenabling_restores_it() {
    let h = start().await;
    let tg = h.add_channel("phone", &configs()[0]).await;
    let dc = h.add_channel("desk", &configs()[1]).await;
    h.enable_all().await;
    let before = h.app_rows().await;
    let tg_name = format!("notify.telegram:{tg}");
    let dc_name = format!("notify.discord:{dc}");
    assert_eq!(h.services(), vec![dc_name.clone(), tg_name.clone()]);

    let r = h.notify("SealPilot", "first").await.unwrap();
    assert_eq!(r.delivered.len(), 2, "{r:?}");

    // Off: the services go at once, with everything else the plugin registered.
    h.tk.disable("notify.telegram").await.unwrap();
    assert_eq!(h.services(), vec![dc_name.clone()]);
    assert!(
        h.tk.quiescent(|tk| tk.footprint("notify.telegram").is_empty())
            .await
    );
    h.tk.transport.clear();
    let r = h.notify("SealPilot", "second").await.unwrap();
    assert_eq!(r.delivered, vec![dc_name.clone()]);
    assert!(r.failed.is_empty());
    assert!(h.tk.transport.sent_to("api.telegram.org").is_empty());
    assert_eq!(h.tk.transport.sent_to("discord.com").len(), 1);
    let (st, _) = h
        .rpc(
            "POST",
            "/api/p/notify.telegram/rpc/test",
            Some(json!({"id": tg})),
        )
        .await;
    assert_eq!(st, 404, "its routes are gone too");

    // On again: same kernel, no restart, same rows.
    h.tk.enable("notify.telegram").await.unwrap();
    assert_eq!(h.tk.state_of("notify.telegram"), Some(PluginState::Active));
    assert_eq!(h.services(), vec![dc_name.clone(), tg_name.clone()]);
    h.tk.transport.clear();
    let r = h.notify("SealPilot", "third").await.unwrap();
    assert_eq!(r.delivered.len(), 2, "{r:?}");
    assert_eq!(h.tk.transport.sent_to("api.telegram.org").len(), 1);

    // Several rounds, and the app's rows never changed.
    for _ in 0..3 {
        h.tk.disable("notify.telegram").await.unwrap();
        h.tk.enable("notify.telegram").await.unwrap();
    }
    assert_eq!(h.services(), vec![dc_name, tg_name]);
    assert_eq!(
        h.app_rows().await,
        before,
        "no data was migrated or changed"
    );
}

#[tokio::test]
async fn rows_added_toggled_and_removed_by_the_app_are_followed() {
    let h = start().await;
    h.enable_all().await;
    assert!(h.services().is_empty());
    assert!(h.notify("SealPilot", "x").await.is_err(), "no channel yet");

    let tg = h.add_channel("phone", &configs()[0]).await;
    h.tk.emit(AdoptedChanged {
        table: "channels".into(),
    })
    .await
    .unwrap();
    let name = format!("notify.telegram:{tg}");
    assert!(
        eventually(Duration::from_secs(2), || h.services()
            == vec![name.clone()])
        .await
    );

    // The app's per-channel switch (PATCH /api/channels/{id}).
    sqlx::query("UPDATE channels SET enabled = 0 WHERE id = ?")
        .bind(tg)
        .execute(h.tk.pool())
        .await
        .unwrap();
    h.tk.emit(AdoptedChanged {
        table: "channels".into(),
    })
    .await
    .unwrap();
    assert!(eventually(Duration::from_secs(2), || h.services().is_empty()).await);
    // A disabled channel can still be tested by id.
    let (st, v) = h
        .rpc(
            "POST",
            "/api/p/notify.telegram/rpc/test",
            Some(json!({"id": tg})),
        )
        .await;
    assert_eq!(st, 200, "{v}");

    sqlx::query("UPDATE channels SET enabled = 1 WHERE id = ?")
        .bind(tg)
        .execute(h.tk.pool())
        .await
        .unwrap();
    h.tk.emit(AdoptedChanged {
        table: "channels".into(),
    })
    .await
    .unwrap();
    assert!(
        eventually(Duration::from_secs(2), || h.services()
            == vec![name.clone()])
        .await
    );

    sqlx::query("DELETE FROM channels WHERE id = ?")
        .bind(tg)
        .execute(h.tk.pool())
        .await
        .unwrap();
    h.tk.emit(AdoptedChanged {
        table: "channels".into(),
    })
    .await
    .unwrap();
    assert!(eventually(Duration::from_secs(2), || h.services().is_empty()).await);
}

#[tokio::test]
async fn rows_changed_without_an_event_are_picked_up_by_the_periodic_check() {
    let h = start().await;
    h.enable_all().await;
    h.tk.configure("notify.discord", json!({"refresh_secs": 1}))
        .await
        .unwrap();
    let id = h.add_channel("desk", &configs()[1]).await;
    assert!(h.services().is_empty());
    assert!(
        eventually(Duration::from_secs(4), || h.services()
            == vec![format!("notify.discord:{id}")])
        .await,
        "{:?}",
        h.services()
    );
}
