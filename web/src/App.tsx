import { useCallback, useContext, useEffect, useState } from "react";
import { api, errorText, CHANNEL_FIELDS, PLAIN_FIELDS, type Account, type Channel, type ChannelKind, type RuleSettings, type Session } from "./api";
import { Dashboard } from "./Dashboard";
import { Live } from "./Live";
import { enablePush, pushSupported, type PushDevice } from "./push";
import { Trades } from "./Trades";
import { dateTime, tzOffset } from "./format";
import { LangContext, initialLang, useT, type Lang } from "./i18n";

export function App() {
  const [lang, setLangState] = useState<Lang>(initialLang);
  const setLang = (l: Lang) => {
    localStorage.setItem("sealpilot.lang", l);
    setLangState(l);
  };
  const [session, setSession] = useState<Session | null>(null);
  const refresh = useCallback(() => {
    api<Session>("GET", "/session").then(setSession, () => setSession({ setup_needed: false, logged_in: false }));
  }, []);
  useEffect(refresh, [refresh]);

  return (
    <LangContext.Provider value={{ lang, setLang }}>
      {session === null ? null : session.setup_needed ? (
        <Gate mode="setup" onDone={refresh} />
      ) : !session.logged_in ? (
        <Gate mode="login" onDone={refresh} />
      ) : (
        <Shell onLogout={refresh} />
      )}
    </LangContext.Provider>
  );
}

function LangSwitch() {
  const { lang, setLang } = useLangCtx();
  return (
    <button className="link" onClick={() => setLang(lang === "zh" ? "en" : "zh")}>
      {lang === "zh" ? "English" : "中文"}
    </button>
  );
}

function useLangCtx() {
  return useContext(LangContext);
}

function Gate({ mode, onDone }: { mode: "setup" | "login"; onDone: () => void }) {
  const t = useT();
  const [token, setToken] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      if (mode === "setup") await api("POST", "/setup", { setup_token: token, password });
      else await api("POST", "/login", { password });
      onDone();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <main className="gate">
      <h1>{t("appName")}</h1>
      <p className="muted">{t("tagline")}</p>
      <form className="card" onSubmit={submit}>
        <h2>{mode === "setup" ? t("setupTitle") : t("loginTitle")}</h2>
        {mode === "setup" && (
          <label>
            {t("setupToken")}
            <input value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" required />
          </label>
        )}
        <label>
          {t("password")}
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete={mode === "setup" ? "new-password" : "current-password"}
            required
          />
          {mode === "setup" && <small className="muted">{t("passwordHint")}</small>}
        </label>
        {error && <p className="error">{error}</p>}
        <button disabled={busy}>{mode === "setup" ? t("create") : t("login")}</button>
      </form>
      <LangSwitch />
    </main>
  );
}

type Page = "live" | "dashboard" | "trades" | "accounts" | "rules" | "channels";
const PAGES: Page[] = ["live", "dashboard", "trades", "accounts", "rules", "channels"];
const PAGE_LABEL: Record<Page, string> = { live: "navLive", dashboard: "navDashboard", trades: "navTrades", accounts: "navAccounts", rules: "navRules", channels: "navChannels" };

function Shell({ onLogout }: { onLogout: () => void }) {
  const t = useT();
  const [page, setPage] = useState<Page>("live");
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  useEffect(() => {
    api<Account[]>("GET", "/accounts").then((l) => {
      setAccounts(l);
      if (l.length === 0) setPage("accounts");
    }, () => setAccounts([]));
  }, [page]);
  const logout = async () => {
    await api("POST", "/logout").catch(() => {});
    onLogout();
  };
  return (
    <div className="shell">
      <header>
        <strong>{t("appName")}</strong>
        <nav>
          {PAGES.map((p) => (
            <button key={p} className={page === p ? "tab active" : "tab"} onClick={() => setPage(p)}>
              {t(PAGE_LABEL[p])}
            </button>
          ))}
        </nav>
        <span className="spacer" />
        <LangSwitch />
        <button className="link" onClick={logout}>
          {t("logout")}
        </button>
      </header>
      <main className={page === "trades" ? "wide-main" : undefined}>
        {accounts === null ? null : page === "live" ? (
          <Live accounts={accounts} />
        ) : page === "dashboard" ? (
          <Dashboard accounts={accounts} />
        ) : page === "trades" ? (
          <Trades accounts={accounts} />
        ) : page === "accounts" ? (
          <Accounts />
        ) : page === "rules" ? (
          <Rules />
        ) : (
          <Channels />
        )}
      </main>
    </div>
  );
}

function Accounts() {
  const t = useT();
  const [list, setList] = useState<Account[]>([]);
  const [form, setForm] = useState({ exchange: "okx", label: "", key: "", secret: "", passphrase: "" });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => api<Account[]>("GET", "/accounts").then(setList, (e) => setError(errorText(e))), []);
  useEffect(() => void load(), [load]);
  // Poll while a sync or history download runs.
  const busyAny = list.some((a) => a.syncing || a.history_running);
  useEffect(() => {
    if (!busyAny) return;
    const id = setInterval(load, 3000);
    return () => clearInterval(id);
  }, [busyAny, load]);
  const set = (k: keyof typeof form) => (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => setForm({ ...form, [k]: e.target.value });
  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      await api("POST", "/accounts", { ...form, passphrase: form.exchange === "okx" ? form.passphrase : undefined });
      setForm({ exchange: form.exchange, label: "", key: "", secret: "", passphrase: "" });
      await load();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const remove = async (id: number) => {
    if (!confirm(t("confirmRemove"))) return;
    await api("DELETE", `/accounts/${id}`).catch((e) => setError(errorText(e)));
    await load();
  };
  return (
    <section>
      <h2>{t("accountsTitle")}</h2>
      <p className="muted">{t("accountsIntro")}</p>
      {list.length === 0 ? (
        <p className="muted">{t("noAccounts")}</p>
      ) : (
        <ul className="rows">
          {list.map((a) => (
            <AccountRow key={a.id} a={a} reload={load} remove={() => remove(a.id)} />
          ))}
        </ul>
      )}
      <form className="card grid" onSubmit={add} autoComplete="off">
        <label>
          {t("exchange")}
          <select value={form.exchange} onChange={set("exchange")}>
            <option value="okx">OKX</option>
            <option value="binance">Binance</option>
          </select>
        </label>
        <label>
          {t("label")}
          <input value={form.label} onChange={set("label")} maxLength={40} required />
        </label>
        <label>
          {t("apiKey")}
          <input value={form.key} onChange={set("key")} required spellCheck={false} />
        </label>
        <label>
          {t("apiSecret")}
          <input type="password" value={form.secret} onChange={set("secret")} required autoComplete="off" />
        </label>
        {form.exchange === "okx" && (
          <label>
            {t("passphrase")}
            <input type="password" value={form.passphrase} onChange={set("passphrase")} required autoComplete="off" />
          </label>
        )}
        {error && <p className="error wide">{error}</p>}
        <button disabled={busy}>{busy ? t("checking") : t("add")}</button>
      </form>
    </section>
  );
}

function AccountRow({ a, reload, remove }: { a: Account; reload: () => void; remove: () => void }) {
  const t = useT();
  const [msg, setMsg] = useState("");
  const [err, setErr] = useState("");
  const binance = a.account_kind === "binance_pm" || a.account_kind === "binance_um";
  const run = async (f: () => Promise<unknown>) => {
    setErr("");
    setMsg("");
    try {
      await f();
    } catch (e) {
      setErr(errorText(e));
    }
    reload();
  };
  const sync = () => run(() => api("POST", `/accounts/${a.id}/sync`));
  const history = () => {
    if (confirm(t("fullHistoryConfirm"))) run(() => api("POST", `/accounts/${a.id}/history-download`));
  };
  const upload = (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (!files?.length) return;
    const fd = new FormData();
    for (const f of Array.from(files)) fd.append("file", f, f.name);
    e.target.value = "";
    run(async () => {
      const r = await fetch(`/api/accounts/${a.id}/import`, { method: "POST", body: fd, credentials: "same-origin" });
      const body = await r.json();
      if (!r.ok) throw new Error(body.error ?? r.statusText);
      setMsg(t("imported", { f: body.new_fills, i: body.new_income }));
    });
  };
  const syncable = a.account_kind === "okx" || binance;
  return (
    <li className="account">
      <div className="account-main">
        <span>
          <strong>{a.label}</strong> · {t(`kind_${a.account_kind}`)}
          {a.ip_restricted === false && <span className="warn"> · {t("ipNotBound")}</span>}
          {a.ip_restricted === true && <span className="muted"> · {t("ipBound")}</span>}
        </span>
        <span className="muted small">
          {t("tradesCount", { n: a.trades })} · {t("lastSync")} {a.last_sync_at ? dateTime(a.last_sync_at) : t("never")}
        </span>
        {a.sync_error && (
          <span className="error small">
            {t("syncError")}: {a.sync_error}
          </span>
        )}
        {err && <span className="error small">{err}</span>}
        {msg && <span className="ok small">{msg}</span>}
      </div>
      <div className="account-actions">
        {syncable && (
          <button className="link" onClick={sync} disabled={a.syncing}>
            {a.syncing ? t("syncing") : t("syncNow")}
          </button>
        )}
        {binance && (
          <>
            <button className="link" onClick={history} disabled={a.history_running}>
              {a.history_running ? t("historyRunning") : t("fullHistory")}
            </button>
            <label className="link-file" title={t("importHint")}>
              {t("importFiles")}
              <input type="file" accept=".zip,.csv" multiple onChange={upload} hidden />
            </label>
          </>
        )}
        <button className="link danger" onClick={remove}>
          {t("remove")}
        </button>
      </div>
    </li>
  );
}

const RULE_KEYS = ["no_stop", "risk_cap", "open_risk", "add_loser", "long_hold", "crowded", "win_rush", "daily_limit", "loss_cap", "liquidation", "off_list"];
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

// Every offset in use around the world, in minutes east of UTC.
const TZ_OPTIONS = [-720, -660, -600, -570, -540, -480, -420, -360, -300, -240, -210, -180, -120, -60, 0, 60, 120, 180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 600, 630, 660, 720, 765, 780, 840];

function tzName(m: number): string {
  const sign = m < 0 ? "−" : "+";
  const a = Math.abs(m);
  return `UTC${sign}${Math.floor(a / 60)}${a % 60 ? `:${String(a % 60).padStart(2, "0")}` : ""}`;
}

const browserTz = tzOffset();

function Rules() {
  const t = useT();
  const [r, setR] = useState<RuleSettings | null>(null);
  const [watch, setWatch] = useState("");
  const [msg, setMsgText] = useState("");
  const [msgOk, setMsgOk] = useState(false);
  const setMsg = (m: string, ok = false) => {
    setMsgText(m);
    setMsgOk(ok);
  };
  const [report, setReport] = useState("");
  useEffect(() => {
    api<RuleSettings>("GET", "/settings/rules").then((v) => {
      setR(v);
      setWatch(v.watchlist.join(", "));
    }, (e) => setMsg(errorText(e)));
  }, []);
  if (!r) return msg ? <p className="error">{msg}</p> : null;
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
      const v = await api<RuleSettings>("PUT", "/settings/rules", { ...r, watchlist });
      setR(v);
      setMsg(t("saved"), true);
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  return (
    <section>
      <h2>{t("rulesTitle")}</h2>
      <p className="muted">{t("rulesIntro")}</p>
      <form className="card" onSubmit={save}>
        <div className="checks">
          {RULE_KEYS.map((k) => (
            <label key={k} className="check">
              <input type="checkbox" checked={!!r.enabled[k]} onChange={(e) => setR({ ...r, enabled: { ...r.enabled, [k]: e.target.checked } })} />
              {t(`r_${k}`)}
            </label>
          ))}
        </div>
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
        <h3>{t("monitorTitle")}</h3>
        <div className="grid">
          <label>
            {t("f_tz")}
            <select value={r.tz_offset_min} onChange={(e) => setR({ ...r, tz_offset_min: Number(e.target.value) })}>
              {TZ_OPTIONS.map((m) => (
                <option key={m} value={m}>
                  {tzName(m)}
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
          {browserTz !== r.tz_offset_min && (
            <button type="button" className="link" onClick={() => setR({ ...r, tz_offset_min: browserTz })}>
              {t("useBrowserTz", { tz: tzName(browserTz) })}
            </button>
          )}
        </div>
        <label className="check">
          <input type="checkbox" checked={r.push_orders} onChange={(e) => setR({ ...r, push_orders: e.target.checked })} />
          {t("f_push_orders")}
        </label>
        <div className="inline">
          <label className="check">
            <input type="checkbox" checked={r.daily_report} onChange={(e) => setR({ ...r, daily_report: e.target.checked })} />
            {t("f_daily_report")}
          </label>
          <input type="time" value={r.report_at} onChange={(e) => setR({ ...r, report_at: e.target.value })} disabled={!r.daily_report} />
          <button type="button" className="link" onClick={preview}>
            {t("previewReport")}
          </button>
          <button type="button" className="link" onClick={sendReport}>
            {t("sendReport")}
          </button>
        </div>
        {report && <pre className="report">{report}</pre>}
        {msg && <p className={msgOk ? "ok" : "error"}>{msg}</p>}
        <button>{t("save")}</button>
      </form>
    </section>
  );
}

function Channels() {
  const t = useT();
  const [list, setList] = useState<Channel[]>([]);
  const [kind, setKind] = useState<ChannelKind>("telegram");
  const [label, setLabel] = useState("");
  const [fields, setFields] = useState<Record<string, string>>({});
  const [msg, setMsg] = useState("");
  const load = useCallback(() => api<Channel[]>("GET", "/channels").then(setList, (e) => setMsg(errorText(e))), []);
  useEffect(() => void load(), [load]);
  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    setMsg("");
    try {
      const config: Record<string, string> = { kind };
      for (const f of CHANNEL_FIELDS[kind]) config[f] = (fields[f] ?? "").trim();
      await api("POST", "/channels", { label, config });
      setLabel("");
      setFields({});
      await load();
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  const test = async (id: number) => {
    setMsg("");
    try {
      await api("POST", `/channels/${id}/test`);
      setMsg(t("testSent"));
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  const remove = async (id: number) => {
    if (!confirm(t("confirmRemove"))) return;
    await api("DELETE", `/channels/${id}`).catch((e) => setMsg(errorText(e)));
    await load();
  };
  return (
    <section>
      <h2>{t("channelsTitle")}</h2>
      <p className="muted">{t("channelsIntro")}</p>
      {list.length === 0 ? (
        <p className="muted">{t("noChannels")}</p>
      ) : (
        <ul className="rows">
          {list.map((c) => (
            <li key={c.id}>
              <span>
                <strong>{c.label}</strong> · {t(`ch_${c.kind}`)}
              </span>
              <span>
                <button className="link" onClick={() => test(c.id)}>
                  {t("test")}
                </button>
                <button className="link danger" onClick={() => remove(c.id)}>
                  {t("remove")}
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {msg && <p className={msg === t("testSent") ? "ok" : "error"}>{msg}</p>}
      <form className="card grid" onSubmit={add} autoComplete="off">
        <label>
          {t("channelType")}
          <select value={kind} onChange={(e) => setKind(e.target.value as ChannelKind)}>
            {(Object.keys(CHANNEL_FIELDS) as ChannelKind[]).map((k) => (
              <option key={k} value={k}>
                {t(`ch_${k}`)}
              </option>
            ))}
          </select>
        </label>
        <label>
          {t("label")}
          <input value={label} onChange={(e) => setLabel(e.target.value)} maxLength={40} required />
        </label>
        {CHANNEL_FIELDS[kind].map((f) => (
          <label key={f}>
            {t(`fld_${f}`)}
            <input
              type={PLAIN_FIELDS.has(f) ? "text" : "password"}
              value={fields[f] ?? ""}
              onChange={(e) => setFields({ ...fields, [f]: e.target.value })}
              required
              autoComplete="off"
            />
          </label>
        ))}
        <button>{t("add")}</button>
      </form>
      <Devices />
    </section>
  );
}

function Devices() {
  const t = useT();
  const [list, setList] = useState<PushDevice[]>([]);
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => api<PushDevice[]>("GET", "/push").then(setList, () => {}), []);
  useEffect(() => void load(), [load]);
  const enable = async () => {
    setMsg("");
    setBusy(true);
    try {
      await enablePush();
      await load();
    } catch (e) {
      setMsg(e instanceof Error && e.message === "permission" ? t("pushDenied") : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const test = async (id: number) => {
    setMsg("");
    await api("POST", `/push/${id}/test`).then(() => setMsg(t("testSent")), (e) => setMsg(errorText(e)));
  };
  const remove = async (id: number) => {
    await api("DELETE", `/push/${id}`).catch((e) => setMsg(errorText(e)));
    await load();
  };
  return (
    <>
      <h2 className="section-gap">{t("devicesTitle")}</h2>
      <p className="muted">{t("devicesIntro")}</p>
      {list.length === 0 ? (
        <p className="muted">{t("noDevices")}</p>
      ) : (
        <ul className="rows">
          {list.map((d) => (
            <li key={d.id}>
              <span>
                <strong>{d.label || "—"}</strong> <span className="muted small">{dateTime(d.created_at)}</span>
              </span>
              <span>
                <button className="link" onClick={() => test(d.id)}>
                  {t("test")}
                </button>
                <button className="link danger" onClick={() => remove(d.id)}>
                  {t("remove")}
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {msg && <p className={msg === t("testSent") ? "ok" : "error"}>{msg}</p>}
      {pushSupported() ? (
        <button onClick={enable} disabled={busy}>
          {t("enableHere")}
        </button>
      ) : (
        <p className="muted">{t("pushUnsupported")}</p>
      )}
    </>
  );
}
