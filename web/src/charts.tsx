// Two small SVG charts: the equity curve (one series) and monthly results (bars either side of zero).
// Profit and loss are a polarity: blue above zero, red below (a diverging pair, not red/green).
import { useId, useRef, useState } from "react";
import { money, shortDate } from "./format";

const W = 880;

function niceTicks(lo: number, hi: number, n = 4): number[] {
  if (hi === lo) return [lo];
  const raw = (hi - lo) / n;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= raw) ?? raw;
  const out: number[] = [];
  for (let v = Math.ceil(lo / step) * step; v <= hi + 1e-9; v += step) out.push(Math.round(v / step) * step);
  return out;
}

type Tip = { x: number; y: number; lines: string[] } | null;

function Tooltip({ tip }: { tip: Tip }) {
  if (!tip) return null;
  return (
    <div className="tip" style={{ left: tip.x, top: tip.y }}>
      {tip.lines.map((l, i) => (
        <div key={i} className={i === 0 ? "tip-head" : undefined}>
          {l}
        </div>
      ))}
    </div>
  );
}

export function EquityChart({ points, label }: { points: [number, number][]; label: string }) {
  const H = 260;
  const pad = { l: 64, r: 12, t: 12, b: 26 };
  const ref = useRef<SVGSVGElement>(null);
  const [hover, setHover] = useState<number | null>(null);
  const uid = useId().replace(/:/g, "");
  if (points.length < 2) return null;
  const xs = points.map((p) => p[0]);
  const ys = [0, ...points.map((p) => p[1])];
  const x0 = xs[0], x1 = xs[xs.length - 1];
  const lo = Math.min(...ys), hi = Math.max(...ys);
  const ticks = niceTicks(lo, hi);
  const yLo = Math.min(lo, ticks[0]), yHi = Math.max(hi, ticks[ticks.length - 1]);
  const sx = (t: number) => pad.l + ((t - x0) / (x1 - x0 || 1)) * (W - pad.l - pad.r);
  const sy = (v: number) => pad.t + (1 - (v - yLo) / (yHi - yLo || 1)) * (H - pad.t - pad.b);
  const d = points.map((p, i) => `${i ? "L" : "M"}${sx(p[0]).toFixed(1)},${sy(p[1]).toFixed(1)}`).join("");
  // Ticks on 1 January of each year inside the range.
  const xTicks: number[] = [];
  for (let y = new Date(x0).getFullYear() + 1; new Date(y, 0, 1).getTime() <= x1; y++) xTicks.push(new Date(y, 0, 1).getTime());
  const onMove = (e: React.MouseEvent) => {
    const r = ref.current!.getBoundingClientRect();
    const t = x0 + ((e.clientX - r.left) / r.width * W - pad.l) / (W - pad.l - pad.r) * (x1 - x0);
    let best = 0;
    for (let i = 0; i < points.length; i++) if (Math.abs(points[i][0] - t) < Math.abs(points[best][0] - t)) best = i;
    setHover(best);
  };
  const hp = hover === null ? null : points[hover];
  const box = ref.current?.getBoundingClientRect();
  const tip: Tip =
    hp && box ? { x: (sx(hp[0]) / W) * box.width, y: (sy(hp[1]) / H) * box.height, lines: [shortDate(hp[0]), `${label} ${money(hp[1])}`] } : null;
  return (
    <div className="chart">
      <svg ref={ref} viewBox={`0 0 ${W} ${H}`} role="img" aria-label={label} onMouseMove={onMove} onMouseLeave={() => setHover(null)}>
        {ticks.map((v) => (
          <g key={v}>
            <line x1={pad.l} x2={W - pad.r} y1={sy(v)} y2={sy(v)} className={v === 0 ? "axis-zero" : "grid"} />
            <text x={pad.l - 8} y={sy(v)} className="tick" textAnchor="end" dominantBaseline="middle">
              {money(v, true)}
            </text>
          </g>
        ))}
        {xTicks.map((t) => (
          <text key={t} x={sx(t)} y={H - 6} className="tick" textAnchor="middle">
            {new Date(t).getFullYear()}
          </text>
        ))}
        {/* Area between the curve and zero: blue where the account is up, red where it is down. */}
        <defs>
          <clipPath id={`${uid}up`}>
            <rect x={0} y={0} width={W} height={sy(0)} />
          </clipPath>
          <clipPath id={`${uid}dn`}>
            <rect x={0} y={sy(0)} width={W} height={H} />
          </clipPath>
          <linearGradient id={`${uid}gu`} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" className="area-pos" stopOpacity={0.32} />
            <stop offset="1" className="area-pos" stopOpacity={0.02} />
          </linearGradient>
          <linearGradient id={`${uid}gd`} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" className="area-neg" stopOpacity={0.02} />
            <stop offset="1" className="area-neg" stopOpacity={0.32} />
          </linearGradient>
        </defs>
        {(() => {
          const area = `${d}L${sx(x1).toFixed(1)},${sy(0).toFixed(1)}L${sx(x0).toFixed(1)},${sy(0).toFixed(1)}Z`;
          return (
            <>
              <path d={area} fill={`url(#${uid}gu)`} clipPath={`url(#${uid}up)`} />
              <path d={area} fill={`url(#${uid}gd)`} clipPath={`url(#${uid}dn)`} />
              <path d={d} className="line line-pos" clipPath={`url(#${uid}up)`} />
              <path d={d} className="line line-neg" clipPath={`url(#${uid}dn)`} />
            </>
          );
        })()}
        {hp && (
          <g>
            <line x1={sx(hp[0])} x2={sx(hp[0])} y1={pad.t} y2={H - pad.b} className="crosshair" />
            <circle cx={sx(hp[0])} cy={sy(hp[1])} r={4.5} className="dot" />
          </g>
        )}
      </svg>
      <Tooltip tip={tip} />
    </div>
  );
}

export function MonthlyBars({ groups, netLabel, tradesLabel }: { groups: { key: string; n: number; net: number }[]; netLabel: string; tradesLabel: string }) {
  const H = 220;
  const pad = { l: 64, r: 12, t: 12, b: 26 };
  const ref = useRef<SVGSVGElement>(null);
  const [hover, setHover] = useState<number | null>(null);
  if (!groups.length) return null;
  // Fill the months without trades so the time axis stays even.
  const all: { key: string; n: number; net: number }[] = [];
  const [fy, fm] = groups[0].key.split("-").map(Number);
  const [ly, lm] = groups[groups.length - 1].key.split("-").map(Number);
  const byKey = new Map(groups.map((g) => [g.key, g]));
  for (let y = fy, m = fm; y < ly || (y === ly && m <= lm); m === 12 ? (y++, (m = 1)) : m++) {
    const k = `${y}-${String(m).padStart(2, "0")}`;
    all.push(byKey.get(k) ?? { key: k, n: 0, net: 0 });
  }
  const vals = [0, ...all.map((g) => g.net)];
  const ticks = niceTicks(Math.min(...vals), Math.max(...vals));
  const yLo = Math.min(...vals, ticks[0]), yHi = Math.max(...vals, ticks[ticks.length - 1]);
  const sy = (v: number) => pad.t + (1 - (v - yLo) / (yHi - yLo || 1)) * (H - pad.t - pad.b);
  const slot = (W - pad.l - pad.r) / all.length;
  const bw = Math.max(1, slot - 2); // 2px surface gap between bars
  const box = ref.current?.getBoundingClientRect();
  const hg = hover === null ? null : all[hover];
  const tip: Tip =
    hg && box
      ? { x: ((pad.l + slot * (hover! + 0.5)) / W) * box.width, y: (Math.min(sy(hg.net), sy(0)) / H) * box.height, lines: [hg.key, `${netLabel} ${money(hg.net)}`, `${tradesLabel} ${hg.n}`] }
      : null;
  return (
    <div className="chart">
      <svg ref={ref} viewBox={`0 0 ${W} ${H}`} role="img" aria-label={netLabel} onMouseLeave={() => setHover(null)}>
        {ticks.map((v) => (
          <g key={v}>
            <line x1={pad.l} x2={W - pad.r} y1={sy(v)} y2={sy(v)} className={v === 0 ? "axis-zero" : "grid"} />
            <text x={pad.l - 8} y={sy(v)} className="tick" textAnchor="end" dominantBaseline="middle">
              {money(v, true)}
            </text>
          </g>
        ))}
        {all.map((g, i) => {
          const x = pad.l + slot * i + 1;
          const top = Math.min(sy(g.net), sy(0));
          const h = Math.abs(sy(g.net) - sy(0));
          const year = g.key.endsWith("-01") || i === 0;
          return (
            <g key={g.key} onMouseEnter={() => setHover(i)}>
              {/* hit target: the whole column, larger than the bar */}
              <rect x={pad.l + slot * i} y={pad.t} width={slot} height={H - pad.t - pad.b} fill="transparent" />
              {g.n > 0 && <rect x={x} y={top} width={bw} height={Math.max(h, 1)} rx={Math.min(2, bw / 2)} className={g.net >= 0 ? "bar-pos" : "bar-neg"} opacity={hover === null || hover === i ? 1 : 0.55} />}
              {year && (
                <text x={x + bw / 2} y={H - 6} className="tick" textAnchor="start">
                  {g.key.slice(0, 4)}
                </text>
              )}
            </g>
          );
        })}
      </svg>
      <Tooltip tip={tip} />
    </div>
  );
}
