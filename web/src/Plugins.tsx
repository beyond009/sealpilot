// The plugin manager: what is installed, what each plugin may do, its settings, incoming address, recent use of its
// permissions and what it adds to the app.
import { Fragment, useCallback, useEffect, useState } from "react";
import { usePluginHost, usePluginStatuses } from "@sealpilot/plugin-client/host";
import { api, ApiError, errorText } from "./api";
import { dateTime } from "./format";
import { useLang, useT } from "./i18n";
import { usePlugins } from "./plugins/host";
import { MarketTab, PackageCard, ProcessPlugins, type PackageInfo } from "./PluginMarket";
import "./plugins.css";
import { BusyLabel, Skeleton, Spinner, useAction, useStaggerOnce, useToast } from "@sealpilot/ui";
import { LoadError, PluginsSkeleton } from "./loading";
import { BackupsCard } from "./Backups";

type Risk = "low" | "medium" | "high";
type Localized = Record<string, string>;
type Trust = "official" | "reviewed" | "developer";

export interface SchemaProp {
  type?: string | string[];
  title?: string;
  description?: string;
  minimum?: number;
  maximum?: number;
  enum?: (string | number)[];
  default?: unknown;
  format?: string;
  writeOnly?: boolean;
  items?: { type?: string };
  /** Localized label and help: `{"zh": {"title": "…", "description": "…"}}`. */
  "x-i18n"?: Record<string, { title?: string; description?: string }>;
}
export interface Schema {
  title?: string;
  description?: string;
  properties?: Record<string, SchemaProp>;
  required?: string[];
}

export interface KPlugin {
  id: string;
  name: Localized;
  description: Localized;
  version: string;
  kind: "builtin" | "wasm" | "process";
  trust: Trust;
  default_on: boolean;
  status: { state: string; missing?: string[]; reason?: string };
  enabled: boolean;
  auto_disabled: boolean;
  failures: number;
  last_error: string | null;
  permissions: { permission: string; risk: Risk }[];
  events: { listen: string[]; emit: string[]; waterfall: string[]; answer: string[] };
  llm: { purpose: Localized } | null;
  config: Record<string, unknown> | null;
  secret_fields: string[];
  config_schema: Schema | null;
  hook: { path: string; token_set: boolean } | null;
  extensions: {
    effects: string[];
    live_effects: number;
    live_tasks: number;
    routes: number;
    hooks: number;
    handlers: number;
    services: { kind: string; name: string }[];
    ui: string[];
    rpc: string[];
    tables: string[];
  };
  client: { bundle: string; sandbox: boolean } | null;
  /** `builtin`, `package` (a signed .spx), `dev` (developer folder) or `process`. */
  source?: "builtin" | "package" | "dev" | "process";
  package?: PackageInfo | null;
}

interface PluginList {
  plugins: KPlugin[];
  dev_mode: boolean;
}

interface AuditEntry {
  ts: number;
  plugin: string;
  permission: string;
  ok: boolean;
}

const pick = (l: Localized, lang: string) => l[lang] ?? l.en ?? Object.values(l)[0] ?? "";

const SECRET_MASK = "••••";

/** A permission in plain words. */
export function permText(p: string, t: ReturnType<typeof useT>): string {
  const [kind, ...rest] = p.split(":");
  const obj = rest.join(":");
  if (kind === "read") {
    const m = /^trades\{accounts=\[(.*)\]\}$/.exec(obj);
    if (m) return t("perm_read_trades_some", { list: m[1].split(",").join(", ") });
    return t(`perm_read_${obj}`);
  }
  if (kind === "write") return t(`perm_write_${obj}`);
  if (kind === "net") return t("perm_net", { host: obj });
  if (kind === "route") return t(`perm_route_${obj}`);
  if (kind === "ui") return t("perm_ui", { slot: t(`slot_${obj.replace(/\./g, "_")}`) });
  if (p === "secrets:sign:exchange") return t("perm_secrets_sign_exchange");
  if (p === "secrets:llm") return t("perm_secrets_llm");
  if (p === "llm:use") return t("perm_llm_use");
  if (p === "notify:send") return t("perm_notify_send");
  return t("perm_other", { p });
}

function stateOf(p: KPlugin): "active" | "off" | "waiting" | "failed" | "starting" {
  if (!p.enabled) return p.auto_disabled ? "failed" : "off";
  switch (p.status.state) {
    case "active":
      return "active";
    case "waiting":
      return "waiting";
    case "failed":
      return "failed";
    default:
      return "starting";
  }
}

export function Plugins() {
  const t = useT();
  const { reload: reloadHost } = usePlugins();
  const [list, setList] = useState<PluginList | null>(null);
  const [err, setErr] = useState("");
  const [tab, setTab] = useState<"installed" | "market">("installed");
  const [open, setOpen] = useState<string | null>(null);

  const lang = useLang();
  const toast = useToast();
  const load = useCallback(() => api<PluginList>("GET", "/kernel/plugins").then((l) => {
    setList(l);
    setErr("");
  }, (e) => setErr(errorText(e))), []);
  useEffect(() => {
    void load();
  }, [load]);
  const stagger = useStaggerOnce(list !== null);

  const replace = (p: KPlugin) => setList((l) => (l ? { ...l, plugins: l.plugins.map((x) => (x.id === p.id ? p : x)) } : l));
  // Plugins being turned on or off right now: their switch waits, with a ring beside it.
  const [switching, setSwitching] = useState<ReadonlySet<string>>(new Set());
  const toggle = async (p: KPlugin, on: boolean) => {
    setErr("");
    setSwitching((s) => new Set(s).add(p.id));
    try {
      replace(await api<KPlugin>("POST", `/kernel/plugins/${encodeURIComponent(p.id)}/${on ? "enable" : "disable"}`));
      await reloadHost();
      toast.ok(t(on ? "tstPluginOn" : "tstPluginOff", { name: pick(p.name, lang) }));
    } catch (e) {
      setErr(errorText(e));
      toast.error(errorText(e));
    } finally {
      setSwitching((s) => {
        const n = new Set(s);
        n.delete(p.id);
        return n;
      });
    }
  };
  const setDev = async (on: boolean) => {
    setErr("");
    try {
      await api("PUT", "/kernel/dev-mode", { on });
      await load();
      await reloadHost();
      toast.ok(t(on ? "tstDevOn" : "tstDevOff"));
    } catch (e) {
      setErr(errorText(e));
      toast.error(errorText(e));
    }
  };

  return (
    <section className="plg">
      <header className="page-head">
        <h1>{t("plgTitle")}</h1>
        <p className="muted">{t("plgIntro")}</p>
      </header>
      <div className="seg plg-tabs" role="tablist">
        <button role="tab" aria-selected={tab === "installed"} className={tab === "installed" ? "on" : ""} onClick={() => setTab("installed")}>
          {t("plgTabInstalled")}
        </button>
        <button role="tab" aria-selected={tab === "market"} className={tab === "market" ? "on" : ""} onClick={() => setTab("market")}>
          {t("plgTabMarket")}
        </button>
      </div>
      {err && list && <p className="error">{err}</p>}
      {tab === "market" ? (
        <MarketTab
          onInstalled={() => {
            void load();
            void reloadHost();
          }}
        />
      ) : !list ? (
        err ? <LoadError error={err} onRetry={load} /> : <PluginsSkeleton />
      ) : list.plugins.length === 0 ? (
        <div className="empty">{t("plgNone")}</div>
      ) : (
        <ul className={`plg-list ${stagger}`}>
          {list.plugins.map((p) => (
            <PluginRow key={p.id} p={p} open={open === p.id} switching={switching.has(p.id)} onOpen={() => setOpen(open === p.id ? null : p.id)} onToggle={(on) => toggle(p, on)} onChanged={replace} onRemoved={load} />
          ))}
        </ul>
      )}
      {/* Encrypted backups: an app feature, configured here with the rest of the server's settings. */}
      {tab === "installed" && <BackupsCard />}
      {list && tab === "installed" && <DevMode on={list.dev_mode} onChange={setDev} />}
      {list && tab === "installed" && list.dev_mode && <ProcessPlugins onChanged={load} />}
    </section>
  );
}

function TrustChip({ trust }: { trust: Trust }) {
  const t = useT();
  return <span className={`chip plg-trust plg-trust-${trust}`}>{t(`plgTrust_${trust}`)}</span>;
}

function StateChip({ p }: { p: KPlugin }) {
  const t = useT();
  const s = stateOf(p);
  return <span className={`chip plg-state plg-state-${s}`}>{t(`plgState_${s}`)}</span>;
}

function PluginRow({
  p,
  open,
  switching,
  onOpen,
  onToggle,
  onChanged,
  onRemoved,
}: {
  p: KPlugin;
  open: boolean;
  switching: boolean;
  onOpen: () => void;
  onToggle: (on: boolean) => void;
  onChanged: (p: KPlugin) => void;
  onRemoved: () => void;
}) {
  const t = useT();
  const lang = useLang();
  const name = pick(p.name, lang);
  const top: Risk | null = p.permissions.some((x) => x.risk === "high") ? "high" : p.permissions.some((x) => x.risk === "medium") ? "medium" : p.permissions.length ? "low" : null;
  return (
    <li className={open ? "plg-item open" : "plg-item"}>
      <div className="plg-head">
        <button className="plg-name" onClick={onOpen} aria-expanded={open} aria-label={t("plgDetailsOf", { name })}>
          <strong>{name}</strong>
          <span className="muted small">
            {t("plgVersion", { v: p.version })} · <code>{p.id}</code>
          </span>
        </button>
        <span className="plg-chips">
          <TrustChip trust={p.trust} />
          {p.source === "process" && <span className="chip">{t("plgSourceProcess")}</span>}
          {p.package?.revoked ? <span className="chip plg-state-failed">{t("plgRevoked")}</span> : <StateChip p={p} />}
          {top && <span className={`plg-risk-dot plg-risk-${top}`} title={t(`plgRisk_${top}`)} />}
        </span>
        <span className="switch-wrap">
          {switching && <Spinner size={13} />}
          <input type="checkbox" className="switch" aria-label={t("plgToggle", { name })} aria-busy={switching} disabled={switching} checked={p.enabled} onChange={(e) => onToggle(e.target.checked)} />
        </span>
      </div>
      <p className="muted plg-desc">{pick(p.description, lang)}</p>
      {p.status.state === "waiting" && p.status.missing && <p className="small warn">{t("plgWaitingFor", { list: p.status.missing.join(", ") })}</p>}
      {p.auto_disabled && <p className="small error">{t("plgAutoOff")}</p>}
      {p.last_error && <p className="small error">{t("plgLastError", { e: p.last_error })}</p>}
      <button className="link plg-more" onClick={onOpen} aria-expanded={open}>
        {open ? t("plgHide") : t("plgDetails")}
      </button>
      {open && <PluginDetail p={p} onChanged={onChanged} onRemoved={onRemoved} />}
    </li>
  );
}

function PluginDetail({ p, onChanged, onRemoved }: { p: KPlugin; onChanged: (p: KPlugin) => void; onRemoved: () => void }) {
  const t = useT();
  const lang = useLang();
  return (
    <div className="plg-detail">
      <div className="plg-col">
        <h3>{t("plgPermissions")}</h3>
        {p.permissions.length === 0 ? (
          <p className="muted small">{t("plgNoPermissions")}</p>
        ) : (
          <ul className="plg-perms">
            {p.permissions.map((x) => (
              <li key={x.permission} className={`plg-perm plg-risk-${x.risk}`}>
                <span className="plg-perm-text">{permText(x.permission, t)}</span>
                <span className="plg-perm-meta">
                  <code>{x.permission}</code>
                  <span className={`plg-risk-label plg-risk-${x.risk}`}>{t(`plgRisk_${x.risk}`)}</span>
                </span>
              </li>
            ))}
          </ul>
        )}
        {p.llm && <p className="small muted">{t("plgPurpose", { p: pick(p.llm.purpose, lang) })}</p>}
        <Tree p={p} />
      </div>
      <div className="plg-col">
        <ConfigForm p={p} onSaved={onChanged} />
        {p.hook && <HookCard p={p} onChanged={onChanged} />}
        {p.package && <PackageCard id={p.id} info={p.package} onChanged={onRemoved} />}
        <Audit id={p.id} />
        {(p.trust !== "official" || p.source === "package") && <Uninstall p={p} onRemoved={onRemoved} />}
      </div>
    </div>
  );
}

/** What the plugin adds: routes, services, places in the app (and what is on screen now), events, tables. */
function Tree({ p }: { p: KPlugin }) {
  const t = useT();
  const host = usePluginHost();
  usePluginStatuses();
  const onScreen = host.slots.ofPlugin(p.id);
  const x = p.extensions;
  const rows: [string, string[]][] = [
    ["plgTreeRoutes", x.routes ? [`/api/p/${p.id}/`] : []],
    ["plgTreeHooks", x.hooks ? [`/hook/${p.id}/`] : []],
    ["plgTreeRpc", x.rpc],
    ["plgTreeServices", x.services.map((s) => `${s.kind}:${s.name}`)],
    ["plgTreeUi", x.ui.map((s) => `${s}${onScreen.some((c) => c.name === s) ? ` (${t("plgTreeOnScreen")}: ${onScreen.filter((c) => c.name === s).map((c) => c.key).join(", ")})` : ""}`)],
    ["plgTreeEvents", p.events.listen],
    ["plgTreeEmits", p.events.emit],
    ["plgTreeTables", x.tables],
    ["plgTreeEffects", x.effects],
  ];
  const shown = rows.filter(([, v]) => v.length > 0);
  return (
    <div className="plg-tree-wrap">
      <h3>{t("plgTree")}</h3>
      {!p.enabled && x.effects.length === 0 && <p className="muted small">{t("plgTreeNothing")}</p>}
      <ul className="plg-tree" aria-label={t("plgTree")}>
        <li>
          <code>{p.id}</code>
          <ul>
            {shown.map(([k, v]) => (
              <li key={k}>
                <span>{t(k)}</span>
                <ul>
                  {v.map((item, i) => (
                    <li key={`${item}-${i}`}>
                      <code>{item}</code>
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </li>
      </ul>
    </div>
  );
}

const isSecret = (key: string, prop: SchemaProp, secrets: string[]) => secrets.includes(key) || prop.writeOnly === true || prop.format === "password";
const typeOf = (prop: SchemaProp) => (Array.isArray(prop.type) ? prop.type.find((x) => x !== "null") : prop.type) ?? "string";

/** A settings form generated from the plugin's JSON Schema (top-level fields). */
export function ConfigForm({ p, onSaved }: { p: KPlugin; onSaved: (p: KPlugin) => void }) {
  const t = useT();
  const lang = useLang();
  const schema = p.config_schema;
  const props = schema?.properties ?? {};
  const initial = () => {
    const v: Record<string, unknown> = {};
    for (const [k, prop] of Object.entries(props)) v[k] = p.config && k in p.config ? p.config[k] : prop.default;
    return v;
  };
  const [value, setValue] = useState<Record<string, unknown>>(initial);
  const [errors, setErrors] = useState<string[]>([]);
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<"ok" | "error" | null>(null);
  const toast = useToast();
  useEffect(() => {
    if (!done) return;
    const id = setTimeout(() => setDone(null), 1600);
    return () => clearTimeout(id);
  }, [done]);
  if (!schema || Object.keys(props).length === 0)
    return (
      <div className="plg-block">
        <h3>{t("plgSettings")}</h3>
        <p className="muted small">{t("plgNoSettings")}</p>
      </div>
    );
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErrors([]);
    setMsg("");
    try {
      const body: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(value)) if (v !== undefined && v !== "") body[k] = v;
      onSaved(await api<KPlugin>("PUT", `/kernel/plugins/${encodeURIComponent(p.id)}/config`, body));
      setMsg(t("saved"));
      setDone("ok");
      toast.ok(t("tstSaved"));
    } catch (err) {
      if (err instanceof ApiError && Array.isArray(err.details)) setErrors(err.details as string[]);
      setMsg(errorText(err));
      setDone("error");
    } finally {
      setBusy(false);
    }
  };
  const set = (k: string, v: unknown) => setValue((o) => ({ ...o, [k]: v }));
  return (
    <form className="plg-block plg-form" onSubmit={save}>
      <h3>{t("plgSettings")}</h3>
      {Object.entries(props).map(([k, prop]) => {
        const loc = prop["x-i18n"]?.[lang] ?? prop["x-i18n"]?.en;
        const label = loc?.title ?? prop.title ?? k;
        const help = loc?.description ?? prop.description;
        const ty = typeOf(prop);
        const secret = isSecret(k, prop, p.secret_fields);
        const v = value[k];
        if (ty === "boolean")
          return (
            <label key={k} className="toggle-row">
              <span>
                {label}
                {help && <small className="muted block">{help}</small>}
              </span>
              <input type="checkbox" className="switch" checked={v === true} onChange={(e) => set(k, e.target.checked)} />
            </label>
          );
        return (
          <label key={k}>
            {label}
            {prop.enum ? (
              <select value={String(v ?? "")} onChange={(e) => set(k, typeof prop.enum![0] === "number" ? Number(e.target.value) : e.target.value)}>
                {prop.enum.map((o) => (
                  <option key={String(o)} value={String(o)}>
                    {String(o)}
                  </option>
                ))}
              </select>
            ) : ty === "integer" || ty === "number" ? (
              <input
                type="number"
                step={ty === "integer" ? 1 : "any"}
                min={prop.minimum}
                max={prop.maximum}
                value={v === undefined || v === null ? "" : String(v)}
                onChange={(e) => set(k, e.target.value === "" ? undefined : Number(e.target.value))}
              />
            ) : ty === "array" ? (
              <input value={Array.isArray(v) ? v.join(", ") : ""} onChange={(e) => set(k, e.target.value.split(/[,，]\s*/).map((s) => s.trim()).filter(Boolean))} />
            ) : secret ? (
              <input
                type="password"
                autoComplete="off"
                placeholder={v === SECRET_MASK ? SECRET_MASK : ""}
                value={v === SECRET_MASK ? "" : String(v ?? "")}
                onChange={(e) => set(k, e.target.value === "" && p.config?.[k] === SECRET_MASK ? SECRET_MASK : e.target.value)}
              />
            ) : (
              <input value={String(v ?? "")} onChange={(e) => set(k, e.target.value)} />
            )}
            {secret && v === SECRET_MASK && <small className="muted">{t("plgSecretSet")}</small>}
            {help && <small className="muted">{help}</small>}
          </label>
        );
      })}
      {errors.length > 0 && (
        <ul className="error small plg-errors">
          {errors.map((e) => (
            <li key={e}>{e}</li>
          ))}
        </ul>
      )}
      <div className="inline">
        <button disabled={busy} aria-busy={busy}>
          <BusyLabel state={busy ? "busy" : (done ?? "idle")}>{t("plgSaveSettings")}</BusyLabel>
        </button>
        {msg && <span className={errors.length || msg !== t("saved") ? "error small" : "ok small"}>{msg}</span>}
      </div>
    </form>
  );
}

function HookCard({ p, onChanged }: { p: KPlugin; onChanged: (p: KPlugin) => void }) {
  const t = useT();
  const [token, setToken] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [err, setErr] = useState("");
  const hook = p.hook!;
  const url = `${window.location.origin}${hook.path}`;
  const toast = useToast();
  const rotate = useAction(
    async () => {
      setErr("");
      const r = await api<{ token: string }>("POST", `/kernel/plugins/${encodeURIComponent(p.id)}/hook-token`);
      setToken(r.token);
      setCopied(false);
      onChanged({ ...p, hook: { ...hook, token_set: true } });
    },
    { onOk: () => toast.ok(t("tstTokenNew")), onError: (e) => setErr(errorText(e)) },
  );
  const clear = useAction(
    async () => {
      setErr("");
      await api("DELETE", `/kernel/plugins/${encodeURIComponent(p.id)}/hook-token`);
      setToken(null);
      onChanged({ ...p, hook: { ...hook, token_set: false } });
    },
    { onOk: () => toast.ok(t("tstTokenCleared")), onError: (e) => setErr(errorText(e)) },
  );
  return (
    <div className="plg-block">
      <h3>{t("plgHook")}</h3>
      <p className="muted small">{t("plgHookIntro")}</p>
      <code className="plg-url">{url}</code>
      <p className="small">{hook.token_set ? t("plgHookTokenSet") : t("plgHookNoToken")}</p>
      {token && (
        <div className="plg-token" role="status">
          <code>{token}</code>
          <button
            type="button"
            className="secondary"
            onClick={() => {
              void navigator.clipboard?.writeText(token).then(() => setCopied(true), () => {});
            }}
          >
            {copied ? t("plgCopied") : t("plgCopy")}
          </button>
          <p className="small warn">{t("plgHookShown")}</p>
        </div>
      )}
      <div className="inline">
        <button type="button" className="secondary" onClick={() => void rotate.run()} disabled={rotate.busy} aria-busy={rotate.busy}>
          <BusyLabel state={rotate.state}>{t("plgHookRotate")}</BusyLabel>
        </button>
        {hook.token_set && (
          <button type="button" className="link danger" onClick={() => void clear.run()} disabled={clear.busy} aria-busy={clear.busy}>
            <BusyLabel state={clear.state}>{t("plgHookClear")}</BusyLabel>
          </button>
        )}
      </div>
      {err && <p className="error small">{err}</p>}
    </div>
  );
}

function Audit({ id }: { id: string }) {
  const t = useT();
  const [rows, setRows] = useState<AuditEntry[] | null>(null);
  useEffect(() => {
    api<{ entries: AuditEntry[] }>("GET", `/kernel/audit?plugin=${encodeURIComponent(id)}&days=7`).then((r) => setRows(r.entries), () => setRows([]));
  }, [id]);
  if (!rows)
    return (
      <div className="plg-block" aria-busy="true">
        <h3>{t("plgAudit")}</h3>
        <Skeleton width="80%" />
        <Skeleton width="55%" />
      </div>
    );
  const by = new Map<string, { ok: number; denied: number; last: number }>();
  for (const r of rows) {
    const x = by.get(r.permission) ?? { ok: 0, denied: 0, last: 0 };
    if (r.ok) x.ok++;
    else x.denied++;
    x.last = Math.max(x.last, r.ts);
    by.set(r.permission, x);
  }
  return (
    <div className="plg-block">
      <h3>{t("plgAudit")}</h3>
      {rows.length === 0 ? (
        <p className="muted small">{t("plgAuditNone")}</p>
      ) : (
        <table className="plg-audit">
          <thead>
            <tr>
              <th>{t("plgAuditWhat")}</th>
              <th className="r">{t("plgAuditOk")}</th>
              <th className="r">{t("plgAuditNo")}</th>
              <th>{t("plgAuditWhen")}</th>
            </tr>
          </thead>
          <tbody>
            {[...by.entries()].map(([perm, x]) => (
              <Fragment key={perm}>
                <tr>
                  <td>
                    <code>{perm}</code>
                  </td>
                  <td className="r">{x.ok}</td>
                  <td className={x.denied ? "r error" : "r"}>{x.denied}</td>
                  <td className="small muted nowrap">{dateTime(x.last)}</td>
                </tr>
              </Fragment>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

function Uninstall({ p, onRemoved }: { p: KPlugin; onRemoved: () => void }) {
  const t = useT();
  const lang = useLang();
  const [purge, setPurge] = useState(false);
  const [err, setErr] = useState("");
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const go = async () => {
    if (!window.confirm(t("plgUninstallConfirm", { name: pick(p.name, lang) }))) return;
    setBusy(true);
    try {
      await api("POST", `/kernel/plugins/${encodeURIComponent(p.id)}/uninstall`, { purge_data: purge });
      toast.ok(t("tstUninstalled", { name: pick(p.name, lang) }));
      onRemoved();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="plg-block inline">
      <label className="check">
        <input type="checkbox" checked={purge} onChange={(e) => setPurge(e.target.checked)} />
        {t("plgUninstallData")}
      </label>
      <button type="button" className="link danger" onClick={go} disabled={busy} aria-busy={busy}>
        <BusyLabel state={busy ? "busy" : "idle"}>{t("plgUninstall")}</BusyLabel>
      </button>
      {err && <p className="error small">{err}</p>}
    </div>
  );
}

function DevMode({ on, onChange }: { on: boolean; onChange: (on: boolean) => Promise<void> }) {
  const t = useT();
  const [dir, setDir] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    api<{ dir: string }>("GET", "/kernel/dev-mode").then((r) => setDir(r.dir), () => {});
  }, [on]);
  return (
    <div className={on ? "card plg-devcard on" : "card plg-devcard"}>
      <label className="toggle-row">
        <span>
          <strong>{t("plgDev")}</strong>
          <small className="muted block">{t("plgDevIntro")}</small>
          {dir && <small className="muted block">{t("plgDevDir", { dir })}</small>}
        </span>
        <span className="switch-wrap">
          {busy && <Spinner size={13} />}
          <input
            type="checkbox"
            className="switch"
            aria-label={t("plgDevToggle")}
            aria-busy={busy}
            disabled={busy}
            checked={on}
            onChange={(e) => {
              setBusy(true);
              void onChange(e.target.checked).finally(() => setBusy(false));
            }}
          />
        </span>
      </label>
    </div>
  );
}
