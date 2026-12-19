// Browser part of sealpilot.bench: one trade against its random entries (slot trade.panel, key "bench", on the
// trades page and in the trial page's trade list) and the trial's summary line (slot trial.section).
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { api, errorText } from "../../../web/src/api";
import { dateTime } from "../../../web/src/format";
import { strings } from "./i18n";
import { benchText, signedPct, type Benchmark } from "./text";

const BASE = "/p/sealpilot.bench/rpc";

/** The trade panel's answer (rpc trade / request). */
export type TradeBench = {
  state: "done" | "no_prices" | "waiting" | "queued" | "none";
  real: number | null;
  control?: number;
  beat?: boolean | null;
  note?: string;
  ready_at?: number | null;
};

function TrialSummary({ card }: { card?: { trades: number; benchmark?: Benchmark } }) {
  const t = useT();
  if (!card?.benchmark || (card.trades === 0 && card.benchmark.trades === 0)) return null;
  return <p className="muted small trial-note">{benchText(t, card.benchmark)}</p>;
}

function TradePanel({ account, trade }: { account: number; trade: string }) {
  const t = useT();
  const [v, setV] = useState<TradeBench | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  useEffect(() => {
    api<TradeBench>("POST", `${BASE}/trade`, { account, key: trade }).then(setV, () => setV(null));
  }, [account, trade]);
  if (!v) return null;
  const ask = async () => {
    setBusy(true);
    setErr("");
    try {
      setV(await api<TradeBench>("POST", `${BASE}/request`, { account, key: trade }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="bench-trade">
      <h4>{t("tradeTitle")}</h4>
      {v.state === "done" ? (
        <p className="small">
          {t("tradeDone", { real: signedPct(v.real), ctrl: signedPct(v.control) })} {v.beat === null || v.beat === undefined ? null : v.beat ? <span className="ok">{t("tradeBeat")}</span> : <span className="warn">{t("tradeLost")}</span>}
        </p>
      ) : v.state === "no_prices" ? (
        <p className="muted small">{t("tradeNoPrices", { note: v.note ?? "" })}</p>
      ) : v.state === "waiting" ? (
        <p className="muted small">{t("tradeWaiting", { at: v.ready_at ? dateTime(v.ready_at) : "—" })}</p>
      ) : v.state === "queued" ? (
        <p className="muted small">{t("tradeQueued")}</p>
      ) : (
        <p className="muted small">
          {t("tradeNone")}{" "}
          <button className="link" onClick={ask} disabled={busy}>
            {busy ? t("tradeAsking") : t("tradeAsk")}
          </button>
        </p>
      )}
      {err && <p className="error small">{err}</p>}
    </div>
  );
}

export default definePlugin({
  id: "sealpilot.bench",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register<{ account: number; trade: string }>({ name: "trade.panel", key: "bench", order: 30 }, TradePanel);
    ctx.slots.register({ name: "trial.section", key: "bench", order: 10 }, TrialSummary);
  },
});
