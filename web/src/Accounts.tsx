// Exchange accounts: the list with sync controls, and the form that adds a read-only key.
import { useCallback, useEffect, useState } from "react";
import { BusyLabel, useToast } from "@sealpilot/ui";
import { AccountsSkeleton } from "./loading";
import { HistoryProgress } from "./HistoryProgress";
import { api, errorText, type Account } from "./api";
import { dateTime } from "./format";
import { useT } from "./i18n";

const EXCHANGES = [
  ["okx", "OKX"],
  ["binance", "Binance"],
  ["bybit", "Bybit"],
  ["gate", "Gate"],
  ["hyperliquid", "Hyperliquid"],
] as const;

const LOGO: Record<string, string> = {
  okx: "/exchanges/okx.svg",
  binance: "/exchanges/binance.svg",
  bybit: "/exchanges/bybit.png",
  gate: "/exchanges/gate.png",
  hyperliquid: "/exchanges/hyperliquid.png",
};

// Inner margin around each mark, as a share of the tile (Bybit's icon brings its own tile).
const PAD: Record<string, number> = { okx: 0.2, binance: 0.18, bybit: 0, gate: 0.1, hyperliquid: 0.14 };

/** The exchange's logo on a small tile; a letter for an exchange without one. */
export function ExLogo({ ex, size = 34 }: { ex: string; size?: number }) {
  const src = LOGO[ex];
  return (
    <span className="ex-logo" data-ex={ex} style={{ width: size, height: size, padding: Math.round(size * (PAD[ex] ?? 0)) }}>
      {src ? <img src={src} alt="" /> : ex.slice(0, 1).toUpperCase()}
    </span>
  );
}

export function Accounts() {
  const t = useT();
  const [list, setList] = useState<Account[]>([]);
  const [form, setForm] = useState({ exchange: "okx", label: "", key: "", secret: "", passphrase: "" });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const toast = useToast();
  const load = useCallback(() => api<Account[]>("GET", "/accounts").then(setList, (e) => setError(errorText(e))).finally(() => setLoaded(true)), []);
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
      const hl = form.exchange === "hyperliquid";
      await api("POST", "/accounts", {
        ...form,
        secret: hl ? "" : form.secret,
        passphrase: form.exchange === "okx" ? form.passphrase : undefined,
      });
      setForm({ exchange: form.exchange, label: "", key: "", secret: "", passphrase: "" });
      toast.ok(t("tstAccountAdded"));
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
      {!loaded ? (
        <AccountsSkeleton />
      ) : list.length === 0 ? (
        <div className="empty">{t("noAccounts")}</div>
      ) : (
        <ul className="acct-grid">
          {list.map((a) => (
            <AccountRow key={a.id} a={a} reload={load} remove={() => remove(a.id)} />
          ))}
        </ul>
      )}
      <form className="card add-account" onSubmit={add} autoComplete="off">
        <h3>{t("addAccount")}</h3>
        <div className="ex-pick" role="radiogroup" aria-label={t("exchange")}>
          {EXCHANGES.map(([id, name]) => (
            <button key={id} type="button" role="radio" aria-checked={form.exchange === id} className={form.exchange === id ? "on" : ""}
              onClick={() => setForm({ ...form, exchange: id })}>
              <ExLogo ex={id} size={28} />
              {name}
            </button>
          ))}
        </div>
        <div className="grid">
        <label>
          {t("label")}
          <input value={form.label} onChange={set("label")} maxLength={40} required />
        </label>
        {form.exchange === "hyperliquid" ? (
          <label className="wide">
            {t("walletAddress")}
            <input value={form.key} onChange={set("key")} required spellCheck={false} placeholder="0x…" pattern="^\s*0[xX][0-9a-fA-F]{40}\s*$" />
          </label>
        ) : (
          <>
            <label>
              {t("apiKey")}
              <input value={form.key} onChange={set("key")} required spellCheck={false} />
            </label>
            <label>
              {t("apiSecret")}
              <input type="password" value={form.secret} onChange={set("secret")} required autoComplete="off" />
            </label>
          </>
        )}
        {form.exchange === "okx" && (
          <label>
            {t("passphrase")}
            <input type="password" value={form.passphrase} onChange={set("passphrase")} required autoComplete="off" />
          </label>
        )}
        </div>
        <p className="muted small">{t(`keyHow_${form.exchange}`)}</p>
        {error && <p className="error">{error}</p>}
        <button disabled={busy} aria-busy={busy}>
          <BusyLabel state={busy ? "busy" : "idle"} busyText={t("checking")}>{t("add")}</BusyLabel>
        </button>
      </form>
    </section>
  );
}

function AccountRow({ a, reload, remove }: { a: Account; reload: () => void; remove: () => void }) {
  const t = useT();
  const [msg, setMsg] = useState("");
  const [err, setErr] = useState("");
  const binance = a.account_kind === "binance_pm" || a.account_kind === "binance_um";
  const toast = useToast();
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
  const sync = () => run(() => api("POST", `/accounts/${a.id}/sync`).then(() => toast.info(t("tstSyncStarted", { label: a.label }))));
  const history = () => {
    if (confirm(t("fullHistoryConfirm"))) run(() => api("POST", `/accounts/${a.id}/history-download`).then(() => toast.info(t("tstHistoryStarted", { label: a.label }))));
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
  const syncable = binance || ["okx", "bybit", "gate", "hyperliquid"].includes(a.account_kind);
  const status = a.syncing ? "syncing" : a.sync_error ? "failed" : a.last_sync_at ? "ok" : "never";
  return (
    <li className="acct-card">
      <div className="acct-head">
        <ExLogo ex={a.exchange} />
        <div className="acct-title">
          <strong>{a.label}</strong>
          <span className="muted small">{t(`kind_${a.account_kind}`)}</span>
        </div>
        {(status === "syncing" || status === "failed") && <span className={`pill pill-${status}`}>{status === "syncing" ? t("syncing") : t("syncError")}</span>}
      </div>
      <div className="acct-stats">
        <span>
          <b>{a.trades}</b> {t("tradesCount", { n: "" }).trim()}
        </span>
        <span>
          · {t("lastSync")} {a.last_sync_at ? dateTime(a.last_sync_at) : t("never")}
        </span>
        {a.ip_restricted === false && <span className="pill pill-warn">{t("ipNotBound")}</span>}
        {a.ip_restricted === true && <span className="pill pill-muted">{t("ipBound")}</span>}
      </div>
      {a.sync_error && <p className="error small">{a.sync_error}</p>}
      {err && <p className="error small">{err}</p>}
      {msg && <p className="ok small">{msg}</p>}
      {a.history_running && <HistoryProgress account={a.id} />}
      <div className="acct-actions">
        {syncable && (
          <button className="secondary" onClick={sync} disabled={a.syncing} aria-busy={a.syncing}>
            <BusyLabel state={a.syncing ? "busy" : "idle"} busyText={t("syncing")}>{t("syncNow")}</BusyLabel>
          </button>
        )}
        {binance && (
          <>
            <button className="secondary" onClick={history} disabled={a.history_running}>
              {a.history_running ? t("historyRunning") : t("fullHistory")}
            </button>
            <label className="link-file secondary-like" title={t("importHint")}>
              {t("importFiles")}
              <input type="file" accept=".zip,.csv" multiple onChange={upload} hidden />
            </label>
          </>
        )}
        <span className="spacer" />
        <button className="link danger" onClick={remove}>
          {t("remove")}
        </button>
      </div>
    </li>
  );
}
