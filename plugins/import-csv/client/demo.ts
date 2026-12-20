// The demo build's stand-in for import.csv's routes (gathered by web/src/demo/plugins.ts; never in the app
// build). It reads uploaded files in the browser the way the server does in outline: the layout from the header
// (Binance futures, the generic template, otherwise a hand mapping), numbers and times checked row by row, rows
// already imported counted as duplicates, undo. The demo's trades do not change.
import type { Account } from "../../../web/src/api";
import type { PluginDemo } from "../../../web/src/demo/plugins";
import { demoFail, DemoFile, RAW_BODY, RAW_SIZE } from "../../../web/src/demo/plugins";
import { ACCOUNTS, NOW } from "../../../web/src/demo/data";
import SAMPLE from "./sample.csv?raw";

const DAY = 86_400_000;
const TEMPLATE = "\ufeffdate,time,symbol,side,qty,price,fee,fee_currency,trade_id\r\n2025-03-01,09:30:00,BTCUSDT,buy,0.01,84250.5,0.42,USDT,\r\n2025-03-01,14:05:12,BTCUSDT,sell,0.01,85120,0.43,USDT,\r\n";

type Fmt = { id: string; name: string; venue: string; contracts: boolean };
const FORMATS: (Fmt & { match: (h: string[]) => boolean })[] = [
  { id: "binance_futures", name: "Binance futures trade history", venue: "binance", contracts: false, match: (h) => h.includes("date(utc)") && h.includes("realized profit") },
  { id: "okx", name: "OKX trade history", venue: "okx", contracts: true, match: (h) => h.some((x) => x.startsWith("time(utc")) && h.includes("trade id") },
  { id: "generic", name: "Trade journal (generic)", venue: "other", contracts: false, match: (h) => h.includes("symbol") && h.includes("side") && (h.includes("qty") || h.includes("quantity")) },
];
const ALIASES: Record<string, string[]> = {
  time: ["date(utc)", "datetime", "time(utc)", "timestamp", "time"],
  date: ["date"],
  clock: ["time"],
  symbol: ["symbol", "instrument", "pair", "market"],
  side: ["side", "direction"],
  qty: ["quantity", "qty", "size", "amount (coin)"],
  price: ["price", "fill price", "avg price"],
  fee: ["fee", "fees", "commission"],
  fee_ccy: ["fee coin", "fee_currency", "fee currency"],
  realized: ["realized profit", "realized pnl", "pnl"],
  trade_id: ["trade id", "trade_id", "id"],
};

type RowError = { line: number; field: string | null; code: string; value: string; message: string };
type Import = {
  id: number;
  account_id: number;
  created_account: number;
  file_name: string;
  format: string;
  file_kind: string;
  rows: number;
  new_fills: number;
  new_income: number;
  duplicates: number;
  errors: number;
  skipped: number;
  first_ms: number | null;
  last_ms: number | null;
  status: string;
  created_at: number;
  undone_at: number | null;
  keys: string[];
};

let imports: Import[] = [
  {
    id: 1,
    account_id: ACCOUNTS[0].id,
    created_account: 0,
    file_name: "okx-trade-history-2024H2.csv",
    format: "okx",
    file_kind: "csv",
    rows: 412,
    new_fills: 398,
    new_income: 0,
    duplicates: 14,
    errors: 0,
    skipped: 0,
    first_ms: Date.UTC(2024, 6, 1),
    last_ms: Date.UTC(2024, 11, 31),
    status: "done",
    created_at: NOW - 6 * DAY,
    undone_at: null,
    keys: [],
  },
];
const known = new Set<string>();

function splitLine(line: string, d: string): string[] {
  const out: string[] = [];
  let cur = "";
  let q = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (q) {
      if (c === '"' && line[i + 1] === '"') {
        cur += '"';
        i++;
      } else if (c === '"') q = false;
      else cur += c;
    } else if (c === '"') q = true;
    else if (c === d) {
      out.push(cur.trim());
      cur = "";
    } else cur += c;
  }
  out.push(cur.trim());
  return out;
}

function read(text: string, opts: { mapping?: Record<string, number>; tz_offset_min?: number }) {
  const lines = text.replace(/^\ufeff/, "").split(/\r?\n/).filter((l) => l.trim() !== "");
  if (lines.length === 0) demoFail(400, "the file is empty");
  const d = [",", ";", "\t"].sort((a, b) => lines[0].split(b).length - lines[0].split(a).length)[0];
  const headers = splitLine(lines[0], d);
  const norm = headers.map((h) => h.toLowerCase());
  const fmt = opts.mapping ? null : FORMATS.find((f) => f.match(norm)) ?? null;
  let mapping: Record<string, number> = {};
  if (opts.mapping) mapping = opts.mapping;
  else if (fmt) {
    const used = new Set<number>();
    for (const [field, names] of Object.entries(ALIASES)) {
      const i = norm.findIndex((h, j) => !used.has(j) && names.includes(h));
      if (i >= 0 && !(field === "clock" && mapping.time !== undefined)) {
        mapping[field] = i;
        used.add(i);
      }
    }
    if (mapping.date !== undefined && mapping.clock === undefined && mapping.time === undefined) {
      mapping.time = mapping.date;
      delete mapping.date;
    }
  }
  const needs = Object.keys(mapping).length === 0;
  const tz = opts.tz_offset_min ?? 0;
  const rows: { line: number; cells: string[]; record: Record<string, unknown> | null; error: RowError | null; skipped: string | null }[] = [];
  const errors: RowError[] = [];
  const symbols: Record<string, number> = {};
  const keys: string[] = [];
  let first: number | null = null;
  let last: number | null = null;
  lines.slice(1).forEach((l, i) => {
    const line = i + 2;
    const cells = splitLine(l, d);
    let error: RowError | null = null;
    let record: Record<string, unknown> | null = null;
    if (!needs) {
      const cell = (f: string) => (mapping[f] === undefined ? "" : cells[mapping[f]] ?? "");
      const when = mapping.time !== undefined ? cell("time") : `${cell("date")} ${cell("clock")}`;
      const ts = Date.parse(when.replace(" ", "T") + "Z") - tz * 60_000;
      const qty = Number(cell("qty").replace(/[^\d.eE+-]/g, "") || "x");
      const px = Number(cell("price"));
      const side = cell("side").toLowerCase();
      if (Number.isNaN(ts)) error = { line, field: "time", code: "bad_time", value: when, message: "not a date or time" };
      else if (!["buy", "sell", "long", "short"].some((s) => side.includes(s))) error = { line, field: "side", code: "bad_side", value: cell("side"), message: "not buy or sell" };
      else if (Number.isNaN(qty)) error = { line, field: "qty", code: "bad_number", value: cell("qty"), message: "not a number" };
      else if (!(px > 0)) error = { line, field: "price", code: Number.isNaN(px) ? "bad_number" : "bad_price", value: cell("price"), message: "bad price" };
      else {
        record = { type: "fill", inst: cell("symbol"), ts, side: side.includes("sell") ? "sell" : "buy", px, qty };
        symbols[cell("symbol")] = (symbols[cell("symbol")] ?? 0) + 1;
        keys.push(`${Math.floor(ts / 1000)}|${cell("symbol")}|${side}|${qty}|${px}`);
        first = first === null ? ts : Math.min(first, ts);
        last = last === null ? ts : Math.max(last, ts);
      }
      if (error) errors.push(error);
    }
    if (rows.length < 20) rows.push({ line, cells, record, error, skipped: null });
  });
  return { headers, fmt, mapping, needs, rows, errors, symbols, keys, first, last, total: lines.length - 1, d };
}

const demo: PluginDemo = {
  route(key, q, b) {
    const text = typeof b[RAW_BODY] === "string" ? (b[RAW_BODY] as string) : "";
    const opts = JSON.parse(q.get("opts") || "{}") as { mapping?: Record<string, number>; tz_offset_min?: number; skip_errors?: boolean; account?: number; new_account?: { label: string; exchange?: string } };
    switch (key) {
      case "GET /formats":
        return { formats: FORMATS.map(({ match: _m, ...f }) => f), max_bytes: 20 * 1024 * 1024, max_rows: 200_000, sample: true };
      case "GET /sample.csv":
        return new DemoFile(SAMPLE, "text/csv; charset=utf-8");
      case "GET /template.csv":
        return new DemoFile(TEMPLATE, "text/csv; charset=utf-8");
      case "POST /preview": {
        if (text.startsWith("PK")) demoFail(400, "The demo reads CSV files only; the server reads XLSX too.");
        const r = read(text, opts);
        return {
          name: q.get("name") ?? "file",
          size: Number(b[RAW_SIZE] ?? text.length),
          kind: r.d === ";" ? "csv;" : "csv",
          format: r.fmt && { id: r.fmt.id, name: r.fmt.name, venue: r.fmt.venue, contracts: r.fmt.contracts },
          needs_mapping: r.needs,
          header_row: 0,
          headers: r.headers,
          mapping: r.mapping,
          tz_offset_min: r.fmt?.id === "binance_futures" ? 0 : null,
          rows: r.rows,
          total: r.total,
          errors: r.errors.length,
          error_rows: r.errors.slice(0, 200),
          skipped: 0,
          symbols: r.symbols,
          unpriced_fees: [],
          computed_realized: r.mapping.realized === undefined && !r.needs,
          first_ms: r.first,
          last_ms: r.last,
        };
      }
      case "POST /import": {
        const r = read(text, opts);
        if (r.needs) demoFail(400, "map the columns first");
        if (r.errors.length > 0 && !opts.skip_errors) demoFail(422, `${r.errors.length} rows could not be read`, { errors: r.errors.length, error_rows: r.errors.slice(0, 200) });
        const fresh = r.keys.filter((k) => !known.has(k));
        let account = opts.account ?? 0;
        let created = false;
        if (!opts.account) {
          account = 100 + imports.length;
          created = true;
          // The new manual account shows on the accounts page (its trades stay out of the demo's figures).
          ACCOUNTS.push({ id: account, exchange: (opts.new_account?.exchange ?? "other") as Account["exchange"], label: opts.new_account?.label || "Imported", account_kind: "manual", ip_restricted: null, created_at: Date.now(), last_sync_at: null, sync_error: null, trades: Math.floor(fresh.length / 2), syncing: false, history_running: false });
        }
        const res = { import_id: null as number | null, account, created_account: created, rows: r.total, new_fills: fresh.length, new_income: 0, duplicates: r.keys.length - fresh.length, errors: r.errors.length, skipped: 0, trades: Math.floor(fresh.length / 2) };
        if (fresh.length === 0) return res;
        fresh.forEach((k) => known.add(k));
        const id = Math.max(0, ...imports.map((x) => x.id)) + 1;
        imports = [{ id, account_id: account, created_account: created ? 1 : 0, file_name: q.get("name") ?? "file.csv", format: r.fmt?.id ?? "mapped", file_kind: "csv", rows: r.total, new_fills: fresh.length, new_income: 0, duplicates: res.duplicates, errors: r.errors.length, skipped: 0, first_ms: r.first, last_ms: r.last, status: "done", created_at: Date.now(), undone_at: null, keys: fresh }, ...imports];
        return { ...res, import_id: id };
      }
      case "GET /imports":
        return { imports: imports.map(({ keys: _k, ...x }) => x) };
    }
    const undo = key.match(/^DELETE \/imports\/(\d+)$/);
    if (undo) {
      const it = imports.find((x) => x.id === Number(undo[1]));
      if (!it) demoFail(404, "no such import");
      if (it.status === "undone") demoFail(409, "this import was already undone");
      it.keys.forEach((k) => known.delete(k));
      imports = imports.map((x) => (x.id === it.id ? { ...x, status: "undone", undone_at: Date.now() } : x));
      return { ok: true, deleted_fills: it.new_fills, deleted_income: it.new_income, trades: 0 };
    }
    return undefined;
  },
};

export default demo;
