// import.csv's styles, injected while the plugin is on. Everything is scoped under .imp.
export const CSS = `
.imp { display: flex; flex-direction: column; gap: 18px; }
.imp-drop { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; padding: 34px 18px; border: 1.5px dashed var(--line); border-radius: var(--radius); background: var(--card); text-align: center; transition: border-color .15s, background .15s; }
.imp-drop.over { border-color: var(--accent); background: var(--accent-soft); }
.imp-drop p { margin: 0; }
.imp-drop-actions { display: flex; flex-wrap: wrap; gap: 10px 16px; align-items: center; justify-content: center; }
.imp-file { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px 14px; }
.imp-file strong { overflow-wrap: anywhere; }
.imp-facts { display: flex; flex-wrap: wrap; gap: 6px 16px; margin: 6px 0 0; padding: 0; list-style: none; font-size: 14px; }
.imp-facts .warn { color: var(--warn); }
.imp-note { margin: 8px 0 0; font-size: 13.5px; color: var(--muted); }
.imp-map { display: grid; grid-template-columns: repeat(auto-fill, minmax(190px, 1fr)); gap: 10px 16px; margin-top: 10px; }
.imp-map label { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); }
.imp-map label.req span::after { content: " *"; color: var(--accent); }
.imp-map select { min-width: 0; }
.imp-bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px; margin-top: 12px; }
.imp-opts { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 10px 16px; }
.imp-opts label { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); }
.imp-mult { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 8px 16px; margin-top: 8px; }
.imp-mult label { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); overflow-wrap: anywhere; }
.imp-table-wrap { overflow-x: auto; }
.imp-table { width: 100%; border-collapse: collapse; font-size: 13px; }
.imp-table th, .imp-table td { padding: 6px 8px; border-bottom: 1px solid var(--line); text-align: left; white-space: nowrap; max-width: 220px; overflow: hidden; text-overflow: ellipsis; }
.imp-table th { color: var(--muted); font-weight: 550; }
.imp-table th small { display: block; font-weight: 600; color: var(--accent); }
.imp-table td.num { font-variant-numeric: tabular-nums; }
.imp-table tr.bad td { background: color-mix(in srgb, var(--danger) 7%, transparent); }
.imp-table td.bad-cell { box-shadow: inset 0 -2px 0 var(--danger); color: var(--danger); font-weight: 600; }
.imp-table tr.skip td { color: var(--muted); }
.imp-status { white-space: normal !important; min-width: 140px; }
.imp-status .bad { color: var(--danger); }
.imp-problems { margin: 6px 0 0; padding-left: 18px; font-size: 13.5px; }
.imp-problems li { margin: 2px 0; }
.imp-problems b { font-variant-numeric: tabular-nums; }
.imp-target { display: flex; flex-direction: column; gap: 10px; }
.imp-target .imp-choice { display: flex; flex-wrap: wrap; gap: 8px 20px; }
.imp-target .grid label { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); }
.imp-result { border-color: color-mix(in srgb, var(--ok) 45%, var(--line)); }
.imp-history { width: 100%; border-collapse: collapse; font-size: 13.5px; }
.imp-history th, .imp-history td { padding: 8px 6px; border-bottom: 1px solid var(--line); text-align: left; }
.imp-history th { color: var(--muted); font-weight: 550; font-size: 12.5px; }
.imp-history td.num { font-variant-numeric: tabular-nums; text-align: right; }
.imp-history tr.undone td { color: var(--muted); }
.imp-history tr.undone td.f { text-decoration: line-through; }
.imp-history td.f { overflow-wrap: anywhere; }
@media (max-width: 640px) {
  .imp-history thead { display: none; }
  .imp-history, .imp-history tbody { display: block; }
  .imp-history tr { display: grid; grid-template-columns: 1fr auto; gap: 2px 10px; padding: 10px 0; border-bottom: 1px solid var(--line); }
  .imp-history td { border: 0; padding: 0; }
  .imp-history td.num { text-align: left; }
  .imp-history td.f { grid-column: 1 / -1; font-weight: 600; }
  .imp-history td.num::before { content: attr(data-label) " "; color: var(--muted); font-size: 12px; }
}
`;
