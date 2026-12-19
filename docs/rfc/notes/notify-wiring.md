# How the `notify.*` plugins connect to the app (P2)

The eight notification channels are built-in plugins (`plugins/notify-*`, linked together by
`plugins/notify-all`), and the kernel facilities they need are described in
[kernel-notify-additions.md](kernel-notify-additions.md). This note records how the app (`crates/sealpilot`)
hands delivery over to them: what it links, which secrets it serves, which events it emits and which of its
routes become thin wrappers over plugin rpc.

**Status.** The plugins and the kernel side are implemented and tested. The app side below is the integration
design; until it is applied, the app still delivers through its own channel code (`monitor::deliver` with
`sealpilot_notify::HttpChannel` and `push::send_to`). Each step is safe on its own, and none moves data: the
plugins read the existing `channels`, `push_subscriptions` and `settings` rows in place, sealed exactly as the
app sealed them (contexts `channel:<id>`, `push:<id>`, `vapid`).

| plugin | crate | adopts | secret attached by the kernel as | rpc (`POST /api/p/<id>/rpc/<m>`) |
|---|---|---|---|---|
| `notify.telegram` | `plugins/notify-telegram` | `channels` rows `kind='telegram'` | URL path segment (`/bot{secret}/…`) | `test`, `channels`, `lookup` |
| `notify.discord` | `plugins/notify-discord` | `kind='discord'` | whole URL (host must be discord.com, discordapp.com, ptb./canary.discord.com) | `test`, `channels` |
| `notify.wecom` | `plugins/notify-wecom` | `kind='wecom'` | whole URL (qyapi.weixin.qq.com) | `test`, `channels` |
| `notify.serverchan` | `plugins/notify-serverchan` | `kind='serverchan'` | URL path segment | `test`, `channels` |
| `notify.pushplus` | `plugins/notify-pushplus` | `kind='pushplus'` | JSON body field `token` | `test`, `channels` |
| `notify.resend` | `plugins/notify-resend` | `kind='resend'` | `Authorization: Bearer` | `test`, `channels` |
| `notify.email` | `plugins/notify-email` | `kind='email'` | SMTP password, via the kernel SMTP facility | `test`, `channels` |
| `notify.webpush` | `plugins/notify-webpush` | `push_subscriptions`, `settings` row `vapid` | Web Push: kernel encrypts and signs | `test`, `channels`, `key` |

All of them are `default = "on"`, so once they are connected nothing changes for the owner until they turn one off.

## 1. Link the plugins

`crates/sealpilot/Cargo.toml`:

```toml
sealpilot-plugin-notify-all = { path = "../../plugins/notify-all" }
```

`crates/sealpilot/src/main.rs`, next to `use sealpilot_plugin_health_ios_shortcut as _;`:

```rust
use sealpilot_plugin_notify_all as _;
```

In `main`, before `plug::start`, call `sealpilot_plugin_notify_all::link();`. It references every plugin crate,
so their linkme `BUILTIN` entries survive linking. `cfg.include_builtin = true` (already set) picks them up. Do
**not** also pass `sealpilot_plugin_notify_all::plugins()` in `cfg.plugins`: a plugin registered twice is
rejected.

## 2. Secret backend: serve the adopted sealed rows

`crates/sealpilot/src/plug/adapters.rs`: add the app's sealer as a `SealOps`:

```rust
pub struct AppSealOps { pub cell: StateCell }
impl sealpilot_kernel::SealOps for AppSealOps {
    fn open(&self, context: &str, sealed: &str) -> anyhow::Result<Vec<u8>> {
        self.cell.get()?.sealer.open(context, sealed)
    }
    fn seal(&self, context: &str, plain: &[u8]) -> anyhow::Result<String> {
        self.cell.get()?.sealer.seal(context, plain)
    }
}
```

`crates/sealpilot/src/plug/mod.rs`, in `start`, wrap the existing backend:

```rust
cfg.secrets = Arc::new(sealpilot_kernel::SealedRows::new(
    db.clone(),
    Arc::new(adapters::AppSealOps { cell: cell.clone() }),
    Arc::new(adapters::SealedSecrets { cell: cell.clone() }),
));
```

`SealedRows` answers `adopted/…` refs (`adopted/channels/3/bot_token`, `adopted/push_subscriptions/5`,
`adopted/settings/vapid`). Everything else goes to `SealedSecrets` as before. The kernel checks row ownership
before it asks the backend. `KernelConfig::transport` and `KernelConfig::smtp` default to the real network:
leave them alone.

## 3. Tell the plugins when rows change

The plugins re-read their rows every 30 s (configurable: `refresh_secs`), and at once on `adopted.changed@1`. Emit
it after every write to an adopted table:

```rust
let _ = s.kernel.emit(sealpilot_kernel::AdoptedChanged { table: "channels".into() }).await;
```

- `api.rs`: after `add_channel`, `patch_channel` and `delete_channel` commit;
- `push.rs`: after `subscribe` and `remove` (`table: "push_subscriptions"`).

## 4. Alert delivery through the kernel Notifier

`crates/sealpilot/src/monitor.rs`: replace the body of `deliver`, and delete `enabled_channels` and the
`sealpilot_notify::{Channel, ChannelConfig, HttpChannel}` import:

```rust
/// Send one message to every enabled channel and subscribed device. Returns how many accepted it.
pub async fn deliver(state: &AppState, title: &str, text: &str) -> usize {
    let n = sealpilot_kernel::Notification {
        title: title.to_string(),
        body: text.to_string(),
        level: sealpilot_kernel::NotifyLevel::Alert,
        url: None,
        plugin: String::new(),
    };
    match state.kernel.notify(n).await {
        Ok(r) => {
            for (name, why) in &r.failed {
                tracing::warn!("channel {name}: {why}");
            }
            r.delivered.len()
        }
        Err(_) => 0, // no channel enabled
    }
}
```

`Kernel::notify` fans out to every `NotifyChannel` service at once, each under `Limits::listener_timeout`, so a
slow channel no longer holds up the others (before, they went one by one). The app is not a plugin, so it is
not rate-limited, the same as today. Plugins that notify (`ctx.notify()`) are limited to
`Limits::notify_per_hour`.

All the other callers of `deliver` stay as they are: `history_api.rs`, `ai/precedent.rs`, `ai/features.rs`,
and `monitor.rs` itself (reports, AI advice).

`crate::push::send_to(state, None, …)` is no longer called from `deliver`: browser push is
`notify.webpush`'s services now.

## 5. Channels API: delegate to the plugin rpc

Add a helper (e.g. in `api.rs`) that calls a plugin rpc through the kernel router, with no network hop:

```rust
async fn plugin_rpc(s: &AppState, plugin: &str, method: &str, body: Value) -> Result<Value, ApiError> {
    use tower::ServiceExt;
    let req = axum::http::Request::post(format!("/api/p/{plugin}/rpc/{method}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .map_err(|_| ApiError::internal())?;
    // The kernel router asks the app's AuthCheck; pass the caller's cookie on, or use a router built with
    // an allow-all check for this internal call.
    let resp = s.kernel.router().oneshot(req).await.map_err(|_| ApiError::internal())?;
    let status = resp.status();
    let bytes = http_body_util::BodyExt::collect(resp.into_body()).await.map_err(|_| ApiError::internal())?.to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if status == axum::http::StatusCode::NOT_FOUND {
        return Err(ApiError::new(StatusCode::CONFLICT, format!("the {plugin} plugin is off")));
    }
    if !status.is_success() {
        let why = v["error"].as_str().unwrap_or("the channel refused the message").to_string();
        return Err(ApiError::new(StatusCode::BAD_GATEWAY, why));
    }
    Ok(v)
}
```

(`Kernel::router` checks the session with the app's `SessionCheck`. For this internal call, either forward the
incoming request's `Cookie` header, or add a kernel-level `call_rpc`. A direct call that skips HTTP would be a
small kernel addition; it is not part of the kernel yet.)

Then:

- **`test_channel`**: `SELECT kind FROM channels WHERE id = ?`, then `plugin_rpc(&s, &format!("notify.{kind}"), "test", json!({"id": id}))`. Drop the sealer and `HttpChannel` code.
- **`telegram_lookup`**: `plugin_rpc(&s, "notify.telegram", "lookup", json!({"bot_token": b.bot_token}))`; the
  answer is `{"bot", "chats"}`, the same as today.
- **`add_channel`** (test before keeping, as today, and it works for every kind, including email with the
  owner's SMTP host):
  1. insert the row sealed as today, but with `enabled = 0`;
  2. `plugin_rpc(&s, &format!("notify.{kind}"), "test", json!({"id": id, "title": "SealPilot", "text": hello}))`;
     the plugin tests disabled rows by id;
  3. on success `UPDATE channels SET enabled = 1`, and on failure `DELETE` the row and answer 400 with
     "the test message did not go through, so nothing was saved: …";
  4. emit `adopted.changed@1`.

  `rpc/test` also takes `{"config": {...}}` for an unsaved config. The secrets go straight into kernel-held
  refs. That works for the HTTP kinds, but not for email: an unsaved SMTP host is the plugin's choice, not
  the owner's stored one, so the kernel would need a `net:` grant. The id flow above avoids the problem.
- **`patch_channel`** and **`delete_channel`**: unchanged, plus the event.
- **`list_channels`**: unchanged. Per-channel delivery status is in each plugin's `rpc/channels` if the page
  wants it.

## 6. Browser push

`crates/sealpilot/src/push.rs`:

- `public_key` → `plugin_rpc(&s, "notify.webpush", "key", json!({}))` (same `{"public_key"}` answer; the key is
  created on first use in the same `settings` row, sealed with context `vapid`). Then `vapid()` can go.
- `test` → `plugin_rpc(&s, "notify.webpush", "test", json!({"id": id}))`.
- `send_to` → delete it, after step 4 removed its last caller.
- `subscribe`, `list`, `remove` stay in the app (they write the adopted table), plus the event.
- Devices that unsubscribed (HTTP 404/410) are recorded by the plugin in `p_notify_webpush__gone(sub_id, at)`
  and left out. The adopted table is read-only to the plugin, so the app does the cleanup. For example, in
  `push::list` or daily: `DELETE FROM push_subscriptions WHERE id IN (SELECT sub_id FROM p_notify_webpush__gone)`,
  then `DELETE FROM p_notify_webpush__gone`, then emit the event.
- `AppState::push_http` is then unused.

Behaviour change: push endpoints must be on a known push service (`fcm.googleapis.com`,
`android.googleapis.com`, `updates.push.services.mozilla.com`, `web.push.apple.com`, `*.push.apple.com`,
`*.notify.windows.com`). Before, any https endpoint was accepted. Extend the manifest's `net` list if a browser
uses another service.

## 7. The web app and the demo mocks

The Channels page can keep calling the app routes (steps 5 and 6 keep their shapes). To call the plugins
directly later, the paths are `POST /api/p/notify.<kind>/rpc/{test,channels,lookup,key}`.

`web/src/demo/handler.ts`: mock the plugin rpc paths so the demo keeps working when the page switches:

```ts
case "POST /p/notify.telegram/rpc/lookup":
  throw new Refused(DEMO_NOTE);
case "POST /p/notify.webpush/rpc/key":
  return { public_key: "BDemoDemoDemo" };
```

plus a regex branch next to the existing `PATCH|DELETE /channels/\d+` one:

```ts
if (/^POST \/p\/notify\.[a-z]+\/rpc\/test$/.test(key)) return { ok: true };
if (/^POST \/p\/notify\.[a-z]+\/rpc\/channels$/.test(key)) {
  const kind = key.split(".")[1].split("/")[0];
  return channels.filter((c) => c.kind === kind).map((c) => ({ ...c, live: c.enabled, status: null }));
}
```

The plugin manager page needs nothing: the eight plugins are ordinary built-ins with a `config_schema`
(`min_level`, `include_title`, `refresh_secs`, Telegram's `silent`).

## 8. App tests to update

- `main.rs` `channel_secret_is_sealed_and_never_listed` builds the real app and adds a channel. After step 5 the
  test message goes through `notify.<kind>` and kernel egress. Point the test kernel at
  `sealpilot_kernel::testing::FakeTransport` (`KernelConfig::transport`) and a fake resolver, or keep asserting
  only that a failed test stores nothing.
- Any test that counted `deliver` results with real channels: delivery now needs the notify plugins enabled.
  With `autostart = false` the app enables them in `plug::ready` (they are `default = "on"`).

## What stays in `crates/notify`

`sealpilot-notify` is now the formatting library. `format::*`, `http_request`, `check_response` and
`email_message` are used by the plugins. `HttpChannel` and `web_push` still work and keep their tests, but the
app no longer calls them after steps 4 to 6. They can be removed once nothing else does.
