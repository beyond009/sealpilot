/** The design tokens the host pushes into plugin frames. Names match tokens.css and web/src/styles.css. */
export const TOKEN_NAMES = [
  "--bg", "--side", "--card", "--card-2", "--text", "--muted", "--faint", "--line",
  "--accent", "--accent-soft", "--danger", "--ok", "--warn", "--pos", "--neg", "--series-1",
  "--flag", "--flag-ink", "--input-bg", "--radius", "--radius-sm", "--shadow", "--ring", "--cond",
  "--font-sans", "--font-size", "--line-height",
] as const;

export type TokenName = (typeof TOKEN_NAMES)[number];
export type Tokens = Partial<Record<TokenName, string>>;

const SAFE_VALUE = /^[^;{}<>\\]{0,200}$/;

/** Reads the computed token values from an element (the host's root by default). Empty values are left out. */
export function readTokens(el: Element = document.documentElement): Tokens {
  const cs = getComputedStyle(el);
  const out: Tokens = {};
  for (const name of TOKEN_NAMES) {
    const v = cs.getPropertyValue(name).trim();
    if (v) out[name] = v;
  }
  return out;
}

/** Keeps only known token names with values that cannot break out of a declaration. */
export function sanitizeTokens(input: unknown): Tokens {
  const out: Tokens = {};
  if (!input || typeof input !== "object") return out;
  for (const name of TOKEN_NAMES) {
    const v = (input as Record<string, unknown>)[name];
    if (typeof v === "string" && SAFE_VALUE.test(v)) out[name] = v;
  }
  return out;
}

/** Applies token values as inline custom properties on an element (a frame's root). */
export function applyTokens(el: HTMLElement, tokens: Tokens): void {
  for (const [k, v] of Object.entries(sanitizeTokens(tokens))) el.style.setProperty(k, v as string);
}
