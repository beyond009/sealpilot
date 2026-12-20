// Target (b): the real server. Starts the debug sealpilot binary (built with web/dist embedded and the test-only
// `e2e-mock` feature) on a temporary data directory and port, with a fresh master key, plus a mock HTTP server on
// another loopback port that also plays a Bybit account (bybit-mock.ts). The first-run
// setup token is read from the server's log. Nothing here touches real data or the network beyond 127.0.0.1.
import { spawn, type ChildProcess } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import { createServer as createNetServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { bybit } from "./bybit-mock";
import type { MockRequest } from "./env";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, "../../..");

function freePort(): Promise<number> {
  return new Promise((ok, fail) => {
    const s = createNetServer();
    s.once("error", fail);
    s.listen(0, "127.0.0.1", () => {
      const port = (s.address() as { port: number }).port;
      s.close(() => ok(port));
    });
  });
}

/** Answers Bybit's paths (bybit-mock.ts) and anything else with 404, and remembers what it was asked; GET /__requests
 * lists it. */
function startMock(port: number): Promise<Server> {
  const seen: MockRequest[] = [];
  const server = createServer((req, res) => {
    if (req.url === "/__requests") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(seen));
      return;
    }
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      seen.push({ method: req.method ?? "", url: req.url ?? "", body: body.slice(0, 2000), key: String(req.headers["x-bapi-api-key"] ?? "") || undefined });
      const b = bybit(req);
      if (b) {
        res.writeHead(b.status, { "content-type": "application/json" });
        res.end(JSON.stringify(b.body));
        return;
      }
      res.writeHead(404, { "content-type": "text/plain" });
      res.end("not here (e2e mock)");
    });
  });
  return new Promise((ok) => server.listen(port, "127.0.0.1", () => ok(server)));
}

export default async function globalSetup() {
  const bin = process.env.E2E_SERVER_BIN ?? join(ROOT, "target/debug/sealpilot");
  if (!existsSync(bin)) throw new Error(`no server binary at ${bin}: run \`cargo build -p sealpilot --features e2e-mock\` (after \`npm run build\`) or set E2E_SERVER_BIN`);
  const dir = mkdtempSync(join(tmpdir(), "sealpilot-e2e-"));
  const [port, mockPort] = [await freePort(), await freePort()];
  const mock = await startMock(mockPort);
  const log: string[] = [];
  const child: ChildProcess = spawn(bin, [], {
    cwd: dir,
    env: {
      PATH: process.env.PATH ?? "",
      HOME: dir,
      SEALPILOT_BIND: `127.0.0.1:${port}`,
      SEALPILOT_DATA_DIR: join(dir, "data"),
      SEALPILOT_MASTER_KEY: randomBytes(32).toString("base64"),
      RUST_LOG: "info",
      // Read only by a binary built with the test-only `e2e-mock` feature: Bybit goes to the mock.
      SEALPILOT_E2E_EXCHANGE_URL: `http://127.0.0.1:${mockPort}`,
      NO_COLOR: "1",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const token = await new Promise<string>((ok, fail) => {
    let tok: string | null = null;
    const timer = setTimeout(() => fail(new Error(`server did not start in 60 s:\n${log.join("")}`)), 60_000);
    const onData = (b: Buffer) => {
      // eslint-disable-next-line no-control-regex
      const text = b.toString().replace(/\x1b\[[0-9;]*m/g, "");
      log.push(text);
      tok ??= /setup token to create the admin password: ([0-9a-f]+)/.exec(text)?.[1] ?? null;
      if (tok && /listening on http:\/\//.test(log.join(""))) {
        clearTimeout(timer);
        ok(tok);
      }
    };
    child.stdout!.on("data", onData);
    child.stderr!.on("data", onData);
    child.once("exit", (code) => {
      clearTimeout(timer);
      fail(new Error(`server exited (${code}) before it was ready:\n${log.join("")}`));
    });
  });
  process.env.E2E_SERVER_URL = `http://127.0.0.1:${port}`;
  process.env.E2E_SETUP_TOKEN = token;
  process.env.E2E_MOCK_URL = `http://127.0.0.1:${mockPort}`;

  return async () => {
    child.kill("SIGTERM");
    await new Promise((r) => setTimeout(r, 300));
    if (child.exitCode === null) child.kill("SIGKILL");
    mock.close();
    // The server's log goes with the test output (useful when a test failed); the data directory goes away.
    try {
      writeFileSync(resolve(HERE, "../../test-results/server.log"), log.join(""));
    } catch {
      /* no test-results folder */
    }
    rmSync(dir, { recursive: true, force: true });
  };
}
