export function money(v: number, compact = false): string {
  const sign = v > 0 ? "+" : v < 0 ? "−" : "";
  const a = Math.abs(v);
  if (compact && a >= 1000) return `${sign}${(a / 1000).toFixed(a >= 10000 ? 0 : 1)}k`;
  return `${sign}${a.toLocaleString(undefined, { maximumFractionDigits: a >= 100 ? 0 : 2 })}`;
}

export function pct(v: number | null | undefined): string {
  return v === null || v === undefined ? "—" : `${(v * 100).toFixed(1)}%`;
}

export function num(v: number | null | undefined, digits = 2): string {
  return v === null || v === undefined ? "—" : v.toFixed(digits);
}

export function shortDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

export function dateTime(ms: number): string {
  const d = new Date(ms);
  return `${shortDate(ms)} ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

export function dateTimeSec(ms: number): string {
  const d = new Date(ms);
  return `${dateTime(ms)}:${String(d.getSeconds()).padStart(2, "0")}`;
}

export function holdText(ms: number, lang: "en" | "zh"): string {
  const h = ms / 3_600_000;
  if (h >= 48) return lang === "zh" ? `${(h / 24).toFixed(1)} 天` : `${(h / 24).toFixed(1)} d`;
  if (h >= 1) return lang === "zh" ? `${h.toFixed(1)} 小时` : `${h.toFixed(1)} h`;
  if (ms < 60_000) {
    const s = Math.max(0, Math.floor(ms / 1000));
    return lang === "zh" ? `${s} 秒` : `${s} s`;
  }
  return lang === "zh" ? `${Math.round(ms / 60000)} 分钟` : `${Math.round(ms / 60000)} min`;
}

/** This browser's IANA time zone, e.g. "Asia/Shanghai". */
export function browserZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
}

/** Every IANA zone the browser knows, the given ones included. */
export function allZones(...keep: (string | null | undefined)[]): string[] {
  const known = (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.("timeZone") ?? [];
  return [...new Set([...known, "UTC", ...keep.filter((z): z is string => !!z)])].sort();
}

/** Minutes east of UTC, as the server expects. */
export function tzOffset(): number {
  return -new Date().getTimezoneOffset();
}

/** Class for a profit or loss figure: "pos" above zero, "neg" below (blue / red in the stylesheet). */
export function tone(v: number): string {
  return v > 0 ? "pos" : v < 0 ? "neg" : "";
}

/** A price with about `digits` significant figures, never in exponent form (118,074 not 1.1807e+5). */
export function price(v: number, digits = 5): string {
  if (!Number.isFinite(v)) return "—";
  const a = Math.abs(v);
  const decimals = a === 0 ? 0 : Math.max(0, digits - 1 - Math.floor(Math.log10(a)));
  return v.toLocaleString("en-US", { minimumFractionDigits: Math.min(decimals, 12), maximumFractionDigits: Math.min(decimals, 12), useGrouping: a >= 10_000 });
}
