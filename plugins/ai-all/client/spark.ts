// The geometry of a sparkline, kept apart from React so it can be tested.

export type SparkPoint = { i: number; x: number; y: number };

/**
 * SVG paths for `values` drawn into `w`×`h` (3px inset so the stroke and end dot are not clipped). `null` breaks the
 * line, or with `bridge` is stepped over (the line joins the days either side); `min`/`max` fix the scale (a 1–5
 * check-in), otherwise it fits the data. A flat series sits in the middle.
 */
export function sparkPath(values: (number | null)[], w: number, h: number, min?: number, max?: number, bridge = false) {
  const pad = 3;
  const nums = values.filter((v): v is number => v != null && Number.isFinite(v));
  const lo = min ?? (nums.length ? Math.min(...nums) : 0);
  const hi = max ?? (nums.length ? Math.max(...nums) : 1);
  const span = hi - lo;
  const step = values.length > 1 ? (w - 2 * pad) / (values.length - 1) : 0;
  const points: SparkPoint[] = [];
  let line = "";
  let area = "";
  let run: SparkPoint[] = [];
  const flush = () => {
    if (run.length > 1) area += `M${run[0].x},${h - pad}` + run.map((p) => `L${p.x},${p.y}`).join("") + `L${run.at(-1)!.x},${h - pad}Z`;
    run = [];
  };
  values.forEach((v, i) => {
    if (v == null || !Number.isFinite(v)) {
      if (!bridge) flush();
      return;
    }
    const x = round(values.length > 1 ? pad + i * step : w / 2);
    const y = round(span === 0 ? h / 2 : pad + (1 - (v - lo) / span) * (h - 2 * pad));
    const p = { i, x, y };
    line += `${run.length ? "L" : "M"}${p.x},${p.y}`;
    run.push(p);
    points.push(p);
  });
  flush();
  return { line, area, points };
}

const round = (n: number) => Math.round(n * 10) / 10;
