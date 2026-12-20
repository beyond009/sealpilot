import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { activity } from "@sealpilot/ui";
import { OFFLINE_HEADER, noteApiAnswer, noteNetworkFailure } from "./pwa/offline";
import { captureInstallPrompt, markDisplayMode } from "./pwa/platform";
import { startServiceWorker } from "./pwa/register";
import "@fontsource-variable/archivo/wdth.css";
import "./styles.css";
import "./pwa.css";

// Every request to the API, the page's and the plugins' alike, is counted while in flight: the top-of-page bar
// on a page change and the Live page's first reveal read the count. Each answer also tells whether it came from
// the device's cache (the installed app with no network): the page then shows "offline, data from HH:MM".
function countRequests() {
  const inner = window.fetch.bind(window);
  window.fetch = (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const p = inner(input, init);
    if (!new URL(url, window.location.href).pathname.startsWith("/api/")) return p;
    p.then(
      (res) => noteApiAnswer(res.headers.get(OFFLINE_HEADER)),
      () => noteNetworkFailure(),
    );
    return activity.track(p);
  };
}

const start = () => {
  // The installed layout (bottom tabs, safe areas) is chosen before the first paint.
  markDisplayMode();
  captureInstallPrompt();
  countRequests();
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
  // The service worker (offline shell, push, updates) in built apps; `npm run dev` serves one only for push.
  if (import.meta.env.PROD) startServiceWorker();
};

// The public demo answers /api/... in the browser from made-up data. Other builds never load it.
if (import.meta.env.VITE_DEMO === "1") {
  void import("./demo/handler").then((m) => {
    m.installDemo();
    start();
  });
} else {
  start();
}
