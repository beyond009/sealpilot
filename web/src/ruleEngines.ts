// Which rules engines are running (GET /api/rules/engines: the plugin ids of the `rules:*` providers), as the Live
// and Rules pages warn about it.
import { useEffect, useState } from "react";
import { api } from "./api";

export const CORE = "rules.core";
export const CUSTOM = "rules.custom";

/**
 * - `none`: no engine; positions are watched but no rule is checked.
 * - `custom_only`: the built-in rules (rules.core) are off and only the owner's custom rules run.
 * - `ok`: rules.core runs, or another engine replaces it.
 */
export type EngineState = "none" | "custom_only" | "ok";

export function engineState(active: string[]): EngineState {
  if (active.length === 0) return "none";
  if (!active.includes(CORE) && active.every((id) => id === CUSTOM)) return "custom_only";
  return "ok";
}

/** The running engines' state; null until known (and when the server cannot say). */
export function useEngineState(): EngineState | null {
  const [s, setS] = useState<EngineState | null>(null);
  useEffect(() => {
    let live = true;
    api<{ active: string[] }>("GET", "/rules/engines").then(
      (r) => live && setS(engineState(r.active)),
      () => {},
    );
    return () => {
      live = false;
    };
  }, []);
  return s;
}
