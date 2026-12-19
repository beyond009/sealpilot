# @sealpilot/plugin-client

The browser half of SealPilot plugins (RFC 0001 §8–§9): `definePlugin`, UI slots, the plugin `ctx`,
the in-page host for official plugins, and the sandboxed iframe host with its permission-checked
postMessage bridge for everyone else. One `ctx` contract serves both hosts, so the same plugin source runs in either.

Shared components and design tokens live in [`@sealpilot/ui`](../ui) (`tokens.css`, `ui.css`, `Card`, `Table`, `Button`,
`Chip`, `Stat`, `Empty`, `Field`).

The packages are wired by path rather than npm workspaces (`web/tsconfig.json` `paths`, `web/vite.config.ts` `alias`), so
the Docker build's `npm ci` with only `package.json` and `package-lock.json` keeps working.

## Writing a plugin

```tsx
import { definePlugin, useRemote, useT, usePlugin } from "@sealpilot/plugin-client";
import { Card, Stat } from "@sealpilot/ui";

function ByHour() {
  const ctx = usePlugin();
  const t = useT();
  const { data, loading, error, refresh } = useRemote<{ net: number }>("byHour", { tz: "local" });
  return (
    <Card title={t("title")} actions={<button onClick={() => ctx.ui.open("https://example.com/docs")}>Docs</button>}>
      <Stat label={t("net")} value={loading ? "…" : data?.net.toFixed(2)} />
    </Card>
  );
}

export default definePlugin({
  id: "acme.heatmap",
  inject: ["trades"],
  i18n: { en: { title: "By hour", net: "Net" }, zh: { title: "按时段", net: "净盈亏" } },
  apply(ctx) {
    ctx.slots.register({ name: "dashboard.card", key: "heatmap", order: 40 }, ByHour);
    ctx.on("trade.closed", () => ctx.invalidate("byHour"));
  },
});
```

### ctx

| member | what it does | checked against |
|---|---|---|
| `id`, `lang` (`"zh" \| "en"`), `theme` (`"light" \| "dark"`) | read-only; hooks re-render when the host changes lang or theme | |
| `t(key, vars?)` | the plugin's own `i18n` bundle: current lang, then en, then the key; `{name}` placeholders | |
| `slots.register({name, key, order?}, Component)` | contributes to a slot; returns an undo. `order` defaults to 100 | `[permissions] ui`, the v1 slot list, key `[A-Za-z0-9_.-]{1,64}` |
| `remote.call(method, args?)` | `POST /api/p/<id>/rpc/<method>` with JSON; resolves to the JSON reply | `[client] remote`; the path can never leave `/api/p/<id>/` |
| `on(event, handler)` | kernel events; `"trade.closed"` means the version the manifest lists | `[events] listen` (name and version) |
| `ui.toast(text \| {text, kind})` | host-rendered toast naming the plugin; 300 characters | |
| `ui.dialog({title, body, actions})` | host-rendered dialog; plain text only; resolves to the action id or `null` | sizes, ids |
| `ui.open(url)` | host shows the domain and asks; opens with `noopener,noreferrer` only after "Open" | `http(s)` only, no credentials |
| `effect(start, stop)` | runs `start` now, `stop(value)` on disable | |
| `invalidate(key)` | marks `useRemote` entries stale by cache key or method name (in a sandbox: in all the plugin's frames) | |

Everything registered through `ctx` is an effect. Disabling a plugin undoes them last-in, first-out; a failing
undo is logged and the rest still run. An `apply` that throws leaves nothing behind and marks the plugin failed.

Hooks for slot components: `usePlugin()`, `useT()`, `useRemote(method, args?, {key?, enabled?})` → `{data, error,
loading, refresh}`, `useEvent(event, handler)`, `useHostEnv()`.

### Manifest subset

The host takes these fields from the kernel's copy of `plugin.toml`, never from the bundle:

```ts
interface ClientManifest {
  id: string;                               // [a-z0-9]+(\.[a-z0-9-]+)+
  name?: string | { zh?: string; en?: string };
  version?: string;
  sandbox?: boolean;                        // [client] sandbox = true
  permissions?: { ui?: string[] };          // [permissions] ui
  events?: { listen?: string[] };           // [events] listen = ["trade.closed@1"]
  client?: { remote?: string[] };           // [client] remote = ["byHour"]  (new, see "Deviations")
}
```

## Hosting plugins (the shell)

```tsx
import { PluginHost, PluginHostProvider, Slot, useSlot, usePluginStatuses } from "@sealpilot/plugin-client/host";
import sandboxAssets from "@sealpilot/plugin-client/sandbox-assets";

const host = new PluginHost({ lang: "zh", sandboxAssets });       // theme follows prefers-color-scheme unless given
host.register({ manifest, definition });                          // official plugin, in the page
host.register({ manifest, bundle, inject: ["trades"] });          // anyone else, sandboxed (bundle = module text)
await host.setServices(["trades", "llm"]);                        // gates `inject`; null = do not gate
await host.enable("acme.heatmap");                                // disable(id), statuses(), subscribe(l)
host.setEnv({ lang: "en", theme: "dark" });                       // pushed to every frame with the current tokens

<PluginHostProvider host={host}>                                   {/* also renders plugin dialogs and toasts */}
  <Slot name="dashboard.card" props={{ range }} className="grid" fallback={null} />
</PluginHostProvider>
```

- Each contribution renders behind its own error boundary: a crash shows "Plugin X failed to show this part" in
  its place and never blanks the page. Three failures in ten minutes disable the plugin (as the kernel does).
- Ids outside the official prefixes (`sealpilot. exchange. llm. notify. rules. ai. journal. kernel. health. mcp.`) are refused
  in the page unless the host is created with `allowInPageThirdParty: true` (developer mode only).
- The shell imports `@sealpilot/ui/ui.css` (host dialog, toast and failure styles). `tokens.css` holds the same
  values as `web/src/styles.css`.

## The sandbox

A sandboxed plugin gets:

- **one hidden main frame**, which runs `apply`, owns apply-time `on`/`effect` and registers slots with the host;
- **one frame per contribution on screen**, which runs `apply` in render mode (slot registrations stay local; apply-time
  `on`, `effect` and `ui.*` are inert there, so they happen once per plugin) and renders only its contribution.

Why one frame per contribution rather than one frame per plugin with portals: a frame is one rectangle, and React
portals cannot cross into an opaque-origin document, so a single frame cannot place a card on the dashboard and a
panel under a trade. Separate frames also size, fail and unmount independently, like in-page contributions do. The
cost is one React instance per visible contribution, about 200 kB of shared script parsed per frame.

Every frame is `<iframe sandbox="allow-scripts" srcdoc=…>`, without `allow-same-origin`, so its origin is opaque.
The document carries its own CSP:

```
default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline'; img-src data: blob:;
connect-src 'none'; font-src data:; worker-src 'none'; form-action 'none'; base-uri 'none'
```

An inline bootstrap hides the WebRTC constructors, sends `frame.hello`, and receives the runtime (React, ReactDOM,
`@sealpilot/ui`, the guest ctx), the stylesheet (tokens, components, Archivo as data: URLs) and the plugin bundle as
text. Runtime and bundle become blob: scripts. Slot props cross as JSON (functions are dropped). The frame reports its
height through a ResizeObserver; the host pushes lang, theme and the computed token values when they change. Dialogs,
toasts and the `ui.open` confirmation render in the host, so they are not confined to the frame and always name the
plugin. A frame whose document loads a second time (it navigated itself) is removed and the plugin marked failed.

### Host page CSP

A srcdoc frame inherits the host page's CSP as well as its own. SealPilot's current header
(`default-src 'self'; …`) would block the bootstrap and the blob: runtime, so the shell's header must become:

```
default-src 'self'; script-src 'self' 'sha256-xl18r3Hg2ckfyG9x1BFPmIeJKgJOmeRrPvA5mwojkZA=' blob:;
img-src 'self' data: blob:; font-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-src 'none';
frame-ancestors 'none'; base-uri 'none'; form-action 'self'
```

The hash is `BOOTSTRAP_SHA256` (a unit test keeps it in step with the bootstrap). `frame-src 'none'` does not stop
srcdoc frames, which are not fetched, but it does stop a plugin from navigating its frame to an outside URL, which
would otherwise leak data in the URL. The smoke test serves the harness with exactly this header.

### Bridge protocol

```
frame -> host  request  {v: 1, id, op, args}
host  -> frame reply    {v: 1, id, ok: true, value} | {v: 1, id, ok: false, error: {code, message}}
host  -> frame push     {v: 1, push: "env", env} | {push: "props", props} | {push: "event", sub, event} | {push: "invalidate", key}
```

`id` 0 is the bootstrap's `frame.hello`; error codes are `denied`, `unknown_op`, `bad_args`, `rate_limited`,
`not_ready`, `remote`, `failed`.

The host (`BridgeHost`, one per page):

1. drops any message whose `event.source` is not a frame it created, and any message that is not
   `{v: 1, id: integer ≥ 0, op: /^[a-z]+(\.[a-z]+)?$/, args?: object}` or is over 1 MiB, without replying;
2. rate-limits each frame with a token bucket (burst 60, 30 per second); a frame that keeps flooding (300
   rate-limited requests) is killed;
3. answers ops other than `frame.hello` only after hello, and `frame.hello` only once;
4. checks every op against the plugin's grants:

| op | args | check |
|---|---|---|
| `frame.hello` | | once, id 0; replies with runtime, css, bundle, manifest, role, target, props, env |
| `frame.ready`, `frame.error`, `frame.resize` | `{phase, message}`, `{height}` | height clamped to 0–10000 |
| `slots.register`, `slots.unregister` | `{name, key, order}` | main frame only; `ui` grant; v1 slot; key format; no duplicates |
| `remote.call` | `{method, args}` | method listed in `[client] remote`; path built by the host under `/api/p/<id>/rpc/` |
| `events.subscribe`, `events.unsubscribe` | `{event}`, `{sub}` | name and version in `[events] listen`; at most 64 per frame |
| `ui.toast`, `ui.dialog`, `ui.open` | as in ctx | normalised and size-limited again; `http(s)` URLs only |
| `invalidate` | `{key}` | relayed to the plugin's other frames |

Removing a frame undoes everything it registered or subscribed.

### Plugin bundles

`bundlePlugin(entry)` from `@sealpilot/plugin-client/vite` builds a plugin's browser entry into one ES module.
`react`, `react/jsx-runtime`, `react-dom`, `react-dom/client`, `@sealpilot/ui` and `@sealpilot/plugin-client` are not
bundled: they resolve to the runtime's copies (`globalThis.__sealpilot.modules`), so hooks share one React. The Vite
plugin `sealpilotPlugins()` exposes it as `import bundle from "./plugin/index.tsx?sp-sandbox-bundle"` and the runtime as
`@sealpilot/plugin-client/sandbox-assets`.

### Kernel events

`EventStream` reads `GET /api/kernel/events` (server-sent events, session cookie). Each message's `data` is JSON
`{type: "trade.closed@1", seq?, ts?, payload}`. It connects while anything is subscribed, relies on the browser's
retry for dropped connections and reconnects with exponential backoff (1 s to 30 s, with jitter) when the source gives
up. Pass `new EventStream({ factory: MockEventSource.factory })` to run without a server.

## Development

From `web/`:

- `npm run dev`, then open `/plugin-dev.html`: the harness, with an in-page plugin (`examples/hello`), a sandboxed
  heatmap (`examples/heatmap`) and the same heatmap source run in the page by a developer-mode host; buttons switch
  language and theme, emit `trade.closed`, enable and disable plugins. It is not part of `npm run build`.
- `npm test`: unit tests (vitest, jsdom).
- `npm run smoke:plugins`: builds the harness, serves it with the CSP above, and drives headless Chrome over CDP with a
  hostile plugin (`examples/hostile`) that tries fetch, XHR, WebSocket, EventSource, beacons, images, CSS, prefetch,
  nested frames, forms, remote scripts, eval, workers, WebRTC (including through a child frame), cookies, storage,
  the parent's DOM, top and parent navigation, popups, self-navigation and raw bridge abuse. HTTP and UDP canaries
  must see nothing. It also checks auto-height, theme and language pushes, host-rendered dialogs, the `ui.open`
  confirmation, event delivery into a frame and error-boundary isolation. `CHROME=` picks the browser binary.

## Deviations from RFC 0001

- New manifest key `[client] remote = [...]` lists the rpc methods the browser part may call; unlisted methods are
  refused before any request is made. `[client] sandbox = true` forces the sandbox (it is forced anyway outside the
  official prefixes).
- The frame CSP is stricter than §9: it adds `worker-src 'none'`, `font-src data:`, `form-action 'none'` and
  `base-uri 'none'`.
- The host page's CSP must change (see "Host page CSP"); the RFC does not mention it.
- `ctx.effect`, `ctx.on` and `ctx.ui.*` called during `apply` are inert in a sandbox render frame (they run once, in the
  plugin's main frame). Per-view work belongs in components (`useEvent`, `useEffect`).
- Sandboxed slot props must be JSON; functions are dropped at the frame boundary.

## Known gaps

- The kernel side does not exist yet: `/api/kernel/events`, `/api/p/<id>/rpc/<method>`, the plugin list with
  manifests and bundles, and the CSP change in `crates/sealpilot`.
- No `nav.page` routing or plugin manager page yet; the shell integration is a later step.
- Each visible sandboxed contribution costs a frame with its own React; fine for a handful of cards, not for
  hundreds of rows (`trade.panel` should render only for the open row).
- WebRTC is hidden by the bootstrap and child frames are blocked by the frame CSP, but CSP has no WebRTC directive
  in Chrome; a browser that let a frame reach WebRTC another way would have an exfiltration path.
- Only Chrome has been driven by the smoke test.
