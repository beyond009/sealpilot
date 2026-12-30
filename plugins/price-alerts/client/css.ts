// sealpilot.price-alerts's styles. Injected while the plugin is on (ctx.effect), removed when off.
// Every class uses the `.pa-` prefix and only SealPilot CSS tokens so light/dark themes match natively.
export const CSS = `
.pa-root { display: flex; flex-direction: column; gap: 20px; min-width: 0; }
.pa-facts { padding-top: 2px; }
.pa-facts .fact dd { font-size: 22px; }

.pa-card {
  background: var(--card);
  border: 1px solid var(--line);
  border-radius: var(--radius);
  padding: 18px 20px;
  display: flex;
  flex-direction: column;
  gap: 14px;
  min-width: 0;
}
.pa-card-head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px 14px;
}
.pa-card-head h2 { margin: 0; font-size: 16px; }

.pa-picks { display: flex; flex-direction: column; gap: 6px; }
.pa-picks-label { font-size: 12px; color: var(--muted); }
.pa-pick-row { display: flex; flex-wrap: wrap; gap: 6px; }
.pa-pick {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 28px;
  padding: 0 10px;
  font-size: 12.5px;
  font-weight: 550;
  border-radius: 999px;
  border: 1px solid var(--line);
  background: var(--card-2);
  color: var(--text);
  cursor: pointer;
}
.pa-pick:hover { border-color: color-mix(in srgb, var(--accent) 55%, var(--line)); }
.pa-pick.active { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, var(--card)); color: var(--accent); }
.pa-pick-tag {
  font-size: 10.5px;
  font-weight: 650;
  padding: 1px 5px;
  border-radius: 4px;
  background: color-mix(in srgb, var(--accent) 14%, transparent);
  color: var(--accent);
}
.pa-pick-px { font-variant-numeric: tabular-nums; color: var(--muted); font-size: 11.5px; }

.pa-form { display: flex; flex-direction: column; gap: 12px; }
.pa-grid {
  display: grid;
  grid-template-columns: minmax(140px, 0.85fr) minmax(170px, 1.25fr) minmax(190px, 1.15fr) minmax(150px, 1fr);
  gap: 12px;
  align-items: start;
}
.pa-grid-2 {
  display: grid;
  grid-template-columns: minmax(180px, 0.9fr) minmax(130px, 0.55fr) minmax(200px, 1.6fr);
  gap: 12px;
  align-items: end;
}
.pa-field { display: flex; flex-direction: column; gap: 5px; font-size: 12.5px; font-weight: 600; color: var(--muted); min-width: 0; }
.pa-field input, .pa-field select { width: 100%; }
.pa-field-note { grid-column: span 1; }
.pa-hint { font-size: 11.5px; font-weight: 400; color: var(--muted); }
.pa-hint-warn { color: var(--warn, #b45309); }

.pa-seg {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 4px;
  padding: 3px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--line);
  background: var(--card-2);
}
.pa-seg button {
  height: 30px;
  padding: 0 8px;
  font-size: 12.5px;
  font-weight: 600;
  border: 0;
  border-radius: calc(var(--radius-sm) - 2px);
  background: transparent;
  color: var(--muted);
  cursor: pointer;
  white-space: nowrap;
}
.pa-seg button.active {
  background: var(--card);
  color: var(--text);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}
.pa-seg button.active.above { color: var(--pos); }
.pa-seg button.active.below { color: var(--neg); }

.pa-offsets { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; font-size: 12px; color: var(--muted); }
.pa-offset-btn {
  height: 24px;
  padding: 0 8px;
  font-size: 11.5px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--card-2);
  color: var(--text);
  cursor: pointer;
}
.pa-offset-btn:hover { border-color: var(--accent); color: var(--accent); }
.pa-ref-px { font-variant-numeric: tabular-nums; color: var(--text); font-weight: 600; }

.pa-form-foot { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; }
.pa-form-foot .error { margin: 0; font-size: 13px; }

.pa-filters { display: flex; flex-wrap: wrap; gap: 4px; }
.pa-filter {
  height: 28px;
  padding: 0 10px;
  font-size: 12.5px;
  font-weight: 550;
  border-radius: 999px;
  border: 1px solid var(--line);
  background: transparent;
  color: var(--muted);
  cursor: pointer;
}
.pa-filter.active {
  border-color: var(--accent);
  background: color-mix(in srgb, var(--accent) 12%, var(--card));
  color: var(--accent);
}

.pa-inst-cell { display: flex; flex-direction: column; gap: 2px; }
.pa-inst-main { display: flex; align-items: center; gap: 6px; font-weight: 650; }
.pa-ex-tag {
  font-size: 10.5px;
  font-weight: 650;
  letter-spacing: 0.02em;
  padding: 1px 6px;
  border-radius: 4px;
  border: 1px solid var(--line);
  background: var(--card-2);
  color: var(--muted);
  text-transform: uppercase;
}
.pa-note { font-size: 12px; color: var(--muted); font-weight: 400; max-width: 280px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

.pa-cond {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}
.pa-cond.above { color: var(--pos); }
.pa-cond.below { color: var(--neg); }
.pa-sub { display: block; font-size: 11.5px; color: var(--muted); font-weight: 450; font-variant-numeric: tabular-nums; margin-top: 2px; }

.pa-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 600;
  white-space: nowrap;
  border: 1px solid var(--line);
  background: var(--card-2);
  color: var(--muted);
}
.pa-pill.ok { color: var(--pos); border-color: color-mix(in srgb, var(--pos) 35%, var(--line)); background: color-mix(in srgb, var(--pos) 9%, transparent); }
.pa-pill.warn { color: var(--warn, #b45309); border-color: color-mix(in srgb, var(--warn, #b45309) 35%, var(--line)); background: color-mix(in srgb, var(--warn, #b45309) 9%, transparent); }
.pa-pill.err { color: var(--neg); border-color: color-mix(in srgb, var(--neg) 35%, var(--line)); background: color-mix(in srgb, var(--neg) 9%, transparent); }
.pa-dot { width: 6px; height: 6px; border-radius: 50%; background: currentColor; }

.pa-actions { display: inline-flex; align-items: center; gap: 10px; justify-content: flex-end; white-space: nowrap; }
.pa-row-off { opacity: 0.72; }

.pa-hist-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
.pa-hist-item {
  display: grid;
  grid-template-columns: minmax(140px, 1.1fr) minmax(160px, 1.4fr) minmax(140px, 1fr) auto;
  gap: 8px 14px;
  align-items: center;
  padding: 10px 0;
  border-top: 1px solid var(--line);
  font-size: 13px;
}
.pa-hist-item:first-child { border-top: 0; padding-top: 2px; }
.pa-hist-time { color: var(--muted); font-size: 12px; font-variant-numeric: tabular-nums; white-space: nowrap; }
.pa-hist-msg { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.pa-hist-px { font-variant-numeric: tabular-nums; color: var(--muted); font-size: 12.5px; white-space: nowrap; }
.pa-hist-note { font-size: 12px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

@media (max-width: 900px) {
  .pa-grid { grid-template-columns: 1fr 1fr; }
  .pa-grid-2 { grid-template-columns: 1fr 1fr; }
  .pa-grid-2 .pa-field-note { grid-column: 1 / -1; }
  .pa-hist-item { grid-template-columns: 1fr auto; }
}

@media (max-width: 640px) {
  .pa-card { padding: 14px; }
  .pa-grid, .pa-grid-2 { grid-template-columns: 1fr; }
  .pa-facts .fact dd { font-size: 19px; }
  .pa-actions { flex-wrap: wrap; justify-content: flex-start; }
  .pa-hist-item { grid-template-columns: 1fr; gap: 4px; }
}
`;
