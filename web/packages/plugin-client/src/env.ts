import type { Lang, Theme } from "./types";
import type { Tokens } from "@sealpilot/ui";

export interface HostEnv {
  lang: Lang;
  theme: Theme;
  /** Computed token values from the host page; frames apply them over the bundled defaults. */
  tokens?: Tokens;
}

/** A tiny observable for lang/theme/tokens, readable by hooks through useSyncExternalStore. */
export class EnvStore {
  private listeners = new Set<() => void>();
  constructor(private value: HostEnv) {}
  get = (): HostEnv => this.value;
  set(next: Partial<HostEnv>) {
    const merged = { ...this.value, ...next };
    if (merged.lang === this.value.lang && merged.theme === this.value.theme && merged.tokens === this.value.tokens) return;
    this.value = merged;
    for (const l of [...this.listeners]) l();
  }
  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };
}

export const isLang = (v: unknown): v is Lang => v === "zh" || v === "en";
export const isTheme = (v: unknown): v is Theme => v === "light" || v === "dark";
