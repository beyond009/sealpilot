// Checks on the AI connection form, run as the owner types (shown once a field is left) and before the test.
// Errors block the test; warnings only point out a likely mistake. Values are i18n keys.
import type { AiProtocol } from "./api";

export type ConnField = "base_url" | "key" | "model";
export type ConnCheck = { errors: Partial<Record<ConnField, string>>; warnings: Partial<Record<ConnField, string>> };

export function checkConnection(f: { protocol: AiProtocol; base_url: string; model: string; key: string; keySaved: boolean; removeKey: boolean }): ConnCheck {
  const errors: ConnCheck["errors"] = {};
  const warnings: ConnCheck["warnings"] = {};
  if (f.removeKey) return { errors, warnings };
  const url = f.base_url.trim();
  if (!url) errors.base_url = "aiErrUrlEmpty";
  else {
    let u: URL | null = null;
    try {
      u = new URL(url);
    } catch {
      errors.base_url = "aiErrUrlBad";
    }
    if (u) {
      if (u.protocol !== "https:") errors.base_url = "aiErrUrlHttps";
      else if (/\/(chat\/completions|messages|models)\/?$/.test(u.pathname)) errors.base_url = `aiErrUrlTail_${f.protocol}`;
    }
  }
  const key = f.key.trim();
  if (!key && !f.keySaved) errors.key = "aiErrKeyEmpty";
  else if (key) {
    if (/\s/.test(key)) errors.key = "aiErrKeySpace";
    else if (key.length < 8) errors.key = "aiErrKeyShort";
    else if (f.protocol === "anthropic" && !key.startsWith("sk-ant-")) warnings.key = "aiWarnKey_anthropic";
    else if (f.protocol === "gemini" && !key.startsWith("AIza")) warnings.key = "aiWarnKey_gemini";
  }
  if (!f.model.trim()) errors.model = "aiErrModelEmpty";
  else if (/\s/.test(f.model.trim())) errors.model = "aiErrModelSpace";
  return { errors, warnings };
}

/** Two letters (or one glyph) standing in for a provider's logo, and a hue for its tile. */
export const PROVIDER_MARKS: Record<string, { mark: string; hue: number }> = {
  deepseek: { mark: "DS", hue: 255 },
  qwen: { mark: "Qw", hue: 285 },
  kimi: { mark: "K", hue: 220 },
  glm: { mark: "GLM", hue: 240 },
  doubao: { mark: "豆", hue: 200 },
  siliconflow: { mark: "SF", hue: 300 },
  openai: { mark: "AI", hue: 170 },
  claude: { mark: "A", hue: 45 },
  grok: { mark: "x", hue: 260 },
  gemini: { mark: "G", hue: 230 },
  openrouter: { mark: "OR", hue: 190 },
  custom: { mark: "+", hue: 210 },
};

/** The share of today's requests used, 0–1 (0 when there is no limit). */
export function usedShare(today: number, limit: number) {
  if (!limit || limit <= 0) return 0;
  return Math.min(1, Math.max(0, today / limit));
}
