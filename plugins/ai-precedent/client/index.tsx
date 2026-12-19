// Browser part of ai.precedent (前车之鉴): the AI page's tab with the recent openings judged against similar past
// trades, a dry run on the positions open now, and the feature's switch.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { api, dateTime, errorText, FeatureRow, FeatureTab, money, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";
import "./precedent.css";

type PrecCondition = { kind: "after_win"; minutes: number } | { kind: "day_down"; usd: number } | { kind: "same_dir_open"; count: number } | { kind: "large"; times: number };
type PrecResult = {
  base: string;
  dir: "long" | "short";
  opened_ms: number;
  similar: number;
  wins: number;
  win_rate: number;
  net: number;
  base_win_rate: number;
  conditions: PrecCondition[];
  examples: { base: string; dir: string; closed_ms: number; net: number }[];
  quote: string | null;
  top_tag: [string, number] | null;
  bad: boolean;
};
type PrecItem = { id?: number; ts?: number; sent?: boolean; result: PrecResult; text?: string | null };

function condText(c: PrecCondition, t: ReturnType<typeof useT>) {
  switch (c.kind) {
    case "after_win":
      return t("aiPrecAfterWin", { n: c.minutes });
    case "day_down":
      return t("aiPrecDayDown", { n: c.usd });
    case "same_dir_open":
      return t("aiPrecCrowd", { n: c.count });
    case "large":
      return t("aiPrecLarge", { n: c.times });
  }
}

function PrecCard({ item, preview }: { item: PrecItem; preview?: boolean }) {
  const t = useT();
  const r = item.result;
  const enough = r.similar >= 8;
  // A preset tag ("chase") reads in the page's language; the reader's own tags as written.
  const tagName = (tag: string) => {
    const s = t(`tag_${tag}`);
    return s === `tag_${tag}` ? tag : s;
  };
  const verdict = !enough ? "thin" : r.bad ? "bad" : "ok";
  return (
    <article className={`prec-card prec-${verdict}`}>
      <header>
        <strong>
          {r.base} {r.dir === "long" ? t("long") : t("short")}
        </strong>
        <span className="muted small">{t("aiPrecOpened", { time: dateTime(r.opened_ms) })}</span>
        <span className={`chip ${verdict === "bad" ? "warn" : verdict === "ok" ? "ok" : ""}`}>
          {verdict === "bad" ? (preview ? t("aiPrecWouldSend") : item.sent ? t("aiPrecSent") : t("aiPrecBad")) : verdict === "ok" ? t("aiPrecFine") : t("aiPrecThin")}
        </span>
      </header>
      {r.conditions.length > 0 && (
        <div className="prec-conds">
          {r.conditions.map((c, i) => (
            <span key={i} className="prec-cond">
              {condText(c, t)}
            </span>
          ))}
        </div>
      )}
      {enough ? (
        <div className="prec-stats">
          <div>
            <span className="muted small">{t("aiPrecSimilar")}</span>
            <b>{r.similar}</b>
          </div>
          <div>
            <span className="muted small">{t("aiPrecWinRate")}</span>
            <b className={r.win_rate + 0.05 < r.base_win_rate ? "neg" : undefined}>{Math.round(r.win_rate * 100)}%</b>
            <span className="muted small">{t("aiPrecUsual", { n: Math.round(r.base_win_rate * 100) })}</span>
          </div>
          <div>
            <span className="muted small">{t("aiPrecNet")}</span>
            <b className={r.net < 0 ? "neg" : "pos"}>{money(r.net)}</b>
          </div>
        </div>
      ) : (
        <p className="muted small">{t("aiPrecThinText", { n: r.similar })}</p>
      )}
      {r.top_tag && <p className="small">{t("aiPrecTag", { n: r.top_tag[1], tag: tagName(r.top_tag[0]) })}</p>}
      {r.quote && <blockquote className="prec-quote">{r.quote}</blockquote>}
      {item.text && item.text.includes("💡") && <p className="small prec-tip">💡 {item.text.split("💡").pop()?.trim()}</p>}
    </article>
  );
}

function Precedents() {
  const t = useT();
  const [items, setItems] = useState<PrecItem[] | null>(null);
  const [preview, setPreview] = useState<PrecItem[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  useEffect(() => {
    api<{ items: PrecItem[] }>("GET", "/p/ai.precedent/precedents").then((r) => setItems(r.items), (e) => setErr(errorText(e)));
  }, []);
  const tryNow = async () => {
    setBusy(true);
    setErr("");
    try {
      const r = await api<{ items: PrecItem[] }>("POST", "/p/ai.precedent/preview");
      setPreview(r.items);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="precedents">
      <div className="card prec-intro">
        <h3>{t("aiPrecIntro")}</h3>
        <p className="muted small">{t("aiPrecHow")}</p>
        <div className="inline">
          <button className="secondary" onClick={tryNow} disabled={busy}>
            {busy ? t("checking") : t("aiPrecTry")}
          </button>
        </div>
        {err && <p className="error">{err}</p>}
        {preview && (preview.length === 0 ? <p className="muted small">{t("aiPrecNoOpen")}</p> : <div className="prec-list">{preview.map((it, i) => <PrecCard key={i} item={it} preview />)}</div>)}
      </div>
      <h4 className="prec-head">{t("aiPrecRecent")}</h4>
      {items === null ? null : items.length === 0 ? (
        <p className="muted small">{t("aiPrecNone")}</p>
      ) : (
        <div className="prec-list">
          {items.map((it) => (
            <PrecCard key={it.id} item={it} />
          ))}
        </div>
      )}
    </div>
  );
}

function PrecedentTab() {
  const t = useT();
  return (
    <FeatureTab off={{ title: t("aiPrecIntro"), text: t("aiPrecOff"), wide: true }}>
      <Precedents />
    </FeatureTab>
  );
}

export default definePlugin({
  id: "ai.precedent",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register({ name: "ai.tab", key: "precedent", order: 30 }, PrecedentTab);
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 30 }, (p) => <FeatureRow name="precedent" {...p} />);
  },
});
