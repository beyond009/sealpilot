import type { ReactNode } from "react";

/**
 * Fill a translated sentence whose placeholders ({n}, {net} ...) become elements, so figures can be
 * set in their own type inside running text. Text between placeholders stays plain.
 */
export function rich(template: string, parts: Record<string, ReactNode>): ReactNode[] {
  return template.split(/(\{\w+\})/).map((piece, i) => {
    const m = /^\{(\w+)\}$/.exec(piece);
    return m && m[1] in parts ? <span key={i}>{parts[m[1]]}</span> : piece;
  });
}
