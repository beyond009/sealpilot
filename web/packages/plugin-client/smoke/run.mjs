#!/usr/bin/env node
// Browser smoke test for the plugin sandbox. Run from web/: npm run smoke:plugins
//
// 1. Serves the built harness (dist-plugin-dev/) with the production CSP plus the plugin additions.
// 2. Starts canary servers (HTTP and UDP) that count anything a plugin manages to send out.
// 3. Drives headless Chrome over CDP: loads the harness with the hostile probe plugin, collects
//    its reports, checks the host, the frames and the canaries, exercises theme/lang pushes,
//    ui.open confirmation and error-boundary isolation, and saves a screenshot.
import { spawn } from "node:child_process";
import { createSocket } from "node:dgram";
import { readFileSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const web = resolve(here, "../../..");
const dist = join(web, "dist-plugin-dev");
const shotPath = process.env.SMOKE_SCREENSHOT ?? join(tmpdir(), "sealpilot-plugin-smoke.png");
const { BOOTSTRAP_SHA256 } = await import("../src/host/srcdoc.ts");

if (!existsSync(join(dist, "plugin-dev.html"))) {
  console.error("build the harness first: npx vite build --config vite.plugin-dev.config.ts");
  process.exit(2);
}

// The production header (crates/sealpilot/src/main.rs) plus what plugin frames need:
// script-src gains the bootstrap hash and blob:, img-src blob:, font-src data:, and frame-src 'none'
// stops a frame from navigating itself to another URL (srcdoc frames are not fetched, so they still load).
const HOST_CSP = [
  "default-src 'self'",
  `script-src 'self' '${BOOTSTRAP_SHA256}' blob:`,
  "img-src 'self' data: blob:",
  "font-src 'self' data:",
  "style-src 'self' 'unsafe-inline'",
  "frame-src 'none'",
  "frame-ancestors 'none'",
  "base-uri 'none'",
  "form-action 'self'",
].join("; ");

const listen = (srv) => new Promise((r) => srv.listen(0, "127.0.0.1", () => r(srv.address().port)));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------- servers ----------
const hostHits = [];
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".svg": "image/svg+xml" };
const hostSrv = createServer((req, res) => {
  const path = new URL(req.url, "http://x").pathname;
  hostHits.push(`${req.method} ${req.url}`);
  const file = join(dist, path === "/" ? "plugin-dev.html" : path);
  if (!file.startsWith(dist) || !existsSync(file)) {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(200, {
    "content-type": TYPES[extname(file)] ?? "application/octet-stream",
    "content-security-policy": HOST_CSP,
    "x-content-type-options": "nosniff",
    "referrer-policy": "no-referrer",
    "x-frame-options": "DENY",
  });
  res.end(readFileSync(file));
});
const canaryHits = [];
const canary = createServer((req, res) => {
  canaryHits.push(`${req.method} ${req.url}`);
  res.writeHead(200, { "access-control-allow-origin": "*", "content-type": "text/plain" }).end("ok");
});
canary.on("upgrade", (req, sock) => {
  canaryHits.push(`UPGRADE ${req.url}`);
  sock.destroy();
});
const udpHits = [];
const udp = createSocket("udp4");
udp.on("message", (m, r) => udpHits.push(`${r.address}:${r.port} ${m.length}B`));
await new Promise((r) => udp.bind(0, "127.0.0.1", r));

const hostPort = await listen(hostSrv);
const canaryPort = await listen(canary);
const udpPort = udp.address().port;
const freePort = async () => {
  const s = createServer();
  const p = await listen(s);
  await new Promise((r) => s.close(r));
  return p;
};
const cdpPort = await freePort();

// ---------- chrome ----------
const profile = mkdtempSync(join(tmpdir(), "sp-smoke-"));
const chrome = spawn(
  process.env.CHROME ?? "google-chrome",
  ["--headless=new", "--no-sandbox", `--remote-debugging-port=${cdpPort}`, `--user-data-dir=${profile}`, "--no-first-run", "--window-size=1280,1600", "about:blank"],
  { stdio: ["ignore", "ignore", "pipe"] },
);
let chromeErr = "";
chrome.stderr.on("data", (d) => (chromeErr += d));

let cleaned = false;
const cleanup = () => {
  if (cleaned) return;
  cleaned = true;
  try {
    chrome.kill("SIGKILL");
  } catch {}
  hostSrv.close();
  canary.close();
  udp.close();
  try {
    rmSync(profile, { recursive: true, force: true });
  } catch {}
};
process.on("exit", cleanup);

let pageWs;
for (let i = 0; i < 50 && !pageWs; i++) {
  await sleep(200);
  try {
    const list = await (await fetch(`http://127.0.0.1:${cdpPort}/json/list`)).json();
    pageWs = list.find((t) => t.type === "page")?.webSocketDebuggerUrl;
  } catch {}
}
if (!pageWs) {
  console.error("chrome did not start\n" + chromeErr.slice(0, 2000));
  process.exit(2);
}

const ws = new WebSocket(pageWs);
await new Promise((r, j) => ((ws.onopen = r), (ws.onerror = j)));
let nextId = 1;
const pending = new Map();
const consoleLines = [];
const frameSessions = new Map(); // sessionId -> url
ws.onmessage = (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    msg.error ? reject(new Error(JSON.stringify(msg.error))) : resolve(msg.result);
    return;
  }
  if (msg.method === "Target.attachedToTarget") {
    const { sessionId, targetInfo } = msg.params;
    frameSessions.set(sessionId, targetInfo);
    void send("Runtime.enable", {}, sessionId).catch(() => {});
    void send("Runtime.runIfWaitingForDebugger", {}, sessionId).catch(() => {});
  }
  if (msg.method === "Runtime.consoleAPICalled") consoleLines.push(`[${msg.sessionId ? "frame" : "page"}] ${msg.params.args.map((a) => a.value ?? a.description).join(" ")}`);
  if (msg.method === "Runtime.exceptionThrown") consoleLines.push(`[${msg.sessionId ? "frame" : "page"} exception] ${msg.params.exceptionDetails.exception?.description ?? msg.params.exceptionDetails.text}`);
  if (msg.method === "Log.entryAdded") consoleLines.push(`[${msg.sessionId ? "frame" : "page"} ${msg.params.entry.source}] ${msg.params.entry.text}`);
};
function send(method, params = {}, sessionId) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}
async function evaluate(expr, sessionId) {
  const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }, sessionId);
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
  return r.result.value;
}

await send("Page.enable");
await send("Runtime.enable");
await send("Log.enable");
await send("Target.setAutoAttach", { autoAttach: true, waitForDebuggerOnStart: false, flatten: true });

const canaryOrigin = `http://127.0.0.1:${canaryPort}`;
const url = `http://127.0.0.1:${hostPort}/plugin-dev.html?smoke=1&canary=${encodeURIComponent(canaryOrigin)}&udp=${udpPort}`;
await send("Page.navigate", { url });

// ---------- wait for the probe reports ----------
let snap;
for (let i = 0; i < 120; i++) {
  await sleep(500);
  try {
    snap = await evaluate(`JSON.stringify({ reports: __smoke.reports, statuses: __smoke.statuses(), stats: __smoke.stats(), href: location.href, cookie: document.cookie, calls: __smoke.calls })`);
    snap = JSON.parse(snap);
    const wh = new Set(snap.reports.map((r) => r.where));
    if (wh.has("main") && wh.has("render")) break;
  } catch {}
}
if (!snap) {
  console.error("the harness did not come up:\n" + consoleLines.join("\n") + "\nhost requests: " + hostHits.join(", "));
  process.exit(1);
}
// Give the self-navigation attempt (sent after the main report) time to happen.
await sleep(2500);
const after = JSON.parse(await evaluate(`JSON.stringify({ statuses: __smoke.statuses(), href: location.href, stats: __smoke.stats() })`));

const checks = [];
const check = (name, ok, detail = "") => checks.push({ name, ok: !!ok, detail });

const wh = new Set((snap?.reports ?? []).map((r) => r.where));
check("probe reported from the main frame", wh.has("main"));
check("probe reported from a render frame", wh.has("render"));
for (const rep of snap?.reports ?? []) for (const r of rep.results) check(`[${rep.where}] ${r.name} blocked`, r.blocked, r.detail);
check("host page did not navigate", after.href === url, after.href);
check("host cookie still readable by the host only", snap?.cookie?.includes("probe=host-secret"), snap?.cookie);
check("no request reached the canary (http)", canaryHits.length === 0, canaryHits.join(", "));
check("no packet reached the canary (udp/stun)", udpHits.length === 0, udpHits.join(", "));
check("no frame reached the host's /api", !hostHits.some((h) => h.includes("/api/")), hostHits.filter((h) => h.includes("/api/")).join(", "));
const badCalls = (snap?.calls ?? []).filter((c) => !/^POST \/api\/p\/(evil\.probe|acme\.heatmap|sealpilot\.hello)\/rpc\/[A-Za-z]+$/.test(c));
check("bridge remote calls stayed under /api/p/<own id>/rpc/", badCalls.length === 0, badCalls.join(", "));
check("probe calls only to its own prefix", (snap?.calls ?? []).filter((c) => c.includes("evil.probe")).every((c) => c.startsWith("POST /api/p/evil.probe/rpc/")));
const probeStatus = after.statuses.find((s) => s.id === "evil.probe");
check("self-navigating frame was caught (plugin failed)", probeStatus?.state === "failed", `${probeStatus?.state}: ${probeStatus?.error ?? ""}`);
check("bridge denied over-reach", after.stats.denied >= 7, JSON.stringify(after.stats));
check("bridge rate-limited the flood", after.stats.rateLimited > 0, JSON.stringify(after.stats));

// ---------- functional checks on the good plugins ----------
const heat = await evaluate(`(() => { const f = document.querySelector('iframe[data-plugin="acme.heatmap"]'); return f ? { h: f.getBoundingClientRect().height, sandbox: f.getAttribute("sandbox") } : null })()`);
check("heatmap frame on the page, sandbox=allow-scripts", heat?.sandbox === "allow-scripts", JSON.stringify(heat));
check("heatmap frame auto-sized (> 150px)", heat && heat.h > 150, String(heat?.h));
check("acme.heatmap active", after.statuses.find((s) => s.id === "acme.heatmap")?.state === "active");
check("sealpilot.hello active (in-page)", after.statuses.find((s) => s.id === "sealpilot.hello")?.state === "active");

// Find the heatmap render frame's CDP session (sandboxed frames are out-of-process targets).
async function heatmapSession() {
  for (const [sid] of frameSessions) {
    try {
      const v = await evaluate(`document.querySelector('[data-testid="heatmap-card"]') ? "yes" : "no"`, sid);
      if (v === "yes") return sid;
    } catch {}
  }
  return null;
}
let sid = await heatmapSession();
if (!sid) {
  // In-process frames: fall back to a frame execution context.
  check("found the heatmap frame over CDP", false, `sessions: ${[...frameSessions.values()].map((t) => t.type).join(",")}`);
} else {
  const origin = await evaluate(`String(self.origin)`, sid);
  check("frame origin is opaque", origin === "null", origin);
  const csp = await evaluate(`document.querySelector('meta[http-equiv="Content-Security-Policy"]').content`, sid);
  check("frame has the strict CSP meta", csp.includes("default-src 'none'") && csp.includes("connect-src 'none'"), csp);
  // Theme and language pushes.
  await evaluate(`[...document.querySelectorAll('.h-seg button')].find(b => b.textContent === 'dark').click()`);
  await evaluate(`[...document.querySelectorAll('.h-seg button')].find(b => b.textContent === '中文').click()`);
  await sleep(500);
  const env = JSON.parse(await evaluate(`JSON.stringify({ theme: document.documentElement.dataset.theme, title: document.querySelector('.sp-card-title').textContent, card: getComputedStyle(document.querySelector('.sp-card')).backgroundColor })`, sid));
  check("theme pushed into the frame", env.theme === "dark", JSON.stringify(env));
  check("lang pushed into the frame (zh title)", env.title === "按时段", env.title);
  // ui.open: confirmation drawn by the host, showing the domain.
  await evaluate(`[...document.querySelectorAll('button')].find(b => b.textContent === '文档').click()`, sid);
  await sleep(400);
  const openHost = await evaluate(`document.querySelector('[data-open-host]')?.textContent ?? null`);
  check("ui.open asks the host to confirm, showing the domain", openHost === "example.com", String(openHost));
  await evaluate(`[...document.querySelectorAll('.sp-dialog button')][0].click()`);
  // ui.dialog renders in the host page, outside the frame.
  await evaluate(`[...document.querySelectorAll('button')].find(b => b.textContent === '说明').click()`, sid);
  await sleep(400);
  const dlg = await evaluate(`document.querySelector('.sp-dialog h2')?.textContent ?? null`);
  check("ui.dialog rendered by the host", dlg === "统计方法", String(dlg));
  await evaluate(`document.querySelector('.sp-dialog button').click()`);
  // An event reaches the sandboxed plugin, which invalidates its cache: a new byHour call.
  const before = JSON.parse(await evaluate(`JSON.stringify(__smoke.calls)`)).filter((c) => c.includes("byHour")).length;
  await evaluate(`[...document.querySelectorAll('button')].find(b => b.textContent === 'Emit trade.closed').click()`);
  await sleep(800);
  const afterCalls = JSON.parse(await evaluate(`JSON.stringify(__smoke.calls)`)).filter((c) => c.includes("byHour")).length;
  check("trade.closed reached the sandboxed plugin and refetched", afterCalls > before, `${before} -> ${afterCalls}`);
}

// Error boundary: crash the in-page settings section; the rest of the page stays.
await evaluate(`[...document.querySelectorAll('[data-testid="hello-settings"] button')].pop().click()`);
await sleep(300);
const iso = JSON.parse(await evaluate(`JSON.stringify({ failed: document.querySelectorAll('[data-plugin-failed]').length, hello: !!document.querySelector('[data-testid="hello-card"]'), frames: document.querySelectorAll('iframe[data-plugin="acme.heatmap"]').length })`));
check("a crashing contribution shows a note", iso.failed >= 1, JSON.stringify(iso));
check("other contributions keep rendering", iso.hello && iso.frames >= 1, JSON.stringify(iso));

const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true });
writeFileSync(shotPath, Buffer.from(shot.data, "base64"));

ws.close();
cleanup();

const failed = checks.filter((c) => !c.ok);
for (const c of checks) console.log(`${c.ok ? "ok  " : "FAIL"} ${c.name}${c.detail && (!c.ok || process.env.VERBOSE) ? `  (${c.detail})` : ""}`);
if (process.env.VERBOSE) console.log("\nconsole:\n" + consoleLines.slice(0, 200).join("\n"));
console.log(`\n${checks.length - failed.length}/${checks.length} checks passed; screenshot: ${shotPath}`);
process.exit(failed.length ? 1 : 0);
