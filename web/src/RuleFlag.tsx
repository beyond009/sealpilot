// A broken rule, marked like a signal flag on a line. The quartered yellow-and-black square is the
// maritime code flag "L": "you should stop your vessel instantly".
import type { ReactNode } from "react";

export function FlagGlyph({ size = 12 }: { size?: number }) {
  return (
    <svg className="flag-glyph" width={size} height={size} viewBox="0 0 12 12" aria-hidden="true">
      <rect x="0" y="0" width="6" height="6" className="flag-a" />
      <rect x="6" y="6" width="6" height="6" className="flag-a" />
      <rect x="6" y="0" width="6" height="6" className="flag-b" />
      <rect x="0" y="6" width="6" height="6" className="flag-b" />
    </svg>
  );
}

export function RuleFlag({ children, strong }: { children: ReactNode; strong?: boolean }) {
  return (
    <span className={strong ? "rule-flag strong" : "rule-flag"}>
      <FlagGlyph />
      {children}
    </span>
  );
}
