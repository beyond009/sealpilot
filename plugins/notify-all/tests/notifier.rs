//! Fan-out through the kernel Notifier: rate limits, and one channel's failure never blocks the others.

mod support;

use std::time::{Duration, Instant};

use sealpilot_kernel::testing::Reply;
use sealpilot_kernel::{KernelError, Notification, NotifyLevel};
use support::*;

#[tokio::test]
async fn the_notifier_rate_limits_each_sender() {
    let h = start_with(
        |l| l.notify_per_hour = 3,
        sealpilot_plugin_notify_all::plugins(),
    )
    .await;
    h.add_channel("phone", &configs()[0]).await;
    h.enable_all().await;
    for i in 0..3 {
        h.notify("SealPilot", &format!("alert {i}")).await.unwrap();
    }
    let e = h.notify("SealPilot", "one too many").await.unwrap_err();
    assert!(
        matches!(
            e.downcast_ref::<KernelError>(),
            Some(KernelError::RateLimited(_))
        ),
        "{e}"
    );
    assert_eq!(h.tk.transport.sent_to("api.telegram.org").len(), 3);
    // The app's own alerts are not a plugin's and are not limited.
    let r =
        h.tk.notify(Notification {
            title: "SealPilot".into(),
            body: "rule alert".into(),
            level: NotifyLevel::Alert,
            url: None,
            plugin: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(r.delivered.len(), 1);
}

#[tokio::test]
async fn one_failing_or_hanging_channel_does_not_block_the_others() {
    let h = start_with(
        |l| l.listener_timeout = Duration::from_millis(500),
        sealpilot_plugin_notify_all::plugins(),
    )
    .await;
    for c in configs() {
        h.add_channel("x", &c).await;
    }
    h.enable_all().await;
    // Discord refuses, WeCom hangs past the timeout, PushPlus answers 200 with an error code, email is down.
    h.tk.transport.reply(
        "discord.com",
        Reply {
            status: 500,
            body: r#"{"message":"boom"}"#.into(),
            ..Default::default()
        },
    );
    h.tk.transport.reply(
        "qyapi.weixin.qq.com",
        Reply {
            delay: Some(Duration::from_secs(30)),
            ..Default::default()
        },
    );
    h.tk.transport.reply(
        "www.pushplus.plus",
        Reply {
            body: r#"{"code":999,"msg":"bad token"}"#.into(),
            ..Default::default()
        },
    );
    *h.tk.smtp.fail.lock().unwrap() = Some("connection refused".into());
    let t0 = Instant::now();
    let r = h.notify("SealPilot", "x").await.unwrap();
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    let mut ok: Vec<&str> = r
        .delivered
        .iter()
        .map(|n| n.split(':').next().unwrap())
        .collect();
    ok.sort();
    assert_eq!(
        ok,
        vec!["notify.resend", "notify.serverchan", "notify.telegram"]
    );
    let mut bad: Vec<&str> = r
        .failed
        .iter()
        .map(|(n, _)| n.split(':').next().unwrap())
        .collect();
    bad.sort();
    assert_eq!(
        bad,
        vec![
            "notify.discord",
            "notify.email",
            "notify.pushplus",
            "notify.wecom"
        ]
    );
    let why = |p: &str| {
        r.failed
            .iter()
            .find(|(n, _)| n.starts_with(p))
            .unwrap()
            .1
            .clone()
    };
    assert!(
        why("notify.discord").contains("HTTP 500 boom"),
        "{}",
        why("notify.discord")
    );
    assert!(
        why("notify.wecom").contains("timed out")
            || why("notify.wecom").to_lowercase().contains("timeout"),
        "{}",
        why("notify.wecom")
    );

    // The outcome is in each plugin's own status table.
    let (_, v) = h
        .rpc("POST", "/api/p/notify.discord/rpc/channels", None)
        .await;
    assert!(
        v[0]["status"]["last_error"]
            .as_str()
            .unwrap()
            .contains("HTTP 500"),
        "{v}"
    );
    let (_, v) = h
        .rpc("POST", "/api/p/notify.telegram/rpc/channels", None)
        .await;
    assert!(v[0]["status"]["last_ok_at"].is_i64(), "{v}");
    assert!(v[0]["status"]["last_error"].is_null());

    // A plugin that keeps failing is not disabled by delivery errors; it keeps delivering when the service recovers.
    h.tk.transport.reply("discord.com", Reply::default());
    let r = h.notify("SealPilot", "y").await.unwrap();
    assert!(r.delivered.iter().any(|n| n.starts_with("notify.discord")));
}
