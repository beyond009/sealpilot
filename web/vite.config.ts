import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// `npm run dev` proxies the API to a locally running server (SEALPILOT_DEV_API, default port 8080).
export default defineConfig({
  plugins: [react()],
  server: { proxy: { "/api": process.env.SEALPILOT_DEV_API ?? "http://127.0.0.1:8080" } },
});
