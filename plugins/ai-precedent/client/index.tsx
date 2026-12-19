// Browser part of ai.precedent (前车之鉴): the AI page's tab with the recent openings judged against similar past
// trades, a dry run on the positions open now, and the feature's switch.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { AiIcon, api, BusyButton, dateTime, EmptyState, ErrorState, errorText, FeatureRow, FeatureTab, money, SkeletonCards, type RowProps } from "../../ai-all/client/kit";
import { tipOf, verdictOf } from "./verdict";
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
  const [open, setOpen] = useState(false);
  const r = item.result;
  const v = verdictOf(r);
  const enough = v !== "thin";
  // A preset tag ("chase") reads in the page's language; the reader's own tags as written.
  const tagName = (tag: string) => {
    const s = t(`tag_${tag}`);
    return s === `tag_${tag}` ? tag : s;
  };
  const tip = tipOf(item.text);
  const hasMore = !!(r.quote || r.top_tag || tip || r.examples.length);
  const losses = r.similar - r.wins;
  const moreId = `prec-more-${item.id ?? "p"}-${r.opened_ms}`;
  return (
    <article className={`prec-card prec-${v}`}>
      <header>
        <div className="prec-title">
          <span className={`prec-dir ${r.dir}`}>{r.dir === "long" ? t("long") : t("short")}</span>
          <strong>{r.base}</strong>
          <span className="muted small">{t("aiPrecOpened", { time: dateTime(r.opened_ms) })}</span>
        </div>
        <span className="prec-sim" title={t("aiPrecSimilar")}>
          <b>{r.similar}</b>
          <span>{t("aiPrecSimilarShort")}</span>
        </span>
      </header>
      <div className="prec-verdict">
        <span className={`chip ${v === "bad" ? "warn" : v === "ok" ? "ok" : ""}`}>
          {v === "bad" ? (preview ? t("aiPrecWouldSend") : item.sent ? t("aiPrecSent") : t("aiPrecBad")) : v === "ok" ? t("aiPrecFine") : t("aiPrecThin")}
        </span>
        {r.conditions.map((c, i) => (
          <span key={i} className="prec-cond">
            {condText(c, t)}
          </span>
        ))}
      </div>
      {enough ? (
        <div className="prec-result">
          <div className="prec-figs">
            <div>
              <span className="muted small">{t("aiPrecWinRate")}</span>
              <b className={r.win_rate + 0.05 < r.base_win_rate ? "neg" : undefined}>{Math.round(r.win_rate * 100)}%</b>
              <span className="muted small">{t("aiPrecUsual", { n: Math.round(r.base_win_rate * 100) })}</span>
            </div>
            <div className="r">
              <span className="muted small">{t("aiPrecNet")}</span>
              <b className={r.net < 0 ? "neg" : "pos"}>{money(r.net)}</b>
            </div>
          </div>
          <div className="prec-bar" role="img" aria-label={t("aiPrecBarLabel", { w: r.wins, l: losses, u: Math.round(r.base_win_rate * 100) })}>
            <span className="won" style={{ width: `${r.win_rate * 100}%` }} />
            <span className="lost" style={{ width: `${(1 - r.win_rate) * 100}%` }} />
            <span className="usual" style={{ left: `${r.base_win_rate * 100}%` }} />
          </div>
          <div className="prec-bar-legend small">
            <span>
              <i className="won" />
              {t("aiPrecWon", { n: r.wins })}
            </span>
            <span>
              <i className="lost" />
              {t("aiPrecLost", { n: losses })}
            </span>
            <span className="muted">
              <i className="usual" />
              {t("aiPrecUsualMark")}
            </span>
          </div>
        </div>
      ) : (
        <p className="muted small">{t("aiPrecThinText", { n: r.similar })}</p>
      )}
      {hasMore && (
        <>
          <button type="button" className="prec-more-btn" aria-expanded={open} aria-controls={moreId} onClick={() => setOpen((x) => !x)}>
            <AiIcon name="chevron" size={14} />
            {tip ? t("aiPrecMoreTip") : t("aiPrecMore")}
          </button>
          <div id={moreId} className={open ? "prec-more open" : "prec-more"} hidden={!open}>
            {tip && (
              <p className="prec-tip">
                <AiIcon name="sparkle" size={15} />
                <span>{tip}</span>
              </p>
            )}
            {r.quote && <blockquote className="prec-quote">{r.quote}</blockquote>}
            {r.top_tag && <p className="small">{t("aiPrecTag", { n: r.top_tag[1], tag: tagName(r.top_tag[0]) })}</p>}
            {r.examples.length > 0 && (
              <ul className="prec-examples">
                {r.examples.slice(0, 5).map((x, i) => (
                  <li key={i}>
                    <span>
                      {x.base} {x.dir === "long" ? t("long") : t("short")}
                    </span>
                    <span className="muted">{dateTime(x.closed_ms)}</span>
                    <b className={x.net < 0 ? "neg" : "pos"}>{money(x.net)}</b>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </>
      )}
    </article>
  );
}

function Precedents() {
  const t = useT();
  const [items, setItems] = useState<PrecItem[] | null>(null);
  const [loadErr, setLoadErr] = useState("");
  const [preview, setPreview] = useState<PrecItem[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const load = () => {
    setLoadErr("");
    setItems(null);
    api<{ items: PrecItem[] }>("GET", "/p/ai.precedent/precedents").then((r) => setItems(r.items), (e) => setLoadErr(errorText(e)));
  };
  useEffect(load, []);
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
        <div className="prec-intro-head">
          <span className="prec-intro-icon" aria-hidden="true">
            <AiIcon name="precedent" size={20} />
          </span>
          <div>
            <h3>{t("aiPrecIntro")}</h3>
            <p className="muted small">{t("aiPrecHow")}</p>
          </div>
        </div>
        <div className="inline">
          <BusyButton className="secondary" onClick={tryNow} busy={busy}>
            {busy ? t("checking") : t("aiPrecTry")}
          </BusyButton>
          {preview && !busy && (
            <button type="button" className="link" onClick={() => setPreview(null)}>
              {t("aiPrecHidePreview")}
            </button>
          )}
        </div>
        {err && <ErrorState compact text={err} onRetry={tryNow} />}
        {busy && <SkeletonCards n={1} />}
        {!busy && preview && (preview.length === 0 ? <EmptyState icon="inbox" text={t("aiPrecNoOpen")} /> : <div className="prec-list">{preview.map((it, i) => <PrecCard key={i} item={it} preview />)}</div>)}
      </div>
      <div className="prec-head">
        <h4>{t("aiPrecRecent")}</h4>
        {items && items.length > 0 && <span className="muted small">{t("aiPrecCount", { n: items.length })}</span>}
      </div>
      {loadErr ? (
        <ErrorState text={loadErr} onRetry={load} />
      ) : items === null ? (
        <SkeletonCards n={2} className="prec-list" />
      ) : items.length === 0 ? (
        <EmptyState icon="precedent" title={t("aiPrecNoneTitle")} text={t("aiPrecNone")} />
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
    <FeatureTab off={{ title: t("aiPrecIntro"), text: t("aiPrecOff"), icon: "precedent" }}>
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
