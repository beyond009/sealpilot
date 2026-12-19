// Mock backends for the harness: the plugins' own /api/p/<id>/rpc/<method> routes.

export interface SmokeState {
  reports: { where: string; results: { name: string; blocked: boolean; detail: string }[] }[];
  calls: string[];
}

function rng(seed: number) {
  return () => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed / 2 ** 32;
  };
}

const state = { trades: 7, net: 182.4, wins: 4, bump: 0 };

export function closeTrade(): { key: string; pnl: number } {
  const r = rng(Date.now() & 0xffff);
  const pnl = Math.round((r() - 0.42) * 12000) / 100;
  state.trades += 1;
  state.net += pnl;
  if (pnl > 0) state.wins += 1;
  state.bump += 1;
  return { key: `BTC-${1000 + state.trades}`, pnl };
}

function heatmap() {
  const r = rng(20261219 + state.bump);
  return Array.from({ length: 7 }, (_, d) =>
    Array.from({ length: 24 }, (_, h) => {
      const active = h >= 7 && h <= 23 && d < 6 ? 1 : 0.25;
      const v = (r() - 0.45) * 240 * active * (r() < 0.3 ? 0 : 1);
      return Math.round(v * 100) / 100;
    }),
  );
}

const json = (v: unknown, status = 200) => new Response(JSON.stringify(v), { status, headers: { "content-type": "application/json" } });

export function mockFetch(smoke: SmokeState, cfg: { canary: string; udpPort: number }): typeof fetch {
  return async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    smoke.calls.push(`${init?.method ?? "GET"} ${url}`);
    const body = typeof init?.body === "string" ? JSON.parse(init.body) : null;
    await new Promise((r) => setTimeout(r, 120));
    switch (url) {
      case "/api/p/sealpilot.hello/rpc/summary":
        return json({ trades: state.trades, net: state.net, winRate: state.wins / state.trades });
      case "/api/p/acme.heatmap/rpc/byHour":
        return json({ cells: heatmap(), currency: "USDT" });
      case "/api/p/evil.probe/rpc/config":
        return json(cfg);
      case "/api/p/evil.probe/rpc/report":
        smoke.reports.push(body);
        return json({ ok: true });
      default:
        return json({ error: "not found" }, 404);
    }
  };
}
