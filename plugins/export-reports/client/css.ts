// export.reports's styles, injected while the plugin is on. Everything is scoped under .rep.
export const CSS = `
.rep { display: flex; flex-direction: column; gap: 18px; }
.rep-filters { display: grid; grid-template-columns: repeat(auto-fill, minmax(140px, 1fr)); gap: 10px 14px; }
.rep-filters label, .rep-year label { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); }
.rep-buttons { display: flex; flex-wrap: wrap; gap: 8px 12px; align-items: center; margin-top: 14px; }
.rep-buttons .sep { width: 1px; align-self: stretch; background: var(--line); margin: 0 4px; }
.rep-note { margin: 8px 0 0; font-size: 13.5px; color: var(--muted); }
.rep-legal { margin: 12px 0 0; padding: 10px 12px; border-radius: var(--radius-sm); background: var(--card-2); font-size: 13.5px; }
.rep-year { display: flex; flex-wrap: wrap; align-items: flex-end; justify-content: space-between; gap: 10px 16px; margin-bottom: 10px; }
.rep-table-wrap { overflow-x: auto; }
.rep-table { width: 100%; border-collapse: collapse; font-size: 14px; }
.rep-table th, .rep-table td { padding: 7px 8px; border-bottom: 1px solid var(--line); text-align: right; white-space: nowrap; font-variant-numeric: tabular-nums; }
.rep-table th:first-child, .rep-table td:first-child { text-align: left; }
.rep-table th { color: var(--muted); font-weight: 550; font-size: 12.5px; }
.rep-table tfoot td { font-weight: 650; border-bottom: 0; border-top: 1.5px solid var(--line); }
.rep-review { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px 16px; }
.rep-review p { margin: 0; }
@media (max-width: 640px) {
  .rep-table th:nth-child(3), .rep-table td:nth-child(3), .rep-table th:nth-child(5), .rep-table td:nth-child(5), .rep-table th:nth-child(6), .rep-table td:nth-child(6) { display: none; }
  .rep-buttons .sep { display: none; }
}
`;
