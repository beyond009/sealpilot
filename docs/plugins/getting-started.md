# Writing a SealPilot plugin

This guide takes a third-party plugin from an empty directory to a signed `.spx` package you can install in your own
SealPilot. The design and the full contract are in [RFC 0001](../rfc/0001-plugins.md); this page is the practical path.

> Status: the plugin kernel, the WASM host, `sp-plugin` and the browser sandbox work in this repository. The public
> marketplace is **not live yet** (see [Publishing](#9-publishing-to-the-marketplace)). Until it is, third-party
> plugins are installed as developer-signed packages.

## 1. Kinds of plugin

| kind | runs as | who can ship it | sandbox |
| --- | --- | --- | --- |
| `builtin` | Rust compiled into the SealPilot binary (`plugins/` in this repo) | this repository | none; reviewed with the core |
| `wasm` | a WebAssembly component inside the server, on wasmtime, no WASI | anyone | memory and time limits; every host call permission-checked |
| `process` | any program speaking [JSON-RPC over HTTP](process-protocol.md) | you, on your own server | none; developer mode only, never listed |

This guide covers `wasm`, the only kind the marketplace will list. A WASM plugin may also ship a browser part, which
runs in a sandboxed iframe (section 5).

## 2. Install `sp-plugin`

From a checkout of this repository:

```sh
rustup target add wasm32-unknown-unknown
cargo install --path crates/sp-plugin --features wasm
sp-plugin --help
```

The `wasm` feature builds components in-process and enables `sp-plugin test`. Without it, `sp-plugin build` shells out
to [`wasm-tools`](https://github.com/bytecodealliance/wasm-tools) and `test` is unavailable.

## 3. Scaffold

```sh
sp-plugin new acme.heatmap --world analyzer --client
cd acme-heatmap
```

- The id must be `[a-z0-9]+(\.[a-z0-9-]+)+` and outside the reserved prefixes (`sealpilot.` `exchange.` `llm.`
  `notify.` `rules.` `ai.` `journal.` `kernel.` `health.` `mcp.` `sync.` `trial.` `bench.` `import.` `export.`). Use your own namespace.
- `--world` picks what the plugin is:

  | world | exports | typical use |
  | --- | --- | --- |
  | `analyzer` | `analyze(json)`, `handle(route, request)` | statistics over your trades, an HTTP endpoint |
  | `channel` | `deliver(notification)` | a notification service |
  | `exchange-adapter` | `fetch-fills`, `fetch-positions`, `fetch-balances` | a new exchange (signing is done by the kernel) |
  | `rule-engine` | `schema()`, `evaluate(input)` | a rule set |
  | `ai-tool` | `describe()`, `invoke(name, args)` | a tool the AI features can call |

- `--client` adds `client/` (a browser part), `--storage` adds a first migration.

The result:

```
acme-heatmap/
  plugin.toml           manifest: id, version, kind = "wasm", world, permissions, events
  Cargo.toml            cdylib depending on the guest SDK (crates/plugin-guest)
  rust-toolchain.toml   exact toolchain, so the marketplace can rebuild byte for byte
  src/lib.rs            Plugin impl + the world's trait + export_<world>!
  i18n/{en,zh}.json
  client/               (with --client) definePlugin(...) entry, package.json and build.mjs (esbuild)
```

The scaffold's `Cargo.toml` takes the guest SDK from GitHub
(`sealpilot-plugin = { git = "https://github.com/beyond009/sealpilot", version = "0.1" }`); `Cargo.lock` pins the
commit. Keep the `version`: the marketplace's `cargo-deny` refuses a dependency without one as a wildcard. To develop against a local checkout of SealPilot instead, for example to try SDK
changes that are not on GitHub yet, pass `--sdk-path` with the repository root or its `crates/plugin-guest`:

```sh
sp-plugin new acme.heatmap --world analyzer --sdk-path ~/src/sealpilot
```

That writes `sealpilot-plugin = { path = "<absolute path>/crates/plugin-guest" }`, with the git line to switch back to
in a comment. A local path is for development only: the marketplace rebuilds from your repository alone, so
`sp-plugin lint` warns about it (`build/path-dependency`). Before publishing, restore the git dependency and run
`cargo update -p sealpilot-plugin`. You can also switch an existing project by editing that one line.

## 4. The WASM guest

```rust
use sealpilot_plugin::prelude::*;

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config { days: u32 }

pub struct Heatmap { config: Config }

impl Plugin for Heatmap {
    type Config = Config;
    fn new(config: Config) -> Result<Self> { Ok(Heatmap { config }) }
}

impl Analyzer for Heatmap {
    fn analyze(&mut self, _input: &str) -> Result<String> {
        let trades = trades::query(&TradeFilter::all())?;
        json::to_string(&trades.len())
    }
}

sealpilot_plugin::export_analyzer!(Heatmap);
```

How it runs:

- For every call the host makes a fresh instance, passes the JSON configuration to `Plugin::new`, then calls one
  export. Nothing survives a call: keep state in `kv`.
- Host imports: `log`, `trades::query`, `kv`, `http::fetch`, `vault::sign`, `llm::complete`, `notify::send`,
  `events::emit`, `clock::now`. Each is checked against `plugin.toml`; a call without its permission traps.
- Limits: no WASI at all, 2 s per call, 64 MiB memory, no threads, multi-memory or memory64.

Complete examples: [`plugins-examples/analyzer`](../../plugins-examples/analyzer) (statistics over trades with an HTTP
route) and [`plugins-examples/channel`](../../plugins-examples/channel) (a notification channel). The SDK reference is
in [`crates/plugin-guest/src/lib.rs`](../../crates/plugin-guest/src/lib.rs).

## 5. The browser part

`client/index.tsx` uses [`@sealpilot/plugin-client`](../../web/packages/plugin-client/README.md):

```tsx
import { definePlugin, useRemote } from "@sealpilot/plugin-client";

function Card() {
  const { data } = useRemote<{ count: number }>("count");
  return <div>{data?.count ?? "…"}</div>;
}

export default definePlugin({
  id: "acme.heatmap",
  inject: [],
  apply(ctx) {
    ctx.slots.register({ name: "dashboard.card", key: "heatmap", order: 50 }, Card);
  },
});
```

A third-party browser part runs in `<iframe sandbox="allow-scripts">` with an opaque origin and
`connect-src 'none'`: it cannot read cookies, call the API directly or reach the network. It talks to the host over
a `postMessage` bridge, which checks every operation against the manifest: slots need `[permissions] ui`,
`ctx.remote.call` needs the method in `[client] remote` and can only reach `/api/p/<id>/rpc/`, events need
`[events] listen`. React, `@sealpilot/ui` and `@sealpilot/plugin-client` are provided by the sandbox runtime
(`globalThis.__sealpilot.modules`), not bundled. The frame loads your bundle from a `blob:` URL, where a bare
`import "react"` cannot resolve, so a plain esbuild `--external` is not enough: the scaffold's `client/build.mjs`
maps those imports to the runtime's copies and compiles JSX with the automatic runtime.

Slots in v1: `nav.page`, `ai.tab`, `dashboard.card`, `trade.panel`, `live.banner`, `live.action`, `live.position`,
`live.section`, `settings.section`, `plugins.detail.section`, `plugins.detail.badge`, `alert.action`, `trial.section`, `accounts.exchange`.

## 6. Permissions

Declare everything in `plugin.toml`; the kernel enforces it for every tier, and the owner consents to it at install.

```toml
[permissions]
read   = ["trades"]               # trades, notes, tags, plans, health, checkins, rules, accounts
write  = []                       # notes, plans, rules (rules: owner confirms each change)
llm    = { use = true, purpose = { en = "Summarise the week", zh = "总结本周" } }
notify = false
net    = []                       # ["api.example.com"]: https only, no private or loopback IPs
secrets = []                      # ["sign:exchange"]: the kernel signs; the plugin never sees a key
routes = ["api"]                  # api: /api/p/<id>/ behind the session; hook: public, token + rate limit
ui     = ["dashboard.card"]
```

Rules worth knowing before you design a plugin:

- **No trading.** There is no order-placing permission or API, and there will not be one.
- **Secrets never enter a plugin.** Exchange requests are signed by the kernel; webhook URLs and tokens are placed
  into the request by the kernel and scrubbed from responses.
- **Account labels are replaced** with neutral names unless you ask for `read:accounts.labels` (high risk).
- **Every model request goes through the kernel's privacy filter**, which strips labels and secrets; it cannot be
  turned off.
- High-risk permissions (`secrets:*`, `net:*`, `write:rules`, `route:hook`, `read:accounts.labels`) get a second
  reviewer in the marketplace.

## 7. Build, check, test, pack

```sh
cargo generate-lockfile                           # once; commit Cargo.lock
sp-plugin build .                                 # pinned toolchain, reproducible → target/sp-plugin/plugin.wasm
sp-plugin lint .                                  # manifest, permissions, licence, migrations, client bundle
sp-plugin inspect target/sp-plugin/plugin.wasm --manifest plugin.toml
sp-plugin pack . -o acme.heatmap-0.1.0.spx
sp-plugin test acme.heatmap-0.1.0.spx             # hostile-behaviour suite and privacy probe
```

`build` uses the toolchain in `rust-toolchain.toml` (rustup installs it on first use) and, with `client/`, runs
`npm ci` and `npm run build` there. On the first build of a new project there is no `client/package-lock.json` yet:
`build` says so, runs `npm install --ignore-scripts` to create it, then builds. Commit the lockfile; later builds
and the marketplace use `npm ci` with exactly those versions, and `lint` reports a missing one as
`client/lockfile`. Pass `--skip-client` to build only the component. `test` exits 0 when both suites pass.

## 8. Install it in your SealPilot

A package must be signed. For your own plugins, use a developer key:

```sh
sp-plugin keygen -o dev                           # dev.key (keep it private) and dev.pub
sp-plugin sign acme.heatmap-0.1.0.spx --key dev.key
sp-plugin verify acme.heatmap-0.1.0.spx --pubkey dev.pub
```

In SealPilot, open **Plugins → Market and signing keys** and add the contents of `dev.pub` to the trusted signing keys.
Then use **Install from a file** with the `.spx` and its `.minisig`. The plugin is installed as `developer` tier
after you review and consent to its permissions. Upgrades keep the previous version for a
one-click rollback.

For quick experiments in any language, a [process plugin](process-protocol.md) needs no packaging, but it is not
sandboxed and only runs in developer mode.

## 9. Publishing to the marketplace

**Coming soon.** The marketplace repository (`sealpilot-plugins`) and its signing key exist, but the repository
is not public yet, so the Market tab says the marketplace is not public. The pipeline lives in
[`market/`](../../market/README.md): a pull
request adds `plugins/<id>.toml` pinned to a commit of your public repository; CI rebuilds it twice without network
and compares the bytes, lints it, checks the WASM imports, runs `cargo-deny`, the hostile suite and the privacy probe,
and posts the permission diff; people review it with the [checklist](../../market/docs/review-checklist.md); on merge
it is signed and added to the index. The steps are in [market/CONTRIBUTING.md](../../market/CONTRIBUTING.md).

Plugin pull requests go to the marketplace repository, not to this one.
