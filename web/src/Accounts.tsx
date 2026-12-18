// Exchange accounts: the list with sync controls, and the form that adds a read-only key.
import { useCallback, useEffect, useState } from "react";
import { api, errorText, type Account } from "./api";
import { dateTime } from "./format";
import { useT } from "./i18n";

export function Accounts() {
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
      const hl = form.exchange === "hyperliquid";
      await api("POST", "/accounts", {
        ...form,
        secret: hl ? "" : form.secret,
        passphrase: form.exchange === "okx" ? form.passphrase : undefined,
      });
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
            <option value="bybit">Bybit</option>
            <option value="gate">Gate</option>
            <option value="hyperliquid">Hyperliquid</option>
          </select>
        </label>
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
        <p className="muted small wide">{t(`keyHow_${form.exchange}`)}</p>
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
  const syncable = binance || ["okx", "bybit", "gate", "hyperliquid"].includes(a.account_kind);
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
