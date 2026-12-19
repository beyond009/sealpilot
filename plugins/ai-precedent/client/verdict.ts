// How a precedent card reads: too few similar trades to judge, a bad precedent, or a fine one; and the model's tip.

/** Below this many similar trades nothing is concluded. */
export const ENOUGH = 8;

export function verdictOf(r: { similar: number; bad: boolean }): "thin" | "bad" | "ok" {
  return r.similar < ENOUGH ? "thin" : r.bad ? "bad" : "ok";
}

/** The tip the model added after the 💡 in the note, if any. */
export function tipOf(text: string | null | undefined): string | null {
  if (!text || !text.includes("💡")) return null;
  const tip = text.split("💡").pop()?.trim();
  return tip || null;
}
