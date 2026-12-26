// sealpilot.pnl-calendar's styles. Injected while the plugin is on (ctx.effect), removed when off.
// Every class uses the `.cal-` prefix and only SealPilot CSS tokens so light/dark themes match natively.
export const CSS = `
.cal-card-wrap { grid-column: 1 / -1; min-width: 0; }
.cal-root { display: flex; flex-direction: column; gap: 18px; min-width: 0; }
.cal-toolbar { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; }
.cal-toolbar-end { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-left: auto; }
.cal-nav { display: inline-flex; align-items: center; gap: 4px; }
.cal-nav-btn { width: 32px; height: 32px; padding: 0 !important; font-size: 16px; line-height: 1; }
.cal-period-label { min-width: 88px; text-align: center; font-weight: 650; font-size: 14.5px; font-variant-numeric: tabular-nums; }
.cal-head-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; }
.cal-facts { padding-top: 2px; }
.cal-facts .fact dd { font-size: 22px; }
.cal-card-wrap .cal-facts .fact dd { font-size: 19px; }

.cal-grid-card { background: var(--card); border: 1px solid var(--line); border-radius: var(--radius); padding: 14px; display: flex; flex-direction: column; gap: 10px; min-width: 0; }
.cal-month-grid { display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)) minmax(96px, 0.9fr); gap: 6px; min-width: 0; }
.cal-wd { font-size: 12px; font-weight: 600; color: var(--muted); text-align: center; padding: 2px 0 4px; }
.cal-wd-week { text-align: right; padding-right: 8px; }
.cal-day {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  justify-content: space-between;
  gap: 2px;
  min-height: 76px;
  padding: 7px 8px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--line);
  background: var(--card-2);
  color: var(--text);
  font: inherit;
  text-align: left;
  min-width: 0;
  white-space: normal;
  height: auto;
}
button.cal-day { cursor: pointer; transition: border-color 0.12s, box-shadow 0.12s, filter 0.12s; }
button.cal-day:hover:not(:disabled) { filter: none; border-color: color-mix(in srgb, var(--accent) 55%, var(--line)); }
button.cal-day:focus-visible { outline: none; box-shadow: var(--ring); }
button.cal-day.selected { border-color: var(--accent); box-shadow: 0 0 0 2px var(--accent) inset; }
.cal-day.outside { background: transparent; border-style: dashed; border-color: color-mix(in srgb, var(--line) 55%, transparent); opacity: 0.42; }
.cal-day.empty { background: color-mix(in srgb, var(--card-2) 55%, transparent); }
.cal-day-top { display: flex; align-items: center; justify-content: space-between; width: 100%; gap: 4px; }
.cal-day-num { font-size: 12px; font-weight: 600; color: var(--muted); font-variant-numeric: tabular-nums; line-height: 1; }
.cal-day.has-data .cal-day-num { color: var(--text); }
.cal-flag-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--flag); box-shadow: 0 0 0 1px color-mix(in srgb, var(--flag-ink) 35%, transparent); flex: none; }
.cal-day-pnl { font-size: 14px; font-weight: 700; font-stretch: 82%; font-variant-numeric: tabular-nums; line-height: 1.15; letter-spacing: -0.01em; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.cal-day-pnl.pos { color: var(--pos); }
.cal-day-pnl.neg { color: var(--neg); }
.cal-day-pnl-compact { display: none; }
.cal-day-meta { font-size: 11px; color: var(--muted); font-variant-numeric: tabular-nums; line-height: 1.1; white-space: nowrap; }

.cal-week-total {
  display: flex;
  flex-direction: column;
  justify-content: center;
  align-items: flex-end;
  gap: 2px;
  padding: 7px 10px;
  border-radius: var(--radius-sm);
  border: 1px solid color-mix(in srgb, var(--line) 75%, transparent);
  background: color-mix(in srgb, var(--bg) 55%, var(--card));
  font-variant-numeric: tabular-nums;
  min-width: 0;
}
.cal-week-label { display: none; font-size: 11.5px; font-weight: 600; color: var(--muted); }
.cal-week-pnl { font-size: 13.5px; font-weight: 700; font-stretch: 82%; white-space: nowrap; }
.cal-week-pnl.pos { color: var(--pos); }
.cal-week-pnl.neg { color: var(--neg); }
.cal-week-meta { font-size: 11px; color: var(--muted); white-space: nowrap; }

.cal-legend { display: flex; align-items: center; justify-content: flex-end; gap: 6px; font-size: 11.5px; color: var(--muted); }
.cal-legend-swatch { width: 12px; height: 12px; border-radius: 3px; border: 1px solid color-mix(in srgb, var(--line) 70%, transparent); }

/* Yearly heatmap */
.cal-heat-bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; min-height: 24px; font-size: 12.5px; color: var(--muted); font-variant-numeric: tabular-nums; }
.cal-heat-bar strong { color: var(--text); }
.cal-heat-scroll { overflow-x: auto; padding-bottom: 4px; -webkit-overflow-scrolling: touch; }
.cal-heat-layout { display: grid; grid-template-columns: 20px max-content; gap: 4px 6px; width: max-content; }
.cal-heat-months { position: relative; height: 16px; }
.cal-heat-month { position: absolute; top: 0; font-size: 11px; color: var(--faint); white-space: nowrap; font-variant-numeric: tabular-nums; }
.cal-heat-wds { display: grid; grid-template-rows: repeat(7, 13px); gap: 3px; }
.cal-heat-wd { font-size: 10px; line-height: 13px; color: var(--faint); text-align: right; }
.cal-heat-weeks { display: flex; gap: 3px; }
.cal-heat-col { display: grid; grid-template-rows: repeat(7, 13px); gap: 3px; }
.cal-heat-cell {
  width: 13px;
  height: 13px;
  padding: 0 !important;
  border-radius: 3px;
  border: 1px solid color-mix(in srgb, var(--line) 65%, transparent);
  background: var(--card-2);
  display: block;
}
.cal-heat-cell.blank { visibility: hidden; border: 0; }
button.cal-heat-cell { cursor: pointer; }
button.cal-heat-cell:hover { filter: none; outline: 1px solid var(--text); outline-offset: 0; }
button.cal-heat-cell:focus-visible { outline: none; box-shadow: var(--ring); }
button.cal-heat-cell.selected { outline: 2px solid var(--accent); outline-offset: 1px; }

/* Day drill-down panel */
.cal-day-panel { background: var(--card); border: 1px solid var(--line); border-radius: var(--radius); padding: 18px 20px; display: flex; flex-direction: column; gap: 12px; min-width: 0; }
.cal-day-head { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 8px 16px; }
.cal-day-title { display: flex; flex-wrap: wrap; align-items: baseline; gap: 10px; }
.cal-day-title h3 { font-size: 17px; font-variant-numeric: tabular-nums; }
.cal-day-net { font-size: 20px; font-weight: 750; font-stretch: 72%; font-variant-numeric: tabular-nums; }
.cal-day-actions { display: inline-flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.cal-day-sub { display: flex; flex-wrap: wrap; gap: 6px 16px; font-size: 12.5px; color: var(--muted); font-variant-numeric: tabular-nums; }
.cal-trade-link { color: var(--accent); font-size: 12.5px; font-weight: 600; text-decoration: none; white-space: nowrap; }
.cal-trade-link:hover { text-decoration: underline; text-underline-offset: 3px; }
.cal-day-panel table { font-size: 13.5px; }
.cal-day-panel tr.clickable { cursor: pointer; }

@media (max-width: 640px) {
  .cal-toolbar-end { margin-left: 0; width: 100%; justify-content: space-between; }
  .cal-grid-card { padding: 10px 8px; }
  .cal-month-grid { grid-template-columns: repeat(7, minmax(0, 1fr)); gap: 4px; }
  .cal-wd-week { display: none; }
  .cal-day { min-height: 54px; padding: 5px 4px; border-radius: 6px; }
  .cal-day-num { font-size: 11px; }
  .cal-day-pnl-full { display: none; }
  .cal-day-pnl-compact { display: inline; font-size: 11px; }
  .cal-day-meta { display: none; }
  .cal-week-total {
    grid-column: 1 / -1;
    flex-direction: row;
    align-items: center;
    justify-content: flex-start;
    gap: 10px;
    padding: 5px 8px;
    margin-bottom: 4px;
  }
  .cal-week-label { display: inline; }
  .cal-week-meta { margin-left: auto; }
  .cal-day-panel { padding: 14px; }
  .cal-facts .fact dd { font-size: 19px; }
}
`;
