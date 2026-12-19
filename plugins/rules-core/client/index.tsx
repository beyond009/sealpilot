// Browser part of rules.core: the Rules page (slot nav.page, key "rules", mounted by the shell at #rules where the
// page always was). The settings come from and go back through the plugin's rpc `settings` / `save_settings`
// (checked again and saved with write:rules). The AI rule coach button opens the AI page's coach tab, as before.
// The shell renders the other plugins' settings.section cards (rules.custom's "Custom rules", iPhone Health) under it.
import { definePlugin, useT } from "@sealpilot/plugin-client";
import { useCallback, useEffect, useState } from "react";
import { ErrorState, Loading, Skeleton, SkeletonSettings, SkeletonText } from "@sealpilot/ui";
import { api, errorText, type RuleSettings } from "../../../web/src/api";
import { allZones, browserZone } from "../../../web/src/format";
import { IconSpark } from "../../../web/src/icons";
import { FlagGlyph } from "../../../web/src/RuleFlag";
import { strings } from "./i18n";

export const RULE_KEYS = ["no_stop", "risk_cap", "open_risk", "add_loser", "long_hold", "crowded", "win_rush", "daily_limit", "loss_cap", "liquidation", "off_list"];
const NUM_FIELDS: (keyof RuleSettings)[] = [
  "max_loss_usd",
  "max_open_risk_mult",
  "daily_loss_limit_usd",
  "max_hold_hours",
  "max_same_direction",
  "cooldown_after_win_min",
  "no_stop_grace_min",
  "remind_min",
];

function tzName(m: number): string {
  const sign = m < 0 ? "−" : "+";
  const a = Math.abs(m);
  return `UTC${sign}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, "0")}` : ""}`;
}

const rpc = <T,>(method: string, body?: unknown) => api<T>("POST", `/p/rules.core/rpc/${method}`, body ?? {});

export function RulesPage() {
  const t = useT();
  const browserTz = browserZone();
  const [r, setR] = useState<RuleSettings | null>(null);
  const [watch, setWatch] = useState("");
  const [msg, setMsgText] = useState("");
  const [msgOk, setMsgOk] = useState(false);
  const setMsg = (m: string, ok = false) => {
    setMsgText(m);
    setMsgOk(ok);
  };
  const [report, setReport] = useState("");
  const load = useCallback(
    () =>
      rpc<RuleSettings>("settings").then(
        (v) => {
          setR(v);
          setWatch(v.watchlist.join(", "));
          setMsg("");
        },
        (e) => setMsg(errorText(e)),
      ),
    [],
  );
  useEffect(() => {
    void load();
  }, [load]);
  // Until the settings come: the page's shape (title, intro, the rule switches); a failed read says so.
  if (!r)
    return msg ? (
      <ErrorState title={t("loadFailed")} detail={msg} onRetry={load} retryLabel={t("retry")} />
    ) : (
      <Loading label={t("loading")} className="rules-loading">
        <h2>
          <Skeleton width={120} />
        </h2>
        <SkeletonText lines={2} widths={["70%", "40%"]} />
        <Skeleton shape="block" width={180} height={38} />
        <SkeletonSettings rows={11} />
      </Loading>
    );
  const preview = () => api<{ text: string }>("GET", "/report").then((v) => setReport(v.text), (e) => setMsg(errorText(e)));
  const sendReport = () =>
    api<{ text: string; delivered: number }>("POST", "/report").then(
      (v) => {
        setReport(v.text);
        setMsg(t("reportSent", { n: v.delivered }), true);
      },
      (e) => setMsg(errorText(e)),
    );
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setMsg("");
    try {
      const watchlist = watch.split(/[,\s，]+/).map((s) => s.trim().toUpperCase()).filter(Boolean);
      const v = await rpc<RuleSettings>("save_settings", { ...r, watchlist });
      setR(v);
      setMsg(t("saved"), true);
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  return (
    <>
      <h2>{t("rulesTitle")}</h2>
      <p className="muted">{t("rulesIntro")}</p>
      <button
        type="button"
        className="secondary coach-entry"
        onClick={() => {
          sessionStorage.setItem("sealpilot.aiTab", "rules");
          window.location.hash = "ai";
        }}
      >
        <IconSpark />
        {t("aiCoachEntry")}
      </button>
      <form className="stack" onSubmit={save}>
        <div className="card">
          <div className="toggles">
            {RULE_KEYS.map((k) => (
              <label key={k} className="toggle-row">
                <span className="rule-name">
                  <FlagGlyph />
                  {t(`r_${k}`)}
                </span>
                <input type="checkbox" className="switch" checked={!!r.enabled[k]} onChange={(e) => setR({ ...r, enabled: { ...r.enabled, [k]: e.target.checked } })} />
              </label>
            ))}
          </div>
        </div>
        <div className="card">
          <div className="grid">
            {NUM_FIELDS.map((k) => (
              <label key={k}>
                {t(`f_${k}`)}
                <input type="number" step="any" min="0" value={r[k] as number} onChange={(e) => setR({ ...r, [k]: Number(e.target.value) })} />
              </label>
            ))}
            <label className="wide">
              {t("f_watchlist")}
              <input value={watch} onChange={(e) => setWatch(e.target.value)} />
            </label>
          </div>
        </div>
        <div className="card">
          <h3>{t("monitorTitle")}</h3>
          <div className="grid">
            <label>
              {t("f_tz")}
              <select value={r.tz_name ?? ""} onChange={(e) => setR({ ...r, tz_name: e.target.value, tz_source: "manual" })}>
                {!r.tz_name && <option value="">{tzName(r.tz_offset_min)}</option>}
                {allZones(r.tz_name, browserTz).map((z) => (
                  <option key={z} value={z}>
                    {z}
                  </option>
                ))}
              </select>
            </label>
            <label>
              {t("f_alert_lang")}
              <select value={r.alert_lang} onChange={(e) => setR({ ...r, alert_lang: e.target.value as "en" | "zh" })}>
                <option value="en">English</option>
                <option value="zh">中文</option>
              </select>
            </label>
            <p className="muted small wide tz-now">
              {t("tzNow", { tz: tzName(r.tz_offset_min), zone: r.tz_name ?? "—", src: t(`tzSrc_${r.tz_source}`) })}
              {r.tz_source === "manual" && r.tz_name !== browserTz && (
                <>
                  {" "}
                  <button type="button" className="link" onClick={() => setR({ ...r, tz_name: browserTz, tz_source: "browser" })}>
                    {t("useBrowserTz", { tz: browserTz })}
                  </button>
                </>
              )}
            </p>
          </div>
          <label className="toggle-row">
            <span>{t("f_note_prompts")}</span>
            <input type="checkbox" className="switch" checked={r.note_prompts} onChange={(e) => setR({ ...r, note_prompts: e.target.checked })} />
          </label>
          <label className="toggle-row">
            <span>{t("f_push_orders")}</span>
            <input type="checkbox" className="switch" checked={r.push_orders} onChange={(e) => setR({ ...r, push_orders: e.target.checked })} />
          </label>
          <div className="toggle-row">
            <label className="inline">
              <span>{t("f_daily_report")}</span>
              <input type="time" value={r.report_at} onChange={(e) => setR({ ...r, report_at: e.target.value })} disabled={!r.daily_report} />
            </label>
            <input type="checkbox" className="switch" aria-label={t("f_daily_report")} checked={r.daily_report} onChange={(e) => setR({ ...r, daily_report: e.target.checked })} />
          </div>
          <div className="inline">
            <button type="button" className="secondary" onClick={preview}>
              {t("previewReport")}
            </button>
            <button type="button" className="secondary" onClick={sendReport}>
              {t("sendReport")}
            </button>
          </div>
          {report && <pre className="report">{report}</pre>}
        </div>
        <div className="savebar">
          {msg ? <span className={msgOk ? "ok" : "error"}>{msg}</span> : <span />}
          <button>{t("save")}</button>
        </div>
      </form>
    </>
  );
}

export default definePlugin({
  id: "rules.core",
  i18n: strings,
  apply(ctx) {
    ctx.slots.register({ name: "nav.page", key: "rules", order: 10 }, RulesPage);
  },
});
