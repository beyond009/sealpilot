// The chat's decisions that do not need a page: what a key in the composer does, whether the log follows new
// text, how fast an answer is revealed, the NDJSON lines and the lookup steps. Tested in web/src/plugins/chat.test.ts.

/** What Enter does in the composer. While an input method is composing (Chinese, Japanese...), Enter confirms the
 * candidate and must not send; Safari reports that keydown as keyCode 229 after compositionend. */
export type KeyIntent = "send" | "newline" | "none";
export function composerKey(e: { key: string; shiftKey?: boolean; isComposing?: boolean; keyCode?: number }): KeyIntent {
  if (e.key !== "Enter") return "none";
  if (e.isComposing || e.keyCode === 229) return "none";
  return e.shiftKey ? "newline" : "send";
}

/** The largest message the server takes (crates/ai-kit chat.rs), and where the composer starts counting. */
export const MAX_CHARS = 8000;
export const HINT_FROM = 6000;
export function charHint(len: number): { show: boolean; over: boolean } {
  return { show: len >= HINT_FROM, over: len > MAX_CHARS };
}

/** Where the scrolling viewport is. */
export interface ScrollMetrics {
  top: number;
  viewport: number;
  height: number;
}
/** Within this many pixels of the end counts as "at the latest". */
export const NEAR_END = 96;
export const distanceFromEnd = (m: ScrollMetrics) => Math.max(0, m.height - m.top - m.viewport);

/** Whether the log keeps following new text after a scroll: back near the end it does; a move up (the reader
 * scrolling back to read) stops it; anything else (the content growing) keeps the current choice. */
export function nextFollow(prevTop: number, follow: boolean, m: ScrollMetrics): boolean {
  if (distanceFromEnd(m) <= NEAR_END) return true;
  if (m.top < prevTop - 2) return false;
  return follow;
}

/** How many characters are shown after `dtMs` more: quick enough that a long answer takes about 1.5 s to catch
 * up, never slower than about 240 characters a second. */
export function nextReveal(shown: number, total: number, dtMs: number): number {
  if (shown >= total) return total;
  const rate = Math.max(0.24, (total - shown) / 1500);
  return Math.min(total, shown + Math.max(1, Math.round(rate * dtMs)));
}

/** Splits a buffer into complete NDJSON lines and the unfinished rest. */
export function splitLines(buf: string): { lines: string[]; rest: string } {
  const parts = buf.split("\n");
  const rest = parts.pop() ?? "";
  return { lines: parts.map((l) => l.trim()).filter(Boolean), rest };
}

/** One lookup the model made, as the chat shows it. `count`: rows or groups found, when the server says. */
export interface Step {
  name: string;
  args: Record<string, unknown>;
  done: boolean;
  count?: number;
}
export type StreamEvent =
  | { type: "tool"; name: string; args?: Record<string, unknown> }
  | { type: "tool_done"; name: string; count?: number }
  | { type: "delta"; text: string }
  | { type: "answer"; answer: unknown }
  | { type: "error"; error: string };

/** The steps after an event: a new lookup ends the one before (the server reports only starts), a result ends
 * the oldest running lookup of that name, and text or the answer ends them all. */
export function applyEvent(steps: Step[], ev: StreamEvent): Step[] {
  switch (ev.type) {
    case "tool":
      return [...steps.map((s) => (s.done ? s : { ...s, done: true })), { name: ev.name, args: ev.args ?? {}, done: false }];
    case "tool_done": {
      const i = steps.findIndex((s) => !s.done && s.name === ev.name);
      if (i < 0) return steps;
      return steps.map((s, j) => (j === i ? { ...s, done: true, count: typeof ev.count === "number" ? ev.count : s.count } : s));
    }
    case "delta":
    case "answer":
      return steps.some((s) => !s.done) ? steps.map((s) => ({ ...s, done: true })) : steps;
    default:
      return steps;
  }
}
