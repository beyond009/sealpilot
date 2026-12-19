// The logic behind the install consent dialog and the Market tab, kept out of the components so it can be tested.
// The server decides what needs consent (`consent_required`) and refuses an install without it; the dialog only
// makes the owner tick each of those permissions.

export type Risk = "low" | "medium" | "high";
export type Trust = "official" | "reviewed" | "developer";
export type Localized = Record<string, string>;

export interface PermissionRow {
  permission: string;
  risk: Risk;
}

export interface DiffLine {
  change: "added" | "widened" | "removed" | "narrowed" | "unchanged";
  permission: string;
  previous?: string;
  risk: Risk;
  grants: string;
}

export interface Attestation {
  status: "verified" | "failed" | "unchecked" | "none";
  url?: string;
  identity?: string;
  detail?: string;
}

/** What `POST /kernel/install/upload` and `/kernel/install/market` answer. */
export interface Staged {
  token: string;
  id: string;
  version: string;
  name: Localized | null;
  description: Localized | null;
  license: string | null;
  repository: string | null;
  sha256: string;
  size: number;
  source: "upload" | "market";
  signer: { name: string; key_id: string; official: boolean };
  trust: Trust;
  world: string | null;
  permissions: PermissionRow[];
  risk: Risk;
  llm: { purpose: Localized } | null;
  warnings: string[];
  attestation: Attestation;
  upgrade: { from: string; diff: { lines: DiffLine[]; llm_purpose_changed: boolean }; widened: boolean } | null;
  consent_required: string[];
  expires_in_s: number;
}

const ORDER: Record<Risk, number> = { high: 0, medium: 1, low: 2 };

/** Highest risk first, then by name. */
export function byRisk<T extends { permission: string; risk: Risk }>(rows: T[]): T[] {
  return [...rows].sort((a, b) => ORDER[a.risk] - ORDER[b.risk] || a.permission.localeCompare(b.permission));
}

export function topRisk(rows: { risk: Risk }[]): Risk | null {
  if (rows.some((r) => r.risk === "high")) return "high";
  if (rows.some((r) => r.risk === "medium")) return "medium";
  return rows.length ? "low" : null;
}

export interface ConsentRow extends PermissionRow {
  /** The owner must tick it. */
  needsConsent: boolean;
  /** For an upgrade: how it changed. */
  change: DiffLine["change"] | null;
  previous?: string;
}

/**
 * Every permission of the new version, highest risk first. Those in `consent_required` need a tick. For an
 * upgrade, removed permissions are listed too (as removed, no tick).
 */
export function consentRows(s: Staged): ConsentRow[] {
  const required = new Set(s.consent_required);
  const lines = new Map((s.upgrade?.diff.lines ?? []).map((l) => [l.permission, l]));
  // The diff keys permissions without their filter (`read:trades`), the manifest lists them with it.
  const keyOf = (p: string) => p.replace(/\{.*\}$/, "");
  const rows: ConsentRow[] = s.permissions.map((p) => {
    const line = lines.get(p.permission) ?? lines.get(keyOf(p.permission));
    return {
      ...p,
      needsConsent: required.has(p.permission) || required.has(keyOf(p.permission)),
      change: s.upgrade ? (line?.change ?? "unchanged") : null,
      previous: line?.previous,
    };
  });
  for (const l of s.upgrade?.diff.lines ?? []) {
    if (l.change === "removed") rows.push({ permission: l.permission, risk: l.risk, needsConsent: false, change: "removed", previous: l.previous });
  }
  // A permission that needs consent but is not in the list (should not happen) is still shown, so it can be ticked.
  for (const p of s.consent_required) {
    if (!rows.some((r) => r.permission === p || keyOf(r.permission) === p)) rows.push({ permission: p, risk: "high", needsConsent: true, change: s.upgrade ? "added" : null });
  }
  return byRisk(rows);
}

export interface ConsentState {
  missing: string[];
  canInstall: boolean;
  /** At least one high-risk permission needs a tick. */
  highRisk: boolean;
}

export function consentState(s: Staged, ticked: ReadonlySet<string>, now = Date.now(), stagedAt = now): ConsentState {
  const missing = s.consent_required.filter((p) => !ticked.has(p));
  const expired = now - stagedAt > s.expires_in_s * 1000;
  const rows = consentRows(s);
  return {
    missing,
    canInstall: missing.length === 0 && !expired,
    highRisk: rows.some((r) => r.needsConsent && r.risk === "high"),
  };
}

/** The permission names the server expects for a ticked row (the `consent_required` spelling). */
export function consentKey(s: Staged, row: ConsentRow): string {
  if (s.consent_required.includes(row.permission)) return row.permission;
  const k = row.permission.replace(/\{.*\}$/, "");
  return s.consent_required.includes(k) ? k : row.permission;
}

export function confirmBody(s: Staged, ticked: ReadonlySet<string>, enable: boolean) {
  return { token: s.token, consent: s.consent_required.filter((p) => ticked.has(p)), enable };
}

/** Ticks every required permission (the "agree to all" button), or none. */
export function tickAll(s: Staged, on: boolean): Set<string> {
  return new Set(on ? s.consent_required : []);
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

export function shortHash(h: string): string {
  return h.length > 16 ? `${h.slice(0, 8)}…${h.slice(-8)}` : h;
}

// ---- market ----

export interface IndexEntry {
  id: string;
  name: Localized;
  description: Localized;
  version: string;
  api: string;
  kind: string;
  category: string | null;
  license: string | null;
  repository: string | null;
  commit: string | null;
  file: string;
  url: string;
  signature_url: string;
  attestation_url?: string;
  sha256: string;
  size: number;
  permissions: PermissionRow[];
  risk: Risk;
  published_at: string;
}

export interface MarketItem {
  entry: IndexEntry;
  tier: Trust;
  installed_version: string | null;
  update_available: boolean;
  revoked: { reason: string; revoked_at: string } | null;
}

export type Market =
  | { configured: false }
  | {
      configured: true;
      index_url: string;
      generated_at: string;
      signer: { name: string; key_id: string; official: boolean };
      plugins: MarketItem[];
      categories: string[];
      installed_revoked: { id: string; version: string; reason: string; revoked_at: string }[];
      newly_revoked: string[];
    };

export type MarketAction = "install" | "update" | "installed" | "revoked";

export function marketAction(m: MarketItem): MarketAction {
  if (m.revoked) return "revoked";
  if (m.update_available) return "update";
  if (m.installed_version) return "installed";
  return "install";
}

const pickText = (l: Localized | null | undefined, lang: string) => (l ? (l[lang] ?? l.en ?? Object.values(l)[0] ?? "") : "");

/** Search by name, description or id (any language), and by category. */
export function filterMarket(items: MarketItem[], query: string, category: string | null, lang: string): MarketItem[] {
  const q = query.trim().toLowerCase();
  return items
    .filter((m) => !category || m.entry.category === category)
    .filter((m) => {
      if (!q) return true;
      const hay = [m.entry.id, ...Object.values(m.entry.name), ...Object.values(m.entry.description), m.entry.category ?? ""].join("\n").toLowerCase();
      return q.split(/\s+/).every((w) => hay.includes(w));
    })
    .sort((a, b) => {
      // Updates first, then not installed, then installed; revoked last.
      const rank = (m: MarketItem) => ({ update: 0, install: 1, installed: 2, revoked: 3 })[marketAction(m)];
      return rank(a) - rank(b) || pickText(a.entry.name, lang).localeCompare(pickText(b.entry.name, lang), lang);
    });
}
