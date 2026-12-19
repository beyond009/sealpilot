// Dev harness for the browser plugin runtime: `npm run dev`, then open /plugin-dev.html.
// ?smoke=1&canary=<origin>&udp=<port> adds the hostile probe plugin (used by smoke/run.mjs).
import "@fontsource-variable/archivo/wdth.css";
import "@sealpilot/ui/tokens.css";
import "@sealpilot/ui/ui.css";
import "./harness.css";
import { StrictMode, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { EventStream, MockEventSource, PluginHost, PluginHostProvider, Slot, usePluginHost, usePluginStatuses } from "@sealpilot/plugin-client/host";
import sandboxAssets from "@sealpilot/plugin-client/sandbox-assets";
import type { Lang, Theme } from "@sealpilot/plugin-client";
import { Button, Chip } from "@sealpilot/ui";
import hello from "../packages/plugin-client/examples/hello";
import { manifest as helloManifest } from "../packages/plugin-client/examples/hello/manifest";
import heatmapSource from "../packages/plugin-client/examples/heatmap";
import heatmapBundle from "../packages/plugin-client/examples/heatmap/index.tsx?sp-sandbox-bundle";
import { manifest as heatmapManifest } from "../packages/plugin-client/examples/heatmap/manifest";
import probeBundle from "../packages/plugin-client/examples/hostile/index.tsx?sp-sandbox-bundle";
import { manifest as probeManifest } from "../packages/plugin-client/examples/hostile/manifest";
import { closeTrade, mockFetch, type SmokeState } from "./mock";

const params = new URLSearchParams(location.search);
const smokeMode = params.has("smoke");
const smoke: SmokeState = { reports: [], calls: [] };
const fetchImpl = mockFetch(smoke, { canary: params.get("canary") ?? "http://127.0.0.1:9", udpPort: Number(params.get("udp") ?? 9) });

// One mocked kernel event stream for both hosts.
const events = new EventStream({ factory: MockEventSource.factory });
const theme0: Theme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
document.documentElement.dataset.theme = theme0;

const host = new PluginHost({ lang: "en", theme: theme0, fetch: fetchImpl, events, sandboxAssets });
host.register({ manifest: helloManifest, definition: hello });
host.register({ manifest: heatmapManifest, bundle: heatmapBundle, inject: ["trades"] });
if (smokeMode) {
  document.cookie = "probe=host-secret; SameSite=Strict";
  host.register({ manifest: probeManifest, bundle: probeBundle });
}

// A developer-mode host: the very same heatmap source, run in the page.
const devHost = new PluginHost({ lang: "en", theme: theme0, fetch: fetchImpl, events, allowInPageThirdParty: true });
devHost.register({ manifest: { ...heatmapManifest, sandbox: false }, definition: heatmapSource });

const hosts = [host, devHost];
void host.setServices(["trades"]);
for (const s of host.statuses()) void host.enable(s.id);
void devHost.enable("acme.heatmap");

// For the smoke test (and the console).
Object.assign(window, { __smoke: Object.assign(smoke, { host, devHost, statuses: () => host.statuses(), stats: () => host.bridge.stats }) });

function setEnv(next: { lang?: Lang; theme?: Theme }) {
  if (next.theme) document.documentElement.dataset.theme = next.theme;
  for (const h of hosts) h.setEnv(next);
}

function PluginList() {
  const h = usePluginHost();
  const statuses = usePluginStatuses();
  return (
    <ul className="h-plugins">
      {statuses.map((s) => (
        <li key={s.id} data-plugin-row={s.id}>
          <div className="h-name">
            <div>
              {s.name} <code>{s.id}</code>
            </div>
            {s.error && <div className="h-err">{s.error}</div>}
          </div>
          <Chip tone={s.sandbox ? "warn" : "ok"}>{s.sandbox ? "sandbox" : "in-page"}</Chip>
          <Chip tone={s.state === "active" ? "pos" : s.state === "failed" ? "neg" : "neutral"} data-state={s.state}>
            {s.state}
          </Chip>
          <Button
            size="small"
            variant="secondary"
            onClick={() => (s.state === "disabled" || s.state === "failed" ? void h.enable(s.id) : h.disable(s.id))}
          >
            {s.state === "disabled" || s.state === "failed" ? "Enable" : "Disable"}
          </Button>
        </li>
      ))}
    </ul>
  );
}

function BridgeStats() {
  const h = usePluginHost();
  const statuses = useSyncExternalStore(h.subscribe, h.statuses);
  const [, tick] = useState(0);
  const s = h.bridge.stats;
  return (
    <div className="h-stats" onMouseEnter={() => tick((x) => x + 1)} data-statuses={statuses.length}>
      bridge: {s.handled} handled · {s.denied} denied · {s.rateLimited} rate-limited · {s.dropped} dropped
    </div>
  );
}

function Harness() {
  const [lang, setLang] = useState<Lang>("en");
  const [theme, setTheme] = useState<Theme>(theme0);
  return (
    <div className="h-page">
      <header className="h-head">
        <h1>Plugin runtime harness</h1>
        <p>
          <b>sealpilot.hello</b> runs in the page. <b>acme.heatmap</b> runs in a sandboxed, opaque-origin frame and talks to the host over the
          permission-checked bridge. The last section runs the same heatmap source in the page, in a developer-mode host.
        </p>
      </header>
      <div className="h-bar">
        <div className="h-seg">
          {(["en", "zh"] as const).map((l) => (
            <button key={l} className={lang === l ? "on" : ""} onClick={() => (setLang(l), setEnv({ lang: l }))}>
              {l === "en" ? "English" : "中文"}
            </button>
          ))}
        </div>
        <div className="h-seg">
          {(["light", "dark"] as const).map((t) => (
            <button key={t} className={theme === t ? "on" : ""} onClick={() => (setTheme(t), setEnv({ theme: t }))}>
              {t}
            </button>
          ))}
        </div>
        <Button
          size="small"
          onClick={() => {
            const t = closeTrade();
            MockEventSource.instances.filter((s) => s.readyState === 1).forEach((s) => s.emit("trade.closed@1", t));
          }}
        >
          Emit trade.closed
        </Button>
        <BridgeStats />
      </div>
      <section className="h-section">
        <h2>Plugins</h2>
        <PluginList />
      </section>
      <section className="h-section">
        <h2>dashboard.card</h2>
        <Slot name="dashboard.card" className="h-grid" fallback={<p className="sp-muted">No cards.</p>} />
      </section>
      <section className="h-section">
        <h2>settings.section</h2>
        <Slot name="settings.section" className="h-grid" fallback={<p className="sp-muted">Nothing here.</p>} />
      </section>
    </div>
  );
}

function DevHostSection() {
  return (
    <div className="h-page" style={{ paddingTop: 0 }}>
      <section className="h-section">
        <h2>Same heatmap source, in-page (developer-mode host)</h2>
        <PluginList />
        <Slot name="dashboard.card" className="h-grid" />
      </section>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <PluginHostProvider host={host}>
      <Harness />
    </PluginHostProvider>
    <PluginHostProvider host={devHost}>
      <DevHostSection />
    </PluginHostProvider>
  </StrictMode>,
);
