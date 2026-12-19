// The benchmark's text helpers (no React), shared by the slots and tested on their own.

/** The scorecard's benchmark summary (sealpilot_core::trial::BenchSummary). */
export type Benchmark = {
  trades: number;
  pending: number;
  no_prices: number;
  real_mean: number | null;
  control_mean: number | null;
  beat_share: number | null;
  fee_side: number;
};

/** +0.42%, −1.10%: a return on the trade's size. */
export function signedPct(v: number | null | undefined, digits = 2): string {
  if (v === null || v === undefined) return "—";
  const p = (v * 100).toFixed(digits);
  return v > 0 ? `+${p}%` : v < 0 ? `−${p.slice(1)}%` : `${p}%`;
}

/** The summary under the trial's measures, as the trial page wrote it before the move. */
export function benchText(t: (k: string, v?: Record<string, string | number>) => string, b: Benchmark): string {
  const parts = [
    b.trades === 0
      ? t("benchNone")
      : t("benchNote", {
          k: b.trades,
          fee: `${(b.fee_side * 100).toFixed(3)}%`,
          real: signedPct(b.real_mean),
          ctrl: signedPct(b.control_mean),
          beat: b.beat_share === null ? "—" : `${Math.round(b.beat_share * 100)}%`,
        }),
  ];
  if (b.pending > 0 && b.trades > 0) parts.push(t("benchPending", { n: b.pending }));
  if (b.no_prices > 0) parts.push(t("benchNoPrices", { n: b.no_prices }));
  return parts.join(" ");
}

