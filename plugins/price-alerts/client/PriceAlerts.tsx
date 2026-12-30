// Price alerts management UI (slot nav.page, key "price-alerts", mounted at #price-alerts).
import { useHostEnv } from "@sealpilot/plugin-client";
import { ErrorState, Loading, SkeletonCard, SkeletonText, useToast } from "@sealpilot/ui";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errorText, type Account, type Channel } from "../../../web/src/api";
import { dateTime, pct, price } from "../../../web/src/format";
import { IconBell } from "../../../web/src/icons";
import {
  alertStatus,
  applyOffsetPct,
  distancePct,
  exchangeHint,
  exchangeLabel,
  filterAlerts,
  formatInputPrice,
  losslessInputPrice,
  suggestDirection,
  type AlertFilter,
  type Direction,
  type PriceAlertItem,
  type PriceAlertsPayload,
  type RepeatMode,
  type StreamStatus,
  type TriggerHistoryItem,
} from "./math";
import { fill, TEXT } from "./i18n";

const BASE = "/p/sealpilot.price-alerts";
const POLL_MS = 3_000;
const OFFSETS = [-5, -2, -1, 1, 2, 5];

type T = (typeof TEXT)["en"] | (typeof TEXT)["zh"];

function formatDist(d: number): string {
  const sign = d > 0 ? "+" : d < 0 ? "−" : "";
  return `${sign}${pct(Math.abs(d))}`;
}

function StreamBadge({ T, stream }: { T: T; stream?: StreamStatus }) {
  const kind = stream?.status ?? "idle";
  const cls =
    kind === "live" ? "pa-pill ok" : kind === "error" ? "pa-pill err" : kind === "pass_only" || kind === "connecting" ? "pa-pill warn" : "pa-pill";
  const label =
    kind === "live"
      ? T.streamLive
      : kind === "connecting"
        ? T.streamConnecting
        : kind === "pass_only"
          ? T.streamPassOnly
          : kind === "error"
            ? T.streamError
            : T.streamIdle;
  return (
    <span className={cls} title={stream?.error ?? undefined}>
      <span className="pa-dot" aria-hidden="true" />
      {label}
    </span>
  );
}

function HistoryDeliveryBadge({ T, item }: { T: T; item: TriggerHistoryItem }) {
  if (item.delivery_error === "pending") return <span className="pa-pill warn">{T.sending}</span>;
  if (item.delivery_error === "no_channel") {
    return <span className="pa-pill warn">{T.histNoChannel}</span>;
  }
  if (item.failed > 0 || item.delivery_error) {
    return (
      <span className="pa-pill err" title={item.delivery_error ?? undefined}>
        {fill(T.histFailed, { n: Math.max(1, item.failed) })}
      </span>
    );
  }
  if (item.delivered > 0) {
    return <span className="pa-pill ok">{fill(T.histDelivered, { n: item.delivered })}</span>;
  }
  return <span className="pa-pill">{T.histNoChannel}</span>;
}

export function PriceAlertsPage(_props: { accounts?: Account[] }) {
  const { lang: rawLang } = useHostEnv();
  const lang = rawLang === "zh" ? "zh" : "en";
  const T = TEXT[lang];
  const toast = useToast();

  const [data, setData] = useState<PriceAlertsPayload | null>(null);
  const [err, setErr] = useState("");
  const [round, setRound] = useState(0);
  const [destinations, setDestinations] = useState<number | null>(null);

  // Form state
  const [editingId, setEditingId] = useState<number | null>(null);
  const [exchange, setExchange] = useState("");
  const [inst, setInst] = useState("");
  const [direction, setDirection] = useState<Direction>("above");
  const [targetInput, setTargetInput] = useState("");
  const [mode, setMode] = useState<RepeatMode>("once");
  const [cooldownInput, setCooldownInput] = useState("60");
  const [note, setNote] = useState("");
  const [formErr, setFormErr] = useState("");
  const [saving, setSaving] = useState(false);

  const [filter, setFilter] = useState<AlertFilter>("all");
  const [busyId, setBusyId] = useState<number | null>(null);
  const [clearing, setClearing] = useState(false);
  const cooldownInitialized = useRef(false);
  const formRef = useRef<HTMLDivElement>(null);

  const load = useCallback(async () => {
    try {
      const payload = await api<PriceAlertsPayload>("GET", `${BASE}/alerts`);
      setData(payload);
      setErr("");
      setExchange((cur) => {
        if (cur) return cur;
        return payload.exchanges[0]?.id ?? "";
      });
      if (!cooldownInitialized.current) {
        cooldownInitialized.current = true;
        setCooldownInput(String(payload.config.default_cooldown_min));
      }
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, round]);

  useEffect(() => {
    Promise.all([api<Channel[]>("GET", "/channels"), api<unknown[]>("GET", "/push")]).then(
      ([c, d]) => setDestinations(c.filter((x) => x.enabled).length + d.length),
      () => {},
    );
  }, []);

  const shouldPoll = data?.alerts.some((a) => a.enabled) || data?.history.some((h) => h.delivery_error === "pending");
  useEffect(() => {
    if (!shouldPoll) return;
    const id = setInterval(() => {
      if (document.visibilityState === "visible") void load();
    }, POLL_MS);
    return () => clearInterval(id);
  }, [shouldPoll, load]);

  const refPrice = useMemo(() => {
    if (!data || !exchange || !inst.trim()) return null;
    const keyInst = exchange === "hyperliquid" ? inst.trim() : inst.trim().toUpperCase();
    const fromAlert = data.alerts.find((a) => a.exchange === exchange && a.inst === keyInst && a.current_px != null);
    if (fromAlert?.current_px != null) return fromAlert.current_px;
    const fromSug = data.suggestions.find((s) => s.exchange === exchange && s.inst === keyInst && s.mark != null);
    return fromSug?.mark ?? null;
  }, [data, exchange, inst]);

  const parsedTarget = Number(targetInput);
  const liveDist = distancePct(refPrice, parsedTarget);

  const selectedExchangeOption = useMemo(() => data?.exchanges.find((e) => e.id === exchange), [data, exchange]);

  const datalistInsts = useMemo(() => {
    if (!data) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const s of data.suggestions) {
      if (s.exchange === exchange && !seen.has(s.inst)) {
        seen.add(s.inst);
        out.push(s.inst);
      }
    }
    return out;
  }, [data, exchange]);

  const counts = useMemo(() => {
    const alerts = data?.alerts ?? [];
    let active = 0;
    let triggered = 0;
    let paused = 0;
    for (const a of alerts) {
      const st = alertStatus(a);
      if (st === "active") active++;
      else if (st === "triggered") triggered++;
      else paused++;
    }
    const liveStreams = Object.values(data?.streams ?? {}).filter((s) => s.status === "live").length;
    return { total: alerts.length, active, triggered, paused, liveStreams };
  }, [data]);

  const filteredAlerts = useMemo(() => filterAlerts(data?.alerts ?? [], filter), [data, filter]);

  const resetForm = () => {
    setEditingId(null);
    setTargetInput("");
    setNote("");
    setFormErr("");
    setMode("once");
    setCooldownInput(String(data?.config.default_cooldown_min ?? 60));
  };

  const applyPick = (ex: string, symbol: string, mark: number | null) => {
    setEditingId(null);
    setExchange(ex);
    setInst(symbol);
    setFormErr("");
    if (mark != null && mark > 0) {
      setTargetInput(formatInputPrice(applyOffsetPct(mark, 1)));
      setDirection("above");
    }
  };

  const applyOffset = (offsetPct: number) => {
    if (refPrice == null || refPrice <= 0) return;
    const next = applyOffsetPct(refPrice, offsetPct);
    setTargetInput(formatInputPrice(next));
    setDirection(suggestDirection(refPrice, next));
  };

  const startEdit = (a: PriceAlertItem) => {
    setEditingId(a.id);
    setExchange(a.exchange);
    setInst(a.inst);
    setDirection(a.direction);
    setTargetInput(losslessInputPrice(a.target_px));
    setMode(a.mode);
    setCooldownInput(String(a.cooldown_min));
    setNote(a.note);
    setFormErr("");
    formRef.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  };

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setFormErr("");
    const ex = exchange.trim().toLowerCase();
    const symbol = inst.trim();
    const targetPx = Number(targetInput);
    const cooldown = Number(cooldownInput);

    if (!ex) return setFormErr(T.errExchange);
    if (!symbol) return setFormErr(T.errInst);
    if (!Number.isFinite(targetPx) || targetPx <= 0) return setFormErr(T.errTarget);
    if (mode === "repeat" && (!Number.isInteger(cooldown) || cooldown < 1 || cooldown > 10080)) {
      return setFormErr(T.errCooldown);
    }

    setSaving(true);
    try {
      if (editingId != null) {
        await api("PUT", `${BASE}/alerts/${editingId}`, {
          direction,
          target_px: targetPx,
          mode,
          cooldown_min: mode === "repeat" ? cooldown : data?.config.default_cooldown_min ?? 60,
          note: note.trim(),
        });
        toast({ text: T.savedMsg, kind: "ok" });
      } else {
        await api("POST", `${BASE}/alerts`, {
          exchange: ex,
          inst: symbol,
          direction,
          target_px: targetPx,
          mode,
          cooldown_min: mode === "repeat" ? cooldown : data?.config.default_cooldown_min ?? 60,
          note: note.trim(),
        });
        toast({ text: T.createdMsg, kind: "ok" });
      }
      resetForm();
      await load();
    } catch (e2) {
      setFormErr(errorText(e2));
    } finally {
      setSaving(false);
    }
  };

  const toggleEnabled = async (a: PriceAlertItem) => {
    setBusyId(a.id);
    try {
      await api("PUT", `${BASE}/alerts/${a.id}`, { enabled: !a.enabled });
      await load();
    } catch (e) {
      toast({ text: errorText(e), kind: "error" });
    } finally {
      setBusyId(null);
    }
  };

  const removeAlert = async (a: PriceAlertItem) => {
    setBusyId(a.id);
    try {
      await api("DELETE", `${BASE}/alerts/${a.id}`);
      if (editingId === a.id) resetForm();
      toast({ text: T.deletedMsg, kind: "ok" });
      await load();
    } catch (e) {
      toast({ text: errorText(e), kind: "error" });
    } finally {
      setBusyId(null);
    }
  };

  const clearHistory = async () => {
    setClearing(true);
    try {
      await api("DELETE", `${BASE}/history`);
      toast({ text: T.historyCleared, kind: "ok" });
      await load();
    } catch (e) {
      toast({ text: errorText(e), kind: "error" });
    } finally {
      setClearing(false);
    }
  };

  if (!data) {
    if (err) {
      return <ErrorState title={T.loadErrTitle} detail={err} onRetry={() => setRound((n) => n + 1)} retryLabel={T.retry} />;
    }
    return (
      <Loading label={T.loading} className="pa-root">
        <h1>
          <SkeletonText lines={2} widths={["40%", "68%"]} />
        </h1>
        <SkeletonCard lines={3} block={180} />
      </Loading>
    );
  }

  return (
    <section className="log pa-root">
      <header className="page-head">
        <h1>{T.title}</h1>
        <p>{T.sub}</p>
      </header>

      {err && (
        <div className="banner" role="alert">
          {T.loadErrTitle} {err}
          <button type="button" className="link" onClick={() => void load()}>{T.retry}</button>
        </div>
      )}

      {destinations === 0 && (
        <p className="banner">
          <IconBell />
          {T.chNone}{" "}
          <a className="link" href="#channels">
            {T.chSetUp}
          </a>
        </p>
      )}

      <dl className="facts pa-facts">
        <div className="fact">
          <dt>{T.kActive}</dt>
          <dd>{counts.active}</dd>
        </div>
        <div className="fact">
          <dt>{T.kTriggered}</dt>
          <dd>{data.history.length}</dd>
        </div>
        <div className="fact">
          <dt>{T.kStreams}</dt>
          <dd className={counts.liveStreams > 0 ? "pos" : ""}>{counts.liveStreams}</dd>
        </div>
        <div className="fact">
          <dt>{T.kChannels}</dt>
          <dd className={destinations === 0 ? "muted" : "pos"}>{destinations === 0 ? T.kChannelsOff : T.kChannelsOk}</dd>
        </div>
      </dl>

      <div className="pa-card" ref={formRef}>
        <div className="pa-card-head">
          <h2>{editingId != null ? T.formEdit : T.formNew}</h2>
          {editingId != null && (
            <button type="button" className="link" onClick={resetForm}>
              {T.cancelBtn}
            </button>
          )}
        </div>

        {editingId == null && data.suggestions.length > 0 && (
          <div className="pa-picks">
            <span className="pa-picks-label">{T.quickPick}</span>
            <div className="pa-pick-row">
              {data.suggestions.slice(0, 12).map((s) => {
                const active = exchange === s.exchange && inst === s.inst;
                return (
                  <button
                    key={`${s.exchange}:${s.inst}`}
                    type="button"
                    className={active ? "pa-pick active" : "pa-pick"}
                    onClick={() => applyPick(s.exchange, s.inst, s.mark)}
                  >
                    {s.source === "position" && <span className="pa-pick-tag">{T.pickPos}</span>}
                    <span>{s.inst}</span>
                    <span className="pa-ex-tag">{s.exchange}</span>
                    {s.mark != null && <span className="pa-pick-px">{price(s.mark, 6)}</span>}
                  </button>
                );
              })}
            </div>
          </div>
        )}

        <form className="pa-form" onSubmit={submit}>
          <div className="pa-grid">
            <label className="pa-field">
              <span>{T.exchange}</span>
              <select
                value={exchange}
                disabled={editingId != null}
                onChange={(e) => {
                  setExchange(e.target.value);
                  setFormErr("");
                }}
              >
                {data.exchanges.map((ex) => (
                  <option key={ex.id} value={ex.id}>
                    {exchangeLabel(ex.id)}
                  </option>
                ))}
              </select>
            </label>

            <label className="pa-field">
              <span>{T.inst}</span>
              <input
                value={inst}
                disabled={editingId != null}
                list="pa-inst-list"
                placeholder={exchangeHint(exchange)}
                autoComplete="off"
                onChange={(e) => {
                  setInst(e.target.value);
                  setFormErr("");
                }}
              />
              <datalist id="pa-inst-list">
                {datalistInsts.map((symbol) => (
                  <option key={symbol} value={symbol} />
                ))}
              </datalist>
              <span className="pa-hint">{fill(T.instHint, { ex: exchangeHint(exchange) })}</span>
            </label>

            <div className="pa-field">
              <span>{T.direction}</span>
              <div className="pa-seg" role="group" aria-label={T.direction}>
                <button
                  type="button"
                  className={direction === "above" ? "active above" : ""}
                  onClick={() => setDirection("above")}
                >
                  {T.dirAbove}
                </button>
                <button
                  type="button"
                  className={direction === "below" ? "active below" : ""}
                  onClick={() => setDirection("below")}
                >
                  {T.dirBelow}
                </button>
              </div>
            </div>

            <label className="pa-field">
              <span>{T.targetPx}</span>
              <input
                type="number"
                step="any"
                min="0"
                inputMode="decimal"
                placeholder={refPrice != null ? formatInputPrice(refPrice) : "0"}
                value={targetInput}
                onChange={(e) => {
                  setTargetInput(e.target.value);
                  setFormErr("");
                }}
              />
              {liveDist != null && (
                <span className="pa-hint">{fill(T.distAway, { d: formatDist(liveDist) })}</span>
              )}
            </label>
          </div>

          {refPrice != null && refPrice > 0 && (
            <div className="pa-offsets">
              <span className="pa-ref-px">{fill(T.curPx, { px: price(refPrice, 6) })}</span>
              {OFFSETS.map((o) => (
                <button key={o} type="button" className="pa-offset-btn" onClick={() => applyOffset(o)}>
                  {o > 0 ? `+${o}%` : `${o}%`}
                </button>
              ))}
            </div>
          )}

          {selectedExchangeOption && !selectedExchangeOption.supports_mark_stream && (
            <p className="pa-hint pa-hint-warn">{fill(T.passOnlyNote, { ex: exchangeLabel(exchange) })}</p>
          )}

          <div className="pa-grid-2">
            <div className="pa-field">
              <span>{T.mode}</span>
              <div className="pa-seg" role="group" aria-label={T.mode}>
                <button type="button" className={mode === "once" ? "active" : ""} onClick={() => setMode("once")}>
                  {T.modeOnce}
                </button>
                <button type="button" className={mode === "repeat" ? "active" : ""} onClick={() => setMode("repeat")}>
                  {T.modeRepeat}
                </button>
              </div>
            </div>

            {mode === "repeat" ? (
              <label className="pa-field">
                <span>{T.cooldown}</span>
                <input
                  type="number"
                  min={1}
                  max={10080}
                  step={1}
                  value={cooldownInput}
                  onChange={(e) => {
                    setCooldownInput(e.target.value);
                    setFormErr("");
                  }}
                />
              </label>
            ) : (
              <div aria-hidden="true" />
            )}

            <label className="pa-field pa-field-note">
              <span>{T.note}</span>
              <input
                value={note}
                maxLength={240}
                placeholder={T.notePlaceholder}
                onChange={(e) => setNote(e.target.value)}
              />
            </label>
          </div>

          <div className="pa-form-foot">
            <button type="submit" disabled={saving} aria-busy={saving}>
              {editingId != null ? T.saveBtn : T.createBtn}
            </button>
            {editingId != null && (
              <button type="button" className="ghost" onClick={resetForm}>
                {T.cancelBtn}
              </button>
            )}
            {formErr && <p className="error">{formErr}</p>}
          </div>
        </form>
      </div>

      <div className="pa-card scroll-x">
        <div className="pa-card-head">
          <h2>{T.listTitle}</h2>
          <div className="pa-filters" role="tablist" aria-label={T.listTitle}>
            {(
              [
                ["all", `${T.fAll} (${counts.total})`],
                ["active", `${T.fActive} (${counts.active})`],
                ["triggered", `${T.fTriggered} (${counts.triggered})`],
                ["paused", `${T.fPaused} (${counts.paused})`],
              ] as const
            ).map(([k, lbl]) => (
              <button
                key={k}
                type="button"
                role="tab"
                aria-selected={filter === k}
                className={filter === k ? "pa-filter active" : "pa-filter"}
                onClick={() => setFilter(k)}
              >
                {lbl}
              </button>
            ))}
          </div>
        </div>

        {data.alerts.length === 0 ? (
          <p className="muted">{T.emptyAll}</p>
        ) : filteredAlerts.length === 0 ? (
          <p className="muted">{T.emptyFiltered}</p>
        ) : (
          <table className="reflow">
            <thead>
              <tr>
                <th>{T.colInst}</th>
                <th>{T.colCond}</th>
                <th className="r">{T.colNow}</th>
                <th>{T.colMode}</th>
                <th>{T.colStatus}</th>
                <th className="r">{T.colActions}</th>
              </tr>
            </thead>
            <tbody>
              {filteredAlerts.map((a) => {
                const st = alertStatus(a);
                const stream = data.inst_streams[`${a.exchange}:${a.inst}`] ?? data.streams[a.exchange];
                const dist = a.distance_pct ?? distancePct(a.current_px, a.target_px);
                return (
                  <tr key={a.id} className={a.enabled ? "" : "pa-row-off"}>
                    <td className="reflow-head">
                      <div className="pa-inst-cell">
                        <span className="pa-inst-main">
                          <span>{a.inst}</span>
                          <span className="pa-ex-tag">{a.exchange}</span>
                        </span>
                        {a.note && (
                          <span className="pa-note" title={a.note}>
                            {a.note}
                          </span>
                        )}
                      </div>
                    </td>
                    <td data-label={T.colCond}>
                      <span className={`pa-cond ${a.direction}`}>
                        {a.direction === "above" ? "≥" : "≤"} {price(a.target_px, 6)}
                      </span>
                      {a.trigger_count > 0 && (
                        <span className="pa-sub">{fill(T.firedCount, { n: a.trigger_count })}</span>
                      )}
                    </td>
                    <td className="r" data-label={T.colNow}>
                      {a.current_px != null ? (
                        <>
                          <span>{price(a.current_px, 6)}</span>
                          {dist != null && <span className="pa-sub">{formatDist(dist)}</span>}
                        </>
                      ) : (
                        <span className="muted">—</span>
                      )}
                    </td>
                    <td data-label={T.colMode}>
                      <span className="small">
                        {a.mode === "once" ? T.onceShort : fill(T.repeatShort, { m: a.cooldown_min })}
                      </span>
                    </td>
                    <td data-label={T.colStatus}>
                      {st === "active" ? (
                        <StreamBadge T={T} stream={stream} />
                      ) : st === "triggered" ? (
                        <span className="pa-pill ok">{T.stTriggered}</span>
                      ) : (
                        <span className="pa-pill">{T.stPaused}</span>
                      )}
                    </td>
                    <td className="r" data-label={T.colActions}>
                      <span className="pa-actions">
                        <button
                          type="button"
                          className="link"
                          disabled={busyId === a.id}
                          onClick={() => toggleEnabled(a)}
                        >
                          {a.enabled ? T.pauseBtn : st === "triggered" ? T.rearmBtn : T.resumeBtn}
                        </button>
                        <button
                          type="button"
                          className="link"
                          disabled={busyId === a.id}
                          onClick={() => startEdit(a)}
                        >
                          {T.editBtn}
                        </button>
                        <button
                          type="button"
                          className="link"
                          disabled={busyId === a.id}
                          onClick={() => removeAlert(a)}
                        >
                          {T.deleteBtn}
                        </button>
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>

      <div className="pa-card">
        <div className="pa-card-head">
          <h2>{T.histTitle}</h2>
          {data.history.length > 0 && (
            <button type="button" className="link" disabled={clearing} onClick={clearHistory}>
              {T.clearHist}
            </button>
          )}
        </div>

        {data.history.length === 0 ? (
          <p className="muted">{T.emptyHist}</p>
        ) : (
          <ul className="pa-hist-list">
            {data.history.map((h) => (
              <li key={h.id} className="pa-hist-item">
                <span className="pa-hist-time">{dateTime(h.triggered_at)}</span>
                <span className="pa-hist-msg">
                  <span className="pa-inst-main">
                    <span>{h.inst}</span>
                    <span className="pa-ex-tag">{h.exchange}</span>
                  </span>
                  {h.note && <span className="pa-hist-note">{h.note}</span>}
                </span>
                <span className="pa-hist-px">
                  <span className={h.direction === "above" ? "pos" : "neg"}>
                    {h.direction === "above" ? "≥" : "≤"} {price(h.target_px, 6)}
                  </span>
                  {" → "}
                  <span>{price(h.triggered_px, 6)}</span>
                </span>
                <HistoryDeliveryBadge T={T} item={h} />
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
