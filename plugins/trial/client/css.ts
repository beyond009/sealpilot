// sealpilot.trial's styles, moved from web/src/trial.css. Injected while the plugin is on (ctx.effect), removed
// when it is turned off. Everything is scoped under .trial.
export const CSS = `
.trial { display: flex; flex-direction: column; gap: 18px; }
.trial-back { align-self: flex-start; }
.trial-metrics .trial-group td { padding-top: 16px; padding-bottom: 6px; font-size: 13px; font-weight: 650; color: var(--muted); border-bottom: 0; }
.trial-metrics tr.missed td:first-child { font-weight: 600; }
.trial-note { margin: 8px 10px 4px; }
.trial-verdict p { margin: 0; font-size: 15px; }
.trial-verdict.pass { border-color: color-mix(in srgb, var(--ok) 45%, var(--line)); }
.trial-verdict.no_edge { border-color: color-mix(in srgb, var(--warn) 45%, var(--line)); }
.trial-violations { list-style: none; margin: 0; padding: 0; }
.trial-violations > li { border-bottom: 1px solid var(--line); }
.trial-violations > li:last-child { border-bottom: 0; }
.trial-violation { all: unset; box-sizing: border-box; width: 100%; cursor: pointer; display: grid; grid-template-columns: 14px minmax(0, 2fr) minmax(0, 1fr) auto 90px; align-items: center; gap: 12px; padding: 10px 4px; font-size: 14px; color: var(--text); }
.trial-violation:hover { background: var(--card-2); }
.trial-violation:focus-visible { box-shadow: var(--ring); border-radius: var(--radius-sm); }
.trial-v-trade { color: var(--muted); }
.trial-violation time { color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.trial-v-net { text-align: right; font-variant-numeric: tabular-nums; }
.trial-chart { padding: 4px 0 14px; }
.trial-accounts { border: 0; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: 8px 20px; }
.trial-accounts legend { padding: 0; margin-bottom: 8px; font-size: 12.5px; font-weight: 550; color: var(--muted); }
.trial-bar { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
.trial-actions { display: inline-flex; align-items: center; gap: 12px; }
.trial-past { list-style: none; margin: 0; padding: 0; }
.trial-past li { display: flex; align-items: center; gap: 12px; padding: 10px 0; border-bottom: 1px solid var(--line); flex-wrap: wrap; }
.trial-past li:last-child { border-bottom: 0; }
.trial-past li > span:first-child { flex: 1; min-width: 200px; font-variant-numeric: tabular-nums; }
.chip.ok { color: var(--ok); border-color: color-mix(in srgb, var(--ok) 45%, transparent); }
@media (max-width: 640px) {
  .trial-violation { grid-template-columns: 14px 1fr auto; }
  .trial-v-trade, .trial-violation time { grid-column: 2; }
}
.trial-pick { font: inherit; font-weight: 600; color: inherit; text-decoration: underline; text-decoration-color: var(--line); text-underline-offset: 3px; padding: 0; }
.trial-pick:hover { color: var(--accent); }
.trial-metrics tr.picked td { background: var(--accent-soft); }
.trial-more { align-self: flex-start; }
.trial-rules { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px 12px; padding: 10px 12px; border-radius: var(--radius-sm); background: var(--card-2); font-size: 13.5px; }
.trial-changed { color: var(--warn); }
.trial .table-card { overflow-x: auto; }
.trial-sections:empty { display: none; }
/* Phones: the measures table becomes one block per measure (name, then now · line · status), so nothing is cut. */
@media (max-width: 640px) {
  .trial .table-card { overflow-x: visible; }
  .trial-metrics, .trial-metrics tbody { display: block; width: 100%; }
  .trial-metrics thead { display: none; }
  .trial-metrics tr { display: grid; grid-template-columns: auto auto minmax(0, 1fr); align-items: baseline; gap: 4px 14px; padding: 10px 0; border-bottom: 1px solid var(--line); }
  .trial-metrics tr.trial-group { display: block; border-bottom: 0; padding: 0; }
  .trial-metrics td { display: block; padding: 0; border: 0; text-align: left; }
  .trial-metrics tr.trial-group td { padding: 14px 0 2px; }
  .trial-metrics td.trial-name { grid-column: 1 / -1; overflow-wrap: anywhere; }
  .trial-metrics td.trial-now::before, .trial-metrics td.trial-line::before { content: attr(data-label) " "; color: var(--muted); font-size: 12px; }
  .trial-metrics td.trial-status { justify-self: end; text-align: right; }
  .trial-metrics tr.picked { background: var(--accent-soft); }
  .trial-past li > span:first-child { min-width: 0; flex-basis: 100%; }
  .trial-note { margin-left: 0; margin-right: 0; overflow-wrap: anywhere; }
}
`;
