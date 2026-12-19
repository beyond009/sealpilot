// Browser part of ai.review: the AI review of one trade, in the trade's detail beside its fills (slot trade.panel,
// key "detail"), and the feature's switch.
import { definePlugin, useHostEnv, useT } from "@sealpilot/plugin-client";
import { useEffect, useState } from "react";
import { api, dateTime, errorText, FeatureRow, Markdown, useFeature, type RowProps } from "../../ai-all/client/kit";
import { strings } from "./i18n";

type AiNote = { text: string; model: string; created_at: number };

function Review({ account, trade }: { account: number; trade: string }) {
  const t = useT();
  const { lang } = useHostEnv();
  const f = useFeature();
  const on = !!f?.on;
  const [note, setNote] = useState<AiNote | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const q = `account=${account}&key=${encodeURIComponent(trade)}`;
  useEffect(() => {
    if (on) api<AiNote | null>("GET", `/p/ai.review/review?${q}&lang=${lang}`).then(setNote, () => {});
  }, [q, lang, on]);
  if (!on) return null;
  const review = async () => {
    setBusy(true);
    setErr("");
    try {
      setNote(await api<AiNote>("POST", "/p/ai.review/review", { account, key: trade, lang }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="review">
      <div className="row-between">
        <h4>{t("aiReview")}</h4>
        <button className="secondary" onClick={review} disabled={busy}>
          {busy ? t("aiWriting") : note ? t("aiReviewAgain") : t("aiReviewWrite")}
        </button>
      </div>
      {note ? (
        <>
          <Markdown text={note.text} />
          <p className="muted small">
            {note.model} · {dateTime(note.created_at)}
          </p>
        </>
      ) : (
        !busy && <p className="muted small">{t("aiReviewHint")}</p>
      )}
      {err && <p className="error">{err}</p>}
    </div>
  );
}

export default definePlugin({
  id: "ai.review",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register<{ account: number; trade: string }>({ name: "trade.panel", key: "detail", order: 10 }, Review);
    ctx.slots.register<RowProps>({ name: "settings.section", key: "ai.feature", order: 50 }, (p) => <FeatureRow name="trade_review" {...p} />);
  },
});
