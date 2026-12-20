# RFC 0001: SealPilot as a small kernel plus plugins

- Status: **accepted** (2026-12-19). Implementation is under way; the phases are in §13.
- Decisions:
  - an open plugin marketplace, listed after a review on GitHub;
  - plugins may ship UI code, written the DeepSeek Harness way; third-party UI runs in a sandbox;
  - the rules engine is a plugin, and the official `rules.core` is the default.
- This file is the contract. Implementation records for individual areas are in [`notes/`](notes/).
- In this document the *owner* is the person who runs a SealPilot instance.

## 1. Goals and non-goals

Goals:

1. Every feature is a plugin: exchanges, rules, notifications, journal, trial, benchmarks, model providers, every AI feature, MCP and health. The kernel keeps only what every plugin shares: identity, secrets, storage, the trade data plane, events, permissions and audit.
2. Turning a plugin on or off needs no restart. Everything a plugin registers is an *effect* that is undone when it stops (Cordis semantics).
3. One permission model for three hosts:
   - built-in Rust;
   - WASM components (wasmtime, Component Model, no WASI);
   - external processes (JSON-RPC or MCP).
4. Secrets never enter a plugin. Every model request passes the kernel's privacy filter. The kernel has no order-placing API at all.
5. An open marketplace:
   - a PR to the marketplace repo, pinned to a source SHA;
   - a CI rebuild and checks, then human review; only the marketplace maintainers merge;
   - signed (ed25519) with a GitHub build attestation;
   - installed only after hash, signature and permission checks.
6. Plugin UI written like DeepSeek Harness: a browser-side `apply(ctx)`, slots, `ctx.remote`. Official plugins run in the page. Third-party plugins run in a sandboxed opaque-origin iframe with the same `ctx` shape, behind a permission-checked bridge.

Non-goals:

- Loading Rust dynamic libraries (`dlopen`): there is no stable ABI, and a crash cannot be contained.
- Depending on DeepSeek Harness or Cordis code. We copy the semantics, not the packages. cordis-core rules out serde and tokio time.
- Order placement. No capability, no service, ever.

## 2. Layout

```
crates/kernel        sealpilot-kernel     Ctx, effects, services, events, registry, storage, permissions, audit
crates/wasm-host     sealpilot-wasm-host  wasmtime host for WIT world sealpilot:plugin, limits, bridge to kernel
crates/plugin-guest  sealpilot-plugin     guest SDK for WASM plugin authors (wit-bindgen + macros)
crates/sp-plugin     sp-plugin            CLI: new / build / test / pack / sign / verify
wit/                 sealpilot:plugin@0.1.0 WIT package
plugins/<id>/        built-in plugins (Rust crates + client/ + plugin.toml), migrated feature by feature
web/packages/plugin-client  @sealpilot/plugin-client  definePlugin, slots, ctx, iframe host + bridge
web/packages/ui      @sealpilot/ui        shared components and design tokens (host and sandbox)
market/              template for the marketplace repo (CI, schema, review checklist)
```

`crates/sealpilot` becomes the *app*. It builds the kernel, registers built-in plugins through `linkme`, mounts HTTP and serves the web bundle.

## 3. Kernel API (Rust, v1)

The names are binding, and the details may be refined in review.

```rust
pub trait Plugin: Send + Sync + 'static {
    fn manifest(&self) -> &'static Manifest;            // parsed from plugin.toml at build time
    fn apply<'a>(&'a self, ctx: Ctx, config: serde_json::Value) -> BoxFuture<'a, Result<()>>;
}

#[linkme::distributed_slice]
pub static BUILTIN: [fn() -> Box<dyn Plugin>];

pub struct Kernel { /* registry, services, bus, storage, vault, audit */ }
impl Kernel {
    pub async fn start(cfg: KernelConfig) -> Result<Arc<Kernel>>;
    pub async fn enable(&self, id: &str) -> Result<()>;
    pub async fn disable(&self, id: &str) -> Result<()>;
    pub async fn configure(&self, id: &str, config: Value) -> Result<()>;  // fork again on change
    pub fn status(&self) -> Vec<PluginStatus>;
    pub fn router(&self) -> axum::Router;               // live router; routes added/removed by effects
}

#[derive(Clone)]
pub struct Ctx { /* plugin id, scope (effect tree node), kernel handle, granted permissions */ }
impl Ctx {
    pub fn id(&self) -> &str;
    // effects: everything below records an undo on this scope
    pub fn effect<T: Send + 'static>(&self, start: impl FnOnce() -> Result<T>, stop: impl FnOnce(T) + Send + 'static) -> Result<()>;
    pub fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static);     // aborted on dispose
    pub fn every(&self, period: Duration, f: impl Fn(Ctx) -> BoxFuture<'static, ()> + Send + Sync + 'static);
    pub fn route(&self, r: axum::Router<()>) -> Result<()>;  // mounted at /api/p/<id>/ (session auth by kernel)
    pub fn hook(&self, r: axum::Router<()>, limits: HookLimits) -> Result<()>; // /hook/<id>/ (token, body cap, rate)
    // services
    pub fn provide<S: ?Sized + Service>(&self, name: &str, svc: Arc<S>) -> Result<()>;
    pub fn get<S: ?Sized + Service>(&self) -> Option<Arc<S>>;           // default provider
    pub fn get_named<S: ?Sized + Service>(&self, name: &str) -> Option<Arc<S>>;
    pub fn all<S: ?Sized + Service>(&self) -> Vec<(String, Arc<S>)>;
    // events
    pub fn on<E: Event>(&self, f: impl Fn(Ctx, Arc<E>) -> BoxFuture<'static, ()> + Send + Sync + 'static) -> Result<()>;
    pub fn waterfall<E: Waterfall>(&self, prio: i32, f: impl WaterfallFn<E>) -> Result<()>;
    pub fn answer<Q: Query>(&self, prio: i32, f: impl Fn(Ctx, Arc<Q>) -> BoxFuture<'static, Option<Q::Answer>> + Send + Sync + 'static) -> Result<()>;
    pub async fn emit<E: Event>(&self, ev: E) -> Result<()>;               // durable if E::DURABLE
    pub async fn run_waterfall<E: Waterfall>(&self, v: E) -> Result<E>;
    pub async fn ask<Q: Query>(&self, q: Q) -> Result<Option<Q::Answer>>;  // bail
    // kernel facilities (each checks the plugin's grants)
    pub fn db(&self) -> PluginDb;         // own tables p_<id>_*, own migrations
    pub fn kv(&self) -> Kv;
    pub fn http(&self) -> EgressClient;   // https only, manifest hosts only, no private IPs
    pub fn vault(&self) -> VaultHandle;   // SecretRef handles + sign_* ops; never plaintext
    pub fn llm(&self) -> LlmGateway;      // privacy filter, audit, limits, streaming
    pub fn notify(&self) -> Notifier;     // fan-out to notify.* providers, rate-limited
    pub fn audit(&self) -> Audit;
}
```

Lifecycle: `Discovered → Resolved → Waiting(services) → Active ⇄ Reconfiguring → Stopped | Failed{reason}`.

- `apply` runs inside `catch_unwind` on its own task. A panic marks the plugin `Failed` and disposes its scope.
- Three failures within ten minutes auto-disable the plugin.
- `inject.required` gates activation. When a required service disappears, the dependent plugin goes back to `Waiting`, with its effects disposed. It re-applies when the service returns.
- Effects form a tree. Dispose runs children LIFO, then the parent. A failing undo is logged, and the dispose continues.

Event delivery:

- `emit` or `parallel` broadcast; each listener runs on its own task with a timeout.
- `waterfall`: ordered by `prio`; each listener gets `next`.
- `ask` (bail): ordered by `prio`; the first `Some` wins.

Durable events are appended to `kernel_event_log(seq, ts, type, version, payload)`. Each subscriber has a cursor in `kernel_event_cursor(plugin, type, seq)`, so a newly enabled plugin may `replay` from 0.

## 4. Manifest (`plugin.toml`)

```toml
id = "ai.mind"                 # [a-z0-9]+(\.[a-z0-9-]+)+ ; reserved prefixes for official only:
                               # sealpilot. exchange. llm. notify. rules. ai. journal. kernel.
                               # health. mcp. sync. trial. bench. import. export.
name = { zh = "心态", en = "State of mind" }
description = { zh = "…", en = "…" }
version = "1.3.0"
api = "1"                      # kernel API major
kind = "builtin"               # builtin | wasm | process
default = "off"                # off | on
license = "MIT"                # OSI id, required for marketplace
repository = "https://github.com/…"

[inject]
required = ["trades", "llm"]
optional = ["health"]

[permissions]
read   = ["trades", "tags", "notes", "health"]       # see §5
write  = []
llm    = { use = true, purpose = { zh = "…", en = "…" } }
notify = false
net    = []                                          # ["api.example.com"]
secrets = []                                         # ["sign:exchange"], ["llm"]
routes = ["api"]                                     # api | hook
ui     = ["ai.tab", "live.banner", "settings.section"]

[events]
listen = ["trade.closed@1", "day.closed@1"]
emit   = ["checkin.saved@1"]
waterfall = []
answer = []

[provides]
services = []                  # ["notify:telegram"]; a bare "notify" means "notify:<own id>:*" only (§7)

[storage]
migrations = "migrations"      # files NNNN_name.sql, tables must be p_ai_mind_*; NNNN_name.down.sql undoes one (§11)
adopt = []                     # existing app tables, official plugins only (§11)

[secrets]                      # with a row-owned adopted table (channels): which fields of the sealed value
fields = ["bot_token"]         #   the kernel attaches but never hands out, and which the plugin may read;
public = ["chat_id"]           #   every other field is refused. Public names may not contain token, password,
                               #   secret, key, webhook, url, auth, cookie, session, credential or private.

[client]
entry = "client/index.tsx"     # optional browser part
```

## 5. Permissions (grammar `kind:object[{filter}]`)

| permission | grants | risk |
|---|---|---|
| `read:trades{accounts=[..]}` | trips, fills, live positions (labels replaced unless `read:accounts.labels`) | medium |
| `read:notes` `read:tags` `read:plans` `read:health` `read:checkins` `read:rules` | journal and state data | medium |
| `read:accounts` / `read:accounts.labels` | account list / real labels | medium / high |
| `write:rules` | propose → owner confirms → applied; every change notified and revertible | high |
| `write:notes` `write:plans` | write journal data | medium |
| `write:health` | with `read:health`: set up and cut off a health source's link (`health.link`), optionally deleting its days | medium |
| `secrets:sign:exchange` | kernel signs with the account key (HMAC-SHA256, Ed25519, EIP-712), or attaches it (a header; an OAuth access token it mints from the stored refresh token) | high |
| `secrets:llm` | provider plugins only: the gateway attaches the key | high |
| `llm:use` | requests through the gateway (privacy filter always on) | medium |
| `notify:send` | push to the owner, rate-limited | low |
| `net:<host>` | https egress to that host; private and loopback IPs refused after DNS | high |
| `route:api` / `route:hook` | mount authed API / public hook (token, body cap, rate) | medium / high |
| `ui:<slot>` | contribute to that slot | low |

There is no `trade:*` permission. The kernel exposes no order API.

A filtered `read:trades{accounts=[..]}` narrows events the same way as reads: a plugin hears `fill`,
`trade.*` and `rule.broken` only for its accounts, and never one without an account (§6).

Secrets the kernel places into a request (header, URL, path segment, JSON field) live in zeroized buffers: the
built JSON body and the header value are wiped when the request is dropped, and the transport frees the body
through the same owner.

`SecretPlacement::OAuth2Bearer(grant)`: the request's secret is an OAuth 2.0 refresh token (RFC 6749 §6). The kernel
posts it, with the grant's client secret (also a vault reference), to the grant's token URL (a manifest host),
caches the access token in memory per plugin, grant and secret value until shortly before it expires, and attaches
it as `Authorization: Bearer`. A 401 drops the cached token and a GET is tried once more. The plugin never holds
the refresh token, the client secret or the access token; answers that echo any of them are scrubbed. For
read-only checks, `VaultHandle::oauth2_scopes` reports the scopes of a fresh token (the answer's `scope`, else the
JWT's `scope`/`scp` claim) and `VaultHandle::oauth2_probe` asks for a token with a narrower scope and reports
only whether it was issued, refused (with the OAuth error code) or neither.

## 6. Events v1

Durable events are marked D.

| event | payload | mode |
|---|---|---|
| `fill@1` (D) | account, inst, side, px, qty, fee, ts, trade_id | emit |
| `trade.opened@1` (D) | account, key, base, dir, opened_ms, entry_px, qty, notional, leverage | emit |
| `trade.updated@1` | account, key, qty, avg_px, upl | emit |
| `trade.closed@1` (D) | account, key, Trip | emit |
| `rule.broken@1` (D) | account, key?, rule id, severity, message | emit |
| `day.closed@1` (D) | local day, tz | emit |
| `checkin.saved@1` (D) | day | emit |
| `health.day@1` (D) | day | emit |
| `note.saved@1` (D) | account, key, removed (`journal.notes`; listening needs `read:trades` and `read:notes`) | emit |
| `plan.saved@1` (D) | account, base, dir, opened_ms, removed (`journal.plans`; needs `read:trades` and `read:plans`) | emit |
| `settings.changed@1` | plugin id | emit |
| `alert.render@1` | alert text, lang, context | waterfall |
| `llm.request@1` | messages, tools, purpose, plugin | waterfall (kernel privacy filter fixed last) |
| `trade.stop_price@1` | account, key, opened_ms, base?, dir? (the last two added additively; plans answer only with them) | ask (journal 10, plans 20, monitor cover 30; a note's stop wins) |

Browser parts hear events over one stream per page, `GET /api/kernel/events`. Each event carries
`to: [plugin ids]`: the enabled plugins with a browser part that listen to it and whose grants cover it, by the
same check as server-side listeners (`Kernel::may_receive`, `may_hear`). The host gives a plugin only the events
addressed to it, without the `to` list; an event addressed to nobody is not sent. Account labels are stripped
before sending, as everywhere else. One stream rather than one per plugin keeps under the browser's
six-connections-per-host limit.

## 7. Services v1

- `TradeStore` (kernel): trips, fills, funding/income rows, live state, read-only, filtered by grants.
- `AccountStore` (kernel).
- `ExchangeAdapter` (`exchange.*`): connect, stream, history; signing through the vault.
- `RuleEngine` (`rules.*`): evaluate, `RuleSet@1` schema.
- `NotifyChannel` (`notify.*`).
- `LlmProvider` (`llm.*`).
- `NoteStore` (kind `notes`, `journal.notes`) and `PlanStore` (kind `plans`, `journal.plans`). Plugins read them only through `Ctx::journal()`, which applies the grants and masks labels; `ctx.get` refuses both kinds. While a journal plugin is off its part of the facade reads as empty and `Journal::status()` says which part is off.
- `JournalStore` (the app): the stops the monitor saw, the rule settings, the alerts and the live view, until their plugins take them over.
- `HealthStore` (`health.*`).
- `HealthLink` (`health.link.*`): a health source's link (state, new token, check, disconnect). Injecting it
  needs `read:health` and `write:health` (`WRITE_SERVICES`); a denied injection is audited. ai.mind's iPhone
  Health card reaches it through ai.mind's own routes, not the app's `/api/health`.

A provider names what it provides as `kind:name`. For namespaced kinds (`notify`) a bare kind in
`[provides] services` allows only `notify:<plugin id>:<name>`, so one channel plugin cannot stand in for
another's name. Other bare kinds still allow any name.

A seam needs a definition, a provider and a consumer. Without all three, keep it a private function.

## 8. UI slots v1

`nav.page`, `ai.tab`, `dashboard.card`, `trade.panel`, `live.banner`, `live.action`, `live.position`, `live.section`, `settings.section`, `plugins.detail.section`, `plugins.detail.badge`, `alert.action`, `accounts.exchange` (added with the exchange plugins).

Props the page passes (functions reach in-page plugins only; a sandbox frame gets the JSON part):

| slot | where | props |
|---|---|---|
| `trade.panel` | an open trade's detail on the trades page; key `detail` sits beside the fills, key `notes` straight under the chart, the rest after it | `account`, `trade` (trip key), `trip` (the trade row) |
| `live.position` | under an open position's row on the live page, when the owner opens its plan column | `pos` (the live position), `maxLoss` |
| `live.section` | a section of the live page, after the open positions | `label(account id)`, `Chart` (a trade chart component) |
| `accounts.exchange` | the accounts page, for `exchange.<x>` plugins: key `fields` is the add form's key inputs while `<x>` is picked (its slot label names `<x>` in the picker; inputs carry `name`, and only the shown ones are sent), key `hint` the line under them, key `actions` extra buttons on an `<x>` account's card | `fields`: `form`, `set(field)`; `actions`: `account`, `run(action)`, `setMsg(text)` |

## 9. Browser plugin API (`@sealpilot/plugin-client`)

```ts
export default definePlugin({
  id: "acme.heatmap",
  inject: ["trades"],
  apply(ctx) {
    ctx.slots.register({ name: "dashboard.card", key: "heatmap", order: 40 }, Component);
    ctx.on("trade.closed", () => ctx.invalidate("heatmap.byHour"));
  },
});
// ctx: id, slots.register, remote.call(method, args) / useRemote, on(event), t(key), lang, theme,
//      ui.dialog / ui.toast / ui.open(url), effect(start, stop), invalidate(key)
```

A plugin's stylesheet is imported from its client code (`import "./mind.css"`). The bundle adds it to the
document it runs in as one `<style data-sp-css=<hash>>` at the end of `<head>`, once however many plugins share
the file. The AI plugins' styles live in their client folders (`plugins/ai-all/client/ai.css` is the shared part).

Two hosts, one API:

- **In-page**: official plugins.
- **Sandboxed iframe**: everyone else.
  - `<iframe sandbox="allow-scripts">`, with no `allow-same-origin`, so the origin is opaque.
  - CSP: `default-src 'none'; script-src blob: 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'`.
  - React and `@sealpilot/ui` are injected by the host.
  - The bridge is `postMessage` with `{v:1, id, op, args}` requests and `{v:1, id, ok, value|error}` replies. The host checks every op against the manifest.
  - Height is reported by a ResizeObserver.
  - Theme tokens are pushed on change.

## 10. WASM (`wit/sealpilot-plugin.wit`, package `sealpilot:plugin@0.1.0`)

Worlds: `analyzer`, `channel`, `exchange-adapter`, `rule-engine`, `ai-tool`. Host imports, each permission-checked:

- `log`;
- `trades.query`;
- `kv`;
- `http.fetch` (egress rules);
- `vault.sign`;
- `llm.complete`;
- `notify.send`;
- `events.emit`;
- `clock.now`, which the host supplies (no WASI clock).

Exports:

- `init(config)`;
- `on-event(ev)`;
- `handle(route, req)`;
- the world-specific functions.

Limits:

- no WASI is linked;
- epoch deadline per call, 2 s by default;
- a `ResourceLimiter` caps memory at 64 MiB by default;
- a fresh `Store` per call (or a pooled instance with reset);
- threads, multi-memory and memory64 are disabled;
- a trap marks one call as failed; repeated traps count as failures.

## 11. Storage

- Kernel baseline = migrations 0001–0016, frozen.
- Existing tables are *adopted*, not moved. An ownership map records which plugin owns which table.
- New plugin tables live in the plugin's namespace:
  - each plugin has its own migration sequence in `kernel_plugin_migrations(plugin, version, checksum, applied_at)`;
  - the kernel parses the SQL and refuses statements touching tables outside `p_<id>_`;
  - at run time a SQLite authorizer confines the plugin to its own tables. It allows the implicit index SQLite
    makes for a `TEXT PRIMARY KEY` or `UNIQUE` column (exactly `sqlite_autoindex_<own table>_<n>`, on that
    table), and the reads and writes of `temp.sqlite_temp_master` that `ALTER TABLE` makes; nothing else
    outside the namespace;
  - a migration may have a `NNNN_name.down.sql` beside it. It is checked like the up file and stored with the
    applied migration (`kernel_plugin_migrations.down`);
  - rolling back to an older version reverts the newer migrations' down scripts, newest first, in one
    transaction under the plugin's authorizer, with the plugin stopped. If one has no down script, nothing is
    reverted until the owner confirms that the newer tables stay as they are (the rollback dialog says so);
  - uninstall can drop the plugin's tables.

## 12. Marketplace

- **Repo**: `sealpilot-plugins`, public, created from the template in `market/` (go-live steps in
  [`market/docs/go-live.md`](../../market/docs/go-live.md)).
- **Entry**: a PR adds `plugins/<id>.toml` with `{repo, commit, version, category}`.
- **CI**:
  - manifest lint and reserved-prefix check;
  - OSI license check;
  - pinned-toolchain rebuild with a reproducibility check;
  - WASM import allowlist (only `sealpilot:plugin` imports, no WASI) and size cap;
  - `cargo-deny` and `cargo-audit`;
  - a malicious-behaviour suite on a test kernel;
  - a privacy probe;
  - a permission diff with risk labels;
  - a UI bundle scan (no eval or remote scripts).
- **Review**:
  - a checklist on every PR;
  - two reviewers for high-risk permissions;
  - only the marketplace maintainers merge.
- **Release**:
  - CI packs `.spx` (at most 16 MiB; the app refuses bigger packages with the same cap, `MAX_SPX_BYTES`, and a
    test holds it equal to the market's `MAX_SPX_BYTES`);
  - `actions/attest` adds build provenance;
  - the marketplace ed25519 key, held in a GitHub environment that needs a maintainer's approval, signs the pack;
  - the GitHub Release is created and `index.json` is updated on Pages.
- **Install**:
  - index fetches happen only when the owner opens the market or checks for updates;
  - there is no telemetry;
  - the installer verifies the hash, signature and attestation, then asks for permission consent;
  - installed plugins are recorded in `plugins.lock`.
- **Updates**:
  - every version is a new PR;
  - widened permissions need full review and re-consent.
- **Revocation**: a signed `revoked.json`; a revoked plugin is disabled and the owner notified.
- **Trust tiers**: official, reviewed, developer mode.
- Only WASM plugins are listed.

## 13. Phases and acceptance

| phase | content | acceptance |
|---|---|---|
| P0 | this RFC; review | the RFC is accepted |
| P1 | kernel core: Ctx, effects, services, events, registry, linkme, failure isolation, test harness | property test: any mount/unmount order leaves zero effects; emit ~µs |
| P2 | storage namespaces, KV, settings schema, routes/hooks, audit; `notify.*` migrated | channels hot-toggle; no data migration |
| P3 | LLM gateway + `llm.*`; all AI features as plugins | no plugin can bypass label stripping and secret scan (e2e) |
| P4 | vault signing; `exchange.*`, `rules.core`, `rules.custom`, `journal.*`, `trial`, `bench`, `sync.history` | `AppState` = kernel only; `monitor.rs` names no feature |
| P5 | browser plugin runtime, slots, sandbox iframe and bridge, `@sealpilot/ui`, plugin manager page, per-plugin demo and i18n | new AI tab = new plugin dir only; hostile iframe code is blocked |
| P6 | wasm host, WIT 0.1, guest SDK, `sp-plugin`, two sample plugins | fuzz + hostile plugins (loops, memory bombs, over-reach, huge returns) contained |
| P7 | process plugins, `.spx`, developer mode, `plugins.lock`, rollback, MCP folded in | install → run → upgrade → rollback → uninstall-with-data |
| P8 | marketplace repo template, CI pipeline, signing, index/revocation, Market tab | the hostile test plugin is stopped by CI; full submit-to-revoke loop works |

## 14. Changing this RFC

A change to the kernel API (§3), the manifest (§4), permissions (§5), events (§6), services (§7) or slots (§8) is
made in this file in the same pull request as the code. Additions are preferred; a change of meaning needs a new
version of the event, service or API major.

The implementation notes record how each area was built:

- [kernel additions for notification channels](notes/kernel-notify-additions.md);
- [how the notification plugins connect to the app](notes/notify-wiring.md);
- [kernel additions for trading](notes/kernel-trading-additions.md);
- [how the live monitor connects to the rules engines](notes/rules-wiring.md);
- [golden tests of the trading core](notes/golden-trading.md).
