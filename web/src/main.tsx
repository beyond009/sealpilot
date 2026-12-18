import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "@fontsource-variable/archivo/wdth.css";
import "./styles.css";

const start = () =>
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );

// The public demo answers /api/... in the browser from made-up data. Other builds never load it.
if (import.meta.env.VITE_DEMO === "1") {
  void import("./demo/handler").then((m) => {
    m.installDemo();
    start();
  });
} else {
  start();
}
