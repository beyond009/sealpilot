// The demo build's stand-in for export.reports's routes (gathered by web/src/demo/plugins.ts; never in the app
// build): the exports, the yearly summary and a review page made from the demo's trades the way the server lays
// them out. XLSX files are made only by the server.
import type { TripRow } from "../../../web/src/api";
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { demoFail, DemoFile } from "../../../web/src/demo/plugins";
import { ACCOUNTS, TRIPS, fillsOf } from "../../../web/src/demo/data";

const NOT_ADVICE = {
  en: "Not tax advice. Figures are what SealPilot recorded; rules differ by country. Check with a tax adviser before filing.",
  zh: "不构成税务建议。数字是 SealPilot 记录的结果，各国规则不同，报税前请咨询税务顾问。",
};

const yearOf = (ms: number, tz: number) => new Date(ms + tz * 60_000).getUTCFullYear();
const local = (ms: number, tz: number) => new Date(ms + tz * 60_000).toISOString().slice(0, 19).replace("T", " ");
const r2 = (x: number) => Math.round(x * 100) / 100;
const label = (id: number) => ACCOUNTS.find((a) => a.id === id)?.label ?? `#${id}`;
const exchange = (id: number) => ACCOUNTS.find((a) => a.id === id)?.exchange ?? "other";

function csv(header: string[], rows: (string | number)[][]): string {
  const cell = (v: string | number) => {
    const s = String(v);
    return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  return "\ufeff" + [header, ...rows].map((r) => r.map(cell).join(",")).join("\r\n") + "\r\n";
}

function filtered(q: URLSearchParams): TripRow[] {
  const tz = Number(q.get("tz") ?? 0);
  const day = (s: string | null, end: boolean) => (s ? Date.parse(`${s}T00:00:00Z`) - tz * 60_000 + (end ? 86_400_000 : 0) : null);
  const from = day(q.get("from"), false);
  const to = day(q.get("to"), true);
  const inst = (q.get("inst") ?? "").toUpperCase();
  return TRIPS.filter(
    (t) =>
      (!q.get("account") || t.account_id === Number(q.get("account"))) &&
      (!inst || t.inst.toUpperCase().includes(inst)) &&
      (!q.get("dir") || t.dir === q.get("dir")) &&
      (!q.get("outcome") || (q.get("outcome") === "win" ? t.net > 0 : t.net <= 0)) &&
      (from === null || t.closed_ms >= from) &&
      (to === null || t.closed_ms < to),
  ).sort((a, b) => b.closed_ms - a.closed_ms);
}

function summary(year: number, tz: number) {
  const trips = TRIPS.filter((t) => yearOf(t.closed_ms, tz) === year);
  const by = new Map<string, TripRow[]>();
  for (const t of trips) by.set(t.base, [...(by.get(t.base) ?? []), t]);
  const line = (asset: string, ts: TripRow[]) => ({
    asset,
    trades: ts.length,
    wins: ts.filter((t) => t.net > 0).length,
    realised: ts.reduce((s, t) => s + t.gross, 0),
    fees: ts.reduce((s, t) => s + t.fee, 0),
    funding: ts.reduce((s, t) => s + t.funding, 0),
    net: ts.reduce((s, t) => s + t.net, 0),
    gains: ts.filter((t) => t.net > 0).reduce((s, t) => s + t.net, 0),
    losses: ts.filter((t) => t.net < 0).reduce((s, t) => s + t.net, 0),
  });
  const assets = [...by.entries()].map(([a, ts]) => line(a, ts)).sort((a, b) => b.trades - a.trades || a.asset.localeCompare(b.asset));
  return { year, tz_offset_min: tz, from_ms: 0, to_ms: 0, assets, total: line("TOTAL", trips), unattached_funding: -3.42, carried: trips.filter((t) => t.carried).length, accounts: {} };
}

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const money = (x: number) => `${x < 0 ? "−" : x > 0 ? "+" : ""}$${Math.abs(x).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;

/** The review page, laid out like the server's (KPIs, equity, months, rule costs, best and worst, coins). */
function review(year: number, tz: number, zh: boolean): string {
  const s = summary(year, tz);
  const trips = TRIPS.filter((t) => yearOf(t.closed_ms, tz) === year).sort((a, b) => a.closed_ms - b.closed_ms);
  const w = 640;
  const h = 180;
  let eq = 0;
  const pts = trips.map((t) => (eq += t.net));
  const lo = Math.min(0, ...pts);
  const hi = Math.max(0, ...pts);
  const y = (v: number) => h - 10 - ((v - lo) / (hi - lo || 1)) * (h - 20);
  const path = pts.map((v, i) => `${i ? "L" : "M"}${((i / Math.max(1, pts.length - 1)) * w).toFixed(1)},${y(v).toFixed(1)}`).join("");
  const months = Array.from({ length: 12 }, (_, m) => trips.filter((t) => new Date(t.closed_ms + tz * 60_000).getUTCMonth() === m).reduce((a, t) => a + t.net, 0));
  const mMax = Math.max(1, ...months.map(Math.abs));
  const bars = months
    .map((v, m) => {
      const bh = (Math.abs(v) / mMax) * 70;
      return `<rect x="${m * 53 + 6}" y="${v >= 0 ? 80 - bh : 80}" width="40" height="${bh.toFixed(1)}" fill="${v >= 0 ? "#4f7a63" : "#a0574f"}"/><text x="${m * 53 + 26}" y="172" font-size="11" text-anchor="middle" fill="#6b6f76">${m + 1}</text>`;
    })
    .join("");
  const rules = new Map<string, { n: number; net: number }>();
  for (const t of trips) for (const r of t.rules) rules.set(r, { n: (rules.get(r)?.n ?? 0) + 1, net: (rules.get(r)?.net ?? 0) + t.net });
  const sorted = [...trips].sort((a, b) => b.net - a.net);
  const tr = (t: TripRow) => `<tr><td>${local(t.closed_ms, tz).slice(0, 10)}</td><td>${esc(t.inst)}</td><td>${t.dir}</td><td class="n ${t.net >= 0 ? "pos" : "neg"}">${money(t.net)}</td></tr>`;
  const T = (en: string, cn: string) => (zh ? cn : en);
  const wins = trips.filter((t) => t.net > 0).length;
  return `<!DOCTYPE html><html lang="${zh ? "zh" : "en"}"><head><meta charset="utf-8"><title>${year} ${T("trading review", "年度交易回顾")}</title><style>
body{font:14px/1.5 system-ui,sans-serif;color:#24272b;max-width:860px;margin:0 auto;padding:28px 22px;background:#fbfbfa}
h1{font-size:26px;margin:0 0 4px}h2{font-size:16px;margin:28px 0 10px;border-bottom:1px solid #e3e3df;padding-bottom:6px}
.kpis{display:grid;grid-template-columns:repeat(4,1fr);gap:10px}.kpi{background:#fff;border:1px solid #e3e3df;border-radius:8px;padding:10px}.kpi b{display:block;font-size:18px}
table{width:100%;border-collapse:collapse}td,th{padding:5px 6px;border-bottom:1px solid #eeeeea;text-align:left}.n{text-align:right;font-variant-numeric:tabular-nums}.pos{color:#3f6b52}.neg{color:#9a4a42}
.hint{background:#eef0ee;padding:8px 12px;border-radius:6px;font-size:13px}.legal{margin-top:28px;font-size:12.5px;color:#6b6f76}.cols{display:grid;grid-template-columns:1fr 1fr;gap:18px}
@media print{.hint{display:none}body{background:#fff}}@page{size:A4;margin:14mm}
</style></head><body>
<p class="hint">${T("Use Print → Save as PDF to keep this page. (Demo: made from the demo's trades.)", "用 打印 → 另存为 PDF 保存本页。（演示：由演示交易生成。）")}</p>
<h1>${year} ${T("trading review", "年度交易回顾")}</h1><p style="color:#6b6f76">${T("All accounts", "全部账户")} · UTC${tz >= 0 ? "+" : "−"}${Math.abs(tz / 60)}</p>
<div class="kpis"><div class="kpi">${T("Net", "净盈亏")}<b class="${s.total.net >= 0 ? "pos" : "neg"}">${money(s.total.net)}</b></div><div class="kpi">${T("Trades", "交易笔数")}<b>${trips.length}</b></div><div class="kpi">${T("Win rate", "胜率")}<b>${trips.length ? Math.round((wins / trips.length) * 100) : 0}%</b></div><div class="kpi">${T("Fees + funding", "手续费 + 资金费")}<b>${money(s.total.fees + s.total.funding)}</b></div></div>
<h2>${T("Equity curve", "权益曲线")}</h2><svg viewBox="0 0 ${w} ${h}" width="100%"><line x1="0" x2="${w}" y1="${y(0)}" y2="${y(0)}" stroke="#d6d6d1"/><path d="${path}" fill="none" stroke="#4d6a86" stroke-width="2"/></svg>
<h2>${esc(T("Monthly P&L", "月度盈亏"))}</h2><svg viewBox="0 0 640 180" width="100%"><line x1="0" x2="640" y1="80" y2="80" stroke="#d6d6d1"/>${bars}</svg>
<h2>${T("What broken rules cost", "违规的代价")}</h2><table>${[...rules.entries()].map(([r, v]) => `<tr><td>${esc(r)}</td><td class="n">${v.n}×</td><td class="n ${v.net >= 0 ? "pos" : "neg"}">${money(v.net)}</td></tr>`).join("") || `<tr><td>${T("No rule broken.", "没有违规。")}</td></tr>`}</table>
<div class="cols"><div><h2>${T("Best trades", "最好的交易")}</h2><table>${sorted.slice(0, 5).map(tr).join("")}</table></div><div><h2>${T("Worst trades", "最差的交易")}</h2><table>${sorted.slice(-5).reverse().map(tr).join("")}</table></div></div>
<h2>${T("By coin", "按币种")}</h2><table><tr><th>${T("Coin", "币种")}</th><th class="n">${T("Trades", "笔数")}</th><th class="n">${T("Realized", "已实现")}</th><th class="n">${T("Fees", "手续费")}</th><th class="n">${T("Net", "净盈亏")}</th></tr>${s.assets.map((l) => `<tr><td>${esc(l.asset)}</td><td class="n">${l.trades}</td><td class="n">${money(l.realised)}</td><td class="n">${money(l.fees)}</td><td class="n ${l.net >= 0 ? "pos" : "neg"}">${money(l.net)}</td></tr>`).join("")}</table>
<p class="legal">${zh ? NOT_ADVICE.zh : NOT_ADVICE.en}</p></body></html>`;
}

const TRADE_COLUMNS = ["account_id", "account", "exchange", "key", "inst", "base", "dir", "opened_local", "closed_local", "entry_px", "exit_px", "max_qty", "notional", "gross", "fee", "funding", "net", "rules"];
const FILL_COLUMNS = ["type", "account_id", "exchange", "time_utc", "ts_ms", "inst", "side", "pos_side", "price", "qty", "fee_usd", "realized_usd", "amount_usd", "maker", "trade_id", "order_id"];

const demo: PluginDemo = {
  route(key, q, _b, env) {
    const tz = Number(q.get("tz") ?? 0);
    const year = Number(q.get("year") ?? new Date().getUTCFullYear());
    switch (key) {
      case "GET /years": {
        const by = new Map<number, { trades: number; net: number }>();
        for (const t of TRIPS) {
          const y = yearOf(t.closed_ms, tz);
          const e = by.get(y) ?? { trades: 0, net: 0 };
          by.set(y, { trades: e.trades + 1, net: e.net + t.net });
        }
        return { years: [...by.entries()].sort((a, b) => b[0] - a[0]).map(([y, v]) => ({ year: y, ...v })), trades: TRIPS.length, journal: { notes: true, plans: true } };
      }
      case "GET /tax":
        return summary(year, tz);
      case "GET /tax.csv": {
        const s = summary(year, tz);
        const rows = [...s.assets, s.total].map((l) => [l.asset, l.trades, l.wins, r2(l.realised), r2(l.fees), r2(l.funding), r2(l.net), r2(l.gains), r2(l.losses)]);
        rows.push([env.lang() === "zh" ? NOT_ADVICE.zh : NOT_ADVICE.en]);
        return new DemoFile(csv(["asset", "trades", "wins", "realised_usd", "fees_usd", "funding_usd", "net_usd", "gains_usd", "losses_usd"], rows), "text/csv; charset=utf-8");
      }
      case "GET /trades.csv":
        return new DemoFile(
          csv(
            TRADE_COLUMNS,
            filtered(q).map((t) => [t.account_id, label(t.account_id), exchange(t.account_id), t.key, t.inst, t.base, t.dir, local(t.opened_ms, tz), local(t.closed_ms, tz), t.entry_px, t.exit_px, t.max_qty, r2(t.notional), r2(t.gross), r2(t.fee), r2(t.funding), r2(t.net), t.rules.join(" ")]),
          ),
          "text/csv; charset=utf-8",
        );
      case "GET /fills.csv":
        return new DemoFile(
          csv(
            FILL_COLUMNS,
            filtered(q)
              .slice(0, 400)
              .flatMap((t) => fillsOf(t).map((f, i) => ["fill", t.account_id, exchange(t.account_id), new Date(f.ts).toISOString().slice(0, 19).replace("T", " "), Math.round(f.ts), t.inst, f.side, f.pos_side, f.px, f.qty, f.fee_usd, f.realized_usd, "", f.maker ? 1 : 0, `${t.key}-${i}`, ""])),
          ),
          "text/csv; charset=utf-8",
        );
      case "GET /review":
        return new DemoFile(review(year, tz, (q.get("lang") ?? env.lang()) === "zh"), "text/html; charset=utf-8");
      case "GET /trades.xlsx":
      case "GET /fills.xlsx":
      case "GET /tax.xlsx":
        demoFail(409, env.lang() === "zh" ? "演示只生成 CSV；服务器还能生成 XLSX。" : "The demo makes CSV only; the server makes XLSX too.");
    }
    return undefined;
  },
};

export default demo;
