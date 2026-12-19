import type { I18nBundles, Lang } from "./types";

export function translate(bundles: I18nBundles | undefined, lang: Lang, key: string, vars?: Record<string, string | number>): string {
  const s = bundles?.[lang]?.[key] ?? bundles?.en?.[key] ?? bundles?.zh?.[key] ?? key;
  if (!vars) return s;
  return s.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

/** Picks a display name from a manifest name field. */
export function pickName(name: string | Partial<Record<Lang, string>> | undefined, lang: Lang, fallback: string): string {
  if (!name) return fallback;
  if (typeof name === "string") return name;
  return name[lang] ?? name.en ?? name.zh ?? fallback;
}
