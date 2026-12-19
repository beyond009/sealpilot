import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { activity } from "@sealpilot/ui";
import "@fontsource-variable/archivo/wdth.css";
import "./styles.css";

// Every request to the API, the page's and the plugins' alike, is counted while in flight: the top-of-page bar
// on a page change and the Live page's first reveal read the count.
function countRequests() {
  const inner = window.fetch.bind(window);
  window.fetch = (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const p = inner(input, init);
    return new URL(url, window.location.href).pathname.startsWith("/api/") ? activity.track(p) : p;
  };
}

const start = () => {
  countRequests();
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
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
