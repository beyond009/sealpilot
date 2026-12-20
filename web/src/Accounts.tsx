// Exchange accounts: the list with sync controls, and the form that adds a read-only key.
//
// What differs per exchange comes from the exchange.* plugins (slot accounts.exchange): the picker lists the
// plugins that are on (key "fields", named by their slot label), the key fields and the hint are theirs, and a card
// shows its exchange's extra buttons (key "actions": Binance's history download and file import).
import { useCallback, useEffect, useState } from "react";
import { BusyLabel, useToast } from "@sealpilot/ui";
import { AccountsSkeleton } from "./loading";
import { HistoryProgress } from "./HistoryProgress";
import { Slot, usePluginHost, useSlotList, type Contribution } from "@sealpilot/plugin-client/host";
import { api, ApiError, errorText, type Account } from "./api";
import { dateTime } from "./format";
import { useLang, useT } from "./i18n";
import { usePlugins } from "./plugins/host";
import { KeyGlyph, KeyProblems, UnsafeKeyBanners, keyState, problemTexts } from "./KeyCheck";

const SLOT = "accounts.exchange";
/** The exchange a plugin's contribution is for: exchange.okx → okx. */
const exOf = (c: Contribution) => c.pluginId.replace(/^exchange\./, "");

const LOGO: Record<string, string> = {
  okx: "/exchanges/okx.svg",
  binance: "/exchanges/binance.svg",
  bybit: "/exchanges/bybit.png",
  gate: "/exchanges/gate.png",
  hyperliquid: "/exchanges/hyperliquid.png",
  bitget: "/exchanges/bitget.png",
  deribit: "/exchanges/deribit.png",
  coinbase: "/exchanges/coinbase.png",
  kraken: "/exchanges/kraken.png",
  tastytrade: "/exchanges/tastytrade.png",
};

/** Venues still in beta: a badge next to their name in the picker and on their accounts. */
const BETA = new Set(["tastytrade"]);

export function BetaBadge({ ex }: { ex: string }) {
  const t = useT();
  return BETA.has(ex) ? <span className="beta-badge">{t("beta")}</span> : null;
}

// Inner margin around each mark, as a share of the tile (the Bybit, Bitget, Coinbase, Kraken and tastytrade icons bring
// their own tile).
const PAD: Record<string, number> = { okx: 0.2, binance: 0.18, bybit: 0, gate: 0.1, hyperliquid: 0.14, bitget: 0, deribit: 0.12, coinbase: 0, kraken: 0, tastytrade: 0 };

/** The exchange's logo on a small tile; a monogram (its first letter, on its own colour) for one without a logo. */
export function ExLogo({ ex, size = 34 }: { ex: string; size?: number }) {
  const src = LOGO[ex];
  if (!src)
    return (
      <span className="ex-logo ex-mono" data-ex={ex} style={{ width: size, height: size, fontSize: Math.round(size * 0.5) }}>
        {ex.slice(0, 1).toUpperCase()}
      </span>
    );
  return (
    <span className="ex-logo" data-ex={ex} style={{ width: size, height: size, padding: Math.round(size * (PAD[ex] ?? 0)) }}>
      <img src={src} alt="" />
    </span>
  );
}

/** `expected`: how many accounts the shell already knows of, for the skeleton's size. */
export function Accounts({ expected }: { expected?: number } = {}) {
  const t = useT();
  const lang = useLang();
  const [list, setList] = useState<Account[]>([]);
  const [form, setForm] = useState({ exchange: "okx", label: "", key: "", secret: "", passphrase: "", ws_key: "", ws_secret: "" });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [listLoaded, setListLoaded] = useState(false);
  const toast = useToast();
  const host = usePluginHost();
  const { loaded } = usePlugins();
  const exchanges = useSlotList(SLOT).filter((c) => c.key === "fields");
  const load = useCallback(() => api<Account[]>("GET", "/accounts").then(setList, (e) => setError(errorText(e))).finally(() => setListLoaded(true)), []);
  useEffect(() => void load(), [load]);
  const ready = listLoaded && loaded;
  // The picked exchange's plugin is off: pick the first one that is on (once every plugin has registered).
  useEffect(() => {
    if (loaded && exchanges.length && !exchanges.some((c) => exOf(c) === form.exchange)) setForm((f) => ({ ...f, exchange: exOf(exchanges[0]) }));
  }, [loaded, exchanges, form.exchange]);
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
      // Only the fields the exchange's plugin shows are sent (a wallet address has no secret).
      const shown = new FormData(e.currentTarget as HTMLFormElement);
      await api("POST", "/accounts", {
        ...form,
        secret: shown.has("secret") ? form.secret : "",
        passphrase: shown.has("passphrase") ? form.passphrase : undefined,
        ws_key: shown.has("ws_key") && form.ws_key.trim() ? form.ws_key : undefined,
        ws_secret: shown.has("ws_key") && form.ws_secret.trim() ? form.ws_secret : undefined,
      });
      setForm({ exchange: form.exchange, label: "", key: "", secret: "", passphrase: "", ws_key: "", ws_secret: "" });
      toast.ok(t("tstAccountAdded"));
      await load();
    } catch (err) {
      // A refused key: the reasons by code, in this language (older servers send only English details).
      if (err instanceof ApiError && err.issues?.length) {
        const m = t(form.exchange === "hyperliquid" ? "addAddrRefused" : "addKeyRefused");
        setError(t("addRefusedWhy", { m, list: problemTexts(lang, { problems: [], issues: err.issues }).join(t("kpJoin")) }));
      } else setError(errorText(err));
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
      <UnsafeKeyBanners accounts={list} />
      {/* The cards appear whole, with their exchange plugins' buttons, and only then the form under them: cards
          that grew (more accounts than the skeleton, late buttons) would push the form down while it is read. */}
      {!ready ? (
        <AccountsSkeleton n={Math.max(1, expected ?? 2)} />
      ) : list.length === 0 ? (
        <div className="empty">{t("noAccounts")}</div>
      ) : (
        <ul className="acct-grid">
          {list.map((a) => (
            <AccountRow key={a.id} a={a} reload={load} remove={() => remove(a.id)} />
          ))}
        </ul>
      )}
      {ready && (
      <form className="card add-account" onSubmit={add} autoComplete="off">
        <h3>{t("addAccount")}</h3>
        <div className="ex-pick" role="radiogroup" aria-label={t("exchange")}>
          {exchanges.map((c) => {
            const id = exOf(c);
            return (
              <button key={id} type="button" role="radio" aria-checked={form.exchange === id} className={form.exchange === id ? "on" : ""}
                onClick={() => setForm({ ...form, exchange: id })}>
                <ExLogo ex={id} size={28} />
                {host.slotLabel(c)}
                <BetaBadge ex={id} />
              </button>
            );
          })}
        </div>
        <div className="grid">
        <label>
          {t("label")}
          <input value={form.label} onChange={set("label")} maxLength={40} required />
        </label>
        <Slot name={SLOT} props={{ form, set }} filter={(c) => c.key === "fields" && exOf(c) === form.exchange} />
        </div>
        <Slot name={SLOT} filter={(c) => c.key === "hint" && exOf(c) === form.exchange} />
        {error && <p className="error">{error}</p>}
        <button disabled={busy} aria-busy={busy}>
          <BusyLabel state={busy ? "busy" : "idle"} busyText={t("checking")}>{t("add")}</BusyLabel>
        </button>
      </form>
      )}
    </section>
  );
}

function AccountRow({ a, reload, remove }: { a: Account; reload: () => void; remove: () => void }) {
  const t = useT();
  const [msg, setMsg] = useState("");
  const [err, setErr] = useState("");
  const [checking, setChecking] = useState(false);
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
  const recheck = async () => {
    setChecking(true);
    await run(async () => {
      const r = await api<{ outcome: { outcome: string; state?: string } }>("POST", `/accounts/${a.id}/key-check`);
      if (r.outcome.outcome === "checked" && r.outcome.state === "ok") setMsg(t("keyOkNow"));
    });
    setChecking(false);
  };
  const manual = a.account_kind === "manual";
  const key = manual ? "ok" : keyState(a);
  const kc = manual ? undefined : a.key_check;
  // The server marks the accounts that have no history to sync (imported ones, Binance spot).
  const syncable = !manual && !a.no_sync;
  const status = a.syncing ? "syncing" : a.sync_error ? "failed" : a.last_sync_at ? "ok" : "never";
  return (
    <li className={`acct-card acct-key-${key}`}>
      <div className="acct-head">
        <ExLogo ex={a.exchange} />
        <div className="acct-title">
          <strong>{a.label}</strong>
          <span className="muted small">
            {t(`kind_${a.account_kind}`)} <BetaBadge ex={a.exchange} />
          </span>
        </div>
        {key !== "ok" && (
          <span className="pill pill-failed key-pill">
            <KeyGlyph />
            {t(`keyState_${key}`)}
          </span>
        )}
        {(status === "syncing" || status === "failed") && <span className={`pill pill-${status}`}>{status === "syncing" ? t("syncing") : t("syncError")}</span>}
      </div>
      {key !== "ok" && (
        <div className={`key-note key-note-${key}`}>
          {key === "invalid" && <p>{t("keyInvalidText")}</p>}
          {kc && <KeyProblems check={kc} />}
        </div>
      )}
      <div className="acct-stats">
        <span>
          <b>{a.trades}</b> {t("tradesCount", { n: "" }).trim()}
        </span>
        {!manual && (
          <span>
            · {t("lastSync")} {a.last_sync_at ? dateTime(a.last_sync_at) : t("never")}
          </span>
        )}
        {a.ip_restricted === false && <span className="pill pill-warn">{t("ipNotBound")}</span>}
        {a.ip_restricted === true && <span className="pill pill-muted">{t("ipBound")}</span>}
      </div>
      {manual ? (
        <p className="muted small key-checked">{t("manualNote")}</p>
      ) : (
        <p className="muted small key-checked">{kc?.checked_at ? t("keyCheckedAt", { t: dateTime(kc.checked_at) }) : t("keyCheckedAdded")}</p>
      )}
      {kc?.error && kc.error_at && <p className="muted small">{t("keyNoAnswer", { e: t(`keyErr_${kc.error}`), t: dateTime(kc.error_at) })}</p>}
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
        {!manual && (
          <button className="secondary" onClick={recheck} disabled={checking} aria-busy={checking}>
            <BusyLabel state={checking ? "busy" : "idle"} busyText={t("keyRechecking")}>{t("keyRecheck")}</BusyLabel>
          </button>
        )}
        {/* An exchange's own buttons (history download, its file import) need its API: not on imported accounts. */}
        {!manual && <Slot name={SLOT} props={{ account: a, run, setMsg }} filter={(c) => c.key === "actions" && exOf(c) === a.exchange} />}
        <span className="spacer" />
        <button className="link danger" onClick={remove}>
          {t("remove")}
        </button>
      </div>
    </li>
  );
}
