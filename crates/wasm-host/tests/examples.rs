//! The example plugins under plugins-examples/ work end to end.

mod common;

use common::*;
use sealpilot_wasm_host::{
    Call, EventEnvelope, HostError, HttpRequest, Method, Notification, PluginError, PluginSpec,
    Reply, RouteKind, Severity, World,
};

#[tokio::test]
async fn analyzer_computes_stats_serves_a_route_and_counts_events() {
    let (host, mock) = host();
    let report = host
        .load(
            PluginSpec::new("acme.stats")
                .grants(grants(&["read:trades", "route:api"]))
                .world(World::Analyzer),
            fixture("acme-stats"),
        )
        .await
        .unwrap();
    assert_eq!(report.world, World::Analyzer);

    let out = analyze(&host, "acme.stats", r#"{"days": 30}"#)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["total"]["trades"], 4);
    assert_eq!(v["total"]["wins"], 2);
    assert_eq!(v["total"]["net"], 5.0);
    assert_eq!(v["total"]["profit_factor"], 1.5);
    assert_eq!(v["total"]["max_drawdown"], 10.0);
    assert_eq!(v["by_base"]["ETH"]["trades"], 2);
    assert_eq!(v["from_ms"], 1_700_000_000_000i64 - 30 * 86_400_000);
    assert_eq!(
        mock.scopes.lock().unwrap()[0].1.from_ms,
        Some(1_700_000_000_000 - 30 * 86_400_000)
    );

    let ev = EventEnvelope {
        name: "trade.closed".into(),
        version: 1,
        seq: Some(7),
        ts_ms: 1,
        payload: "{}".into(),
    };
    for _ in 0..2 {
        host.run("acme.stats", Call::Event(ev.clone()))
            .await
            .unwrap();
    }

    let req = HttpRequest {
        method: Method::Get,
        url: "/stats?days=0".into(),
        headers: vec![],
        body: vec![],
    };
    let reply = host
        .run(
            "acme.stats",
            Call::Handle {
                route: RouteKind::Api,
                request: req.clone(),
            },
        )
        .await
        .unwrap();
    let Reply::Response(resp) = reply else {
        panic!()
    };
    assert_eq!(resp.status, 200);
    let v: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["closed_seen"], 2);
    assert_eq!(v["from_ms"], serde_json::Value::Null);

    let bad = HttpRequest {
        url: "/stats?days=x".into(),
        ..req
    };
    let err = host
        .run(
            "acme.stats",
            Call::Handle {
                route: RouteKind::Api,
                request: bad,
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, HostError::Plugin(PluginError::Invalid(_))),
        "{err:?}"
    );

    // Config is checked by the plugin on every call.
    host.configure("acme.stats", r#"{"days": 99999}"#).unwrap();
    let err = analyze(&host, "acme.stats", "{}").await.unwrap_err();
    assert!(
        matches!(err, HostError::Plugin(PluginError::Invalid(_))),
        "{err:?}"
    );
    host.configure("acme.stats", r#"{"bogus": 1}"#).unwrap();
    assert!(analyze(&host, "acme.stats", "{}").await.is_err());
    host.configure("acme.stats", "{}").unwrap();
    analyze(&host, "acme.stats", "{}").await.unwrap();
}

#[tokio::test]
async fn channel_formats_and_sends_through_http_fetch() {
    let (host, mock) = host();
    host.load(
        PluginSpec::new("acme.ntfy")
            .grants(grants(&["net:ntfy.sh"]))
            .config(r#"{"topic": "sealpilot_alerts_x7"}"#)
            .world(World::Channel),
        fixture("acme-ntfy"),
    )
    .await
    .unwrap();
    let n = Notification {
        title: "Stop missed\r\nX-Evil: 1".into(),
        body: "BTC long has no stop".into(),
        severity: Severity::Critical,
        link: Some("https://sealpilot.example/live".into()),
        tag: None,
    };
    let reply = host
        .run("acme.ntfy", Call::Deliver(n.clone()))
        .await
        .unwrap();
    assert!(matches!(reply, Reply::Unit));
    {
        let fetches = mock.fetches.lock().unwrap();
        let (plugin, req) = &fetches[0];
        assert_eq!(plugin, "acme.ntfy");
        assert_eq!(req.method, Method::Post);
        assert_eq!(req.url, "https://ntfy.sh/sealpilot_alerts_x7");
        assert_eq!(req.body, b"BTC long has no stop");
        let header = |name: &str| {
            req.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(header("title"), Some("Stop missed  X-Evil: 1"));
        assert_eq!(header("priority"), Some("5"));
        assert_eq!(header("click"), Some("https://sealpilot.example/live"));
    }

    // Pointed at a server it holds no grant for, the same plugin is stopped.
    host.configure(
        "acme.ntfy",
        r#"{"server": "https://ntfy.example.org", "topic": "t"}"#,
    )
    .unwrap();
    let err = host.run("acme.ntfy", Call::Deliver(n)).await.unwrap_err();
    assert!(
        matches!(&err, HostError::PermissionDenied { needed, .. } if needed == "net:ntfy.example.org"),
        "{err:?}"
    );
    assert_eq!(mock.fetches.lock().unwrap().len(), 1);
}
