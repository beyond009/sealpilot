// AGPL-3.0 source offer: every page a network user can reach links to the source of the running version.
import { createContext, useContext } from "react";

/** The upstream repository. A server running a modified version sets SEALPILOT_SOURCE_URL to its own source, and
 * GET /api/session hands that address to the UI as `source_url`. */
export const DEFAULT_SOURCE_URL = "https://github.com/beyond009/sealpilot";

/** Only a plain http(s) address is used as a link target; anything else falls back to the upstream repository. */
export function safeSourceUrl(u: unknown): string {
  return typeof u === "string" && u.length <= 512 && /^https?:\/\/[^\s"'<>]+$/.test(u) ? u : DEFAULT_SOURCE_URL;
}

export const SourceUrlContext = createContext(DEFAULT_SOURCE_URL);
export const useSourceUrl = () => useContext(SourceUrlContext);
