// The Market tab (signed packages from the marketplace index), the install consent dialog, install from a file,
// marketplace and signing-key settings, package details (rollback), and process plugins (developer mode).
// The index is fetched only when the tab opens or the owner clicks "check for updates"; nothing else is sent.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError, errorText } from "./api";
import { dateTime } from "./format";
import { useLang, useT } from "./i18n";
import { permText } from "./Plugins";
import { BusyLabel, EmptyState, ErrorState, ProgressBar, Skeleton, useStaggerOnce, useToast } from "@sealpilot/ui";
import { MarketSkeleton } from "./loading";
import {
  confirmBody,
  consentKey,
  consentRows,
  consentState,
  filterMarket,
  formatSize,
  marketAction,
  shortHash,
  tickAll,
  topRisk,
  type Localized,
  type Market,
  type MarketItem,
  type Staged,
  type Trust,
} from "./pluginConsent";

const pick = (l: Localized | null | undefined, lang: string) => (l ? (l[lang] ?? l.en ?? Object.values(l)[0] ?? "") : "");

type T = ReturnType<typeof useT>;

/** The official marketplace's index cannot be fetched yet (its repository is private): a calm state, not an error. */
function isNotPublic(e: unknown): boolean {
  const d = e instanceof ApiError ? (e.details as { code?: string; details?: { reason?: string } } | undefined) : undefined;
  return d?.code === "fetch" && d.details?.reason === "not_public";
}

/** An install refusal in the owner's words. */
function refusalText(e: unknown, t: T): string {
  if (e instanceof ApiError && e.details && typeof e.details === "object") {
    const d = e.details as { refused?: string; code?: string; details?: { reason?: string } };
    if (d.refused) return `${t(`plgRefused_${d.refused}`)} ${e.message}`;
    if (d.code === "consent_required") return t("plgConsentMissing");
    if (d.code === "fetch" && d.details?.reason === "not_public") return t("plgMarketNotPublic");
  }
  return errorText(e);
}

export function TierChip({ tier }: { tier: Trust }) {
  const t = useT();
  return <span className={`chip plg-trust plg-trust-${tier}`}>{t(`plgTrust_${tier}`)}</span>;
}

/** Where an install is: 1 download and verify, 2 review permissions, 3 install. */
function InstallSteps({ at }: { at: 1 | 2 | 3 }) {
  const t = useT();
  const steps = ["instStepFetch", "instStepReview", "instStepInstall"] as const;
  return (
    <ol className="inst-steps">
      {steps.map((k, i) => {
        const n = i + 1;
        return (
          <li key={k} className={n < at ? "done" : n === at ? "on" : undefined} aria-current={n === at ? "step" : undefined}>
            <span className="n">{n < at ? "✓" : n}</span>
            {t(k)}
          </li>
        );
      })}
    </ol>
  );
}

/** Step 1 running: the package is being downloaded and its signature checked on the server. */
function StagingProgress() {
  const t = useT();
  return (
    <div className="inst-progress" role="status">
      <InstallSteps at={1} />
      <ProgressBar value={null} label={t("instFetching")} />
    </div>
  );
}

// ---- consent dialog -------------------------------------------------------------------------------------------

export function ConsentDialog({ staged, onDone, onCancel }: { staged: Staged; onDone: (id: string) => void; onCancel: () => void }) {
  const t = useT();
  const lang = useLang();
  const [ticked, setTicked] = useState<Set<string>>(new Set());
  const [enable, setEnable] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [at] = useState(() => Date.now());
  const rows = useMemo(() => consentRows(staged), [staged]);
  const st = consentState(staged, ticked, Date.now(), at);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    ref.current?.focus();
    const esc = (e: KeyboardEvent) => e.key === "Escape" && onCancel();
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [onCancel]);
  const name = pick(staged.name, lang) || staged.id;
  const toggle = (k: string, on: boolean) =>
    setTicked((s) => {
      const n = new Set(s);
      if (on) n.add(k);
      else n.delete(k);
      return n;
    });
  const install = async () => {
    setBusy(true);
    setErr("");
    try {
      await api("POST", "/kernel/install/confirm", confirmBody(staged, ticked, enable));
      onDone(staged.id);
    } catch (e) {
      setErr(refusalText(e, t));
    } finally {
      setBusy(false);
    }
  };
  const att = staged.attestation;
  return (
    <div className="plg-overlay" role="presentation" onClick={(e) => e.target === e.currentTarget && onCancel()}>
      <div className="plg-dialog" role="dialog" aria-modal="true" aria-labelledby="plg-consent-title" tabIndex={-1} ref={ref}>
        <header className="plg-dialog-head">
          <div>
            <h2 id="plg-consent-title">{staged.upgrade ? t("plgConsentUpgradeTitle", { name }) : t("plgConsentTitle", { name })}</h2>
            <p className="muted small">
              <code>{staged.id}</code> · {staged.upgrade ? t("plgFromTo", { from: staged.upgrade.from, to: staged.version }) : t("plgVersion", { v: staged.version })} · {formatSize(staged.size)}
            </p>
          </div>
          <TierChip tier={staged.trust} />
        </header>
        <dl className="plg-facts">
          <dt>{t("plgSignedBy")}</dt>
          <dd>
            {staged.signer.name} <code className="small">{staged.signer.key_id}</code>
          </dd>
          <dt>{t("plgAttestation")}</dt>
          <dd className={att.status === "verified" ? "ok" : att.status === "failed" ? "error" : "muted"}>
            {t(`plgAtt_${att.status}`)}
            {att.identity && <small className="block muted">{att.identity}</small>}
          </dd>
          <dt>SHA-256</dt>
          <dd>
            <code className="small" title={staged.sha256}>
              {shortHash(staged.sha256)}
            </code>
          </dd>
          {staged.repository && (
            <>
              <dt>{t("plgRepo")}</dt>
              <dd>
                <a href={staged.repository} target="_blank" rel="noreferrer noopener">
                  {staged.repository.replace(/^https:\/\//, "")}
                </a>
              </dd>
            </>
          )}
        </dl>
        <InstallSteps at={busy ? 3 : 2} />
        {staged.trust === "developer" && <p className="small plg-note-danger">{t("plgConsentDeveloper")}</p>}
        <h3>{staged.upgrade ? t("plgConsentChanges") : t("plgConsentPerms")}</h3>
        {staged.upgrade && <p className="small muted">{staged.consent_required.length ? t("plgConsentUpgradeWidened") : t("plgConsentUpgradeSame")}</p>}
        {rows.length === 0 ? (
          <p className="muted small">{t("plgNoPermissions")}</p>
        ) : (
          <ul className="plg-perms plg-consent">
            {rows.map((r) => {
              const k = consentKey(staged, r);
              return (
                <li key={`${r.change}-${r.permission}`} className={`plg-perm plg-risk-${r.risk}${r.change === "removed" ? " plg-removed" : ""}`}>
                  <label className={r.needsConsent ? "plg-consent-row" : "plg-consent-row plg-consent-info"}>
                    {r.needsConsent && <input type="checkbox" checked={ticked.has(k)} onChange={(e) => toggle(k, e.target.checked)} aria-label={t("plgConsentAllow", { p: r.permission })} />}
                    <span className="plg-perm-text">
                      {permText(r.permission, t)}
                      {r.change && r.change !== "unchanged" && <span className={`chip plg-change plg-change-${r.change}`}>{t(`plgChange_${r.change}`)}</span>}
                    </span>
                  </label>
                  <span className="plg-perm-meta">
                    <code>{r.previous ? `${r.previous} → ${r.permission}` : r.permission}</code>
                    <span className={`plg-risk-label plg-risk-${r.risk}`}>{t(`plgRisk_${r.risk}`)}</span>
                  </span>
                </li>
              );
            })}
          </ul>
        )}
        {staged.llm && <p className="small muted">{t("plgPurpose", { p: pick(staged.llm.purpose, lang) })}</p>}
        {staged.warnings.length > 0 && (
          <details className="small">
            <summary>{t("plgWarnings", { n: staged.warnings.length })}</summary>
            <ul className="plg-errors">
              {staged.warnings.map((w) => (
                <li key={w}>{w}</li>
              ))}
            </ul>
          </details>
        )}
        {staged.consent_required.length > 1 && (
          <button type="button" className="link plg-all" onClick={() => setTicked(tickAll(staged, st.missing.length > 0))}>
            {st.missing.length > 0 ? t("plgConsentAll") : t("plgConsentNone")}
          </button>
        )}
        {st.highRisk && st.missing.length > 0 && <p className="small warn">{t("plgConsentHigh")}</p>}
        <label className="check">
          <input type="checkbox" checked={enable} onChange={(e) => setEnable(e.target.checked)} />
          {staged.upgrade ? t("plgConsentKeepOn") : t("plgConsentEnable")}
        </label>
        {err && <p className="error small">{err}</p>}
        <footer className="plg-dialog-foot">
          <button type="button" className="secondary" onClick={onCancel}>
            {t("cancel")}
          </button>
          <button type="button" onClick={install} disabled={!st.canInstall || busy} aria-busy={busy}>
            <BusyLabel state={busy ? "busy" : "idle"} busyText={t("instInstalling")}>
              {staged.upgrade ? t("plgUpdateTo", { v: staged.version }) : t("plgInstall")}
            </BusyLabel>
          </button>
        </footer>
      </div>
    </div>
  );
}

/** Runs a staging request and shows the consent dialog for its answer. */
function useInstaller(onInstalled: (id: string) => void) {
  const t = useT();
  const toast = useToast();
  const [staged, setStaged] = useState<Staged | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [err, setErr] = useState("");
  const stage = async (key: string, run: () => Promise<Staged>) => {
    setBusy(key);
    setErr("");
    try {
      setStaged(await run());
    } catch (e) {
      setErr(refusalText(e, t));
    } finally {
      setBusy(null);
    }
  };
  const cancel = () => {
    if (staged) void api("DELETE", `/kernel/install/staged/${encodeURIComponent(staged.token)}`).catch(() => {});
    setStaged(null);
  };
  const dialog = staged && (
    <ConsentDialog
      staged={staged}
      onCancel={cancel}
      onDone={(id) => {
        setStaged(null);
        toast.ok(t("plgInstalledOk", { id }));
        onInstalled(id);
      }}
    />
  );
  const progress = busy !== null && !staged ? <StagingProgress /> : null;
  return { stage, busy, err, setErr, dialog, progress };
}

// ---- market tab -----------------------------------------------------------------------------------------------

export function MarketTab({ onInstalled }: { onInstalled: () => void }) {
  const t = useT();
  const lang = useLang();
  const [market, setMarket] = useState<Market | null>(null);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState("");
  const [notPublic, setNotPublic] = useState(false);
  const [q, setQ] = useState("");
  const [cat, setCat] = useState<string | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [done, setDone] = useState("");
  // `t` changes identity on every render; read it through a ref so the index is fetched once per open/click.
  const tRef = useRef(t);
  tRef.current = t;
  const toast = useToast();
  const check = useCallback(async () => {
    setLoading(true);
    setErr("");
    setNotPublic(false);
    try {
      setMarket(await api<Market>("GET", "/kernel/market"));
      return true;
    } catch (e) {
      setNotPublic(isNotPublic(e));
      setErr(refusalText(e, tRef.current));
      return false;
    } finally {
      setLoading(false);
    }
  }, []);
  const stagger = useStaggerOnce(!!market?.configured);
  useEffect(() => {
    void check();
  }, [check]);
  const inst = useInstaller((id) => {
    setDone(t("plgInstalledOk", { id }));
    onInstalled();
    void check();
  });
  const items = market?.configured ? filterMarket(market.plugins, q, cat, lang) : [];
  const selected = market?.configured ? market.plugins.find((m) => m.entry.id === open) : undefined;

  return (
    <div className="plg-market">
      {market && !market.configured ? (
        <div className="card plg-market-empty">
          <h2>{t("plgMarketEmptyTitle")}</h2>
          <p className="muted">{t("plgMarketEmptyBody")}</p>
          <IndexUrlForm onSaved={check} />
        </div>
      ) : (
        <>
          <div className="plg-market-bar">
            <input type="search" className="plg-search" placeholder={t("plgSearch")} value={q} onChange={(e) => setQ(e.target.value)} aria-label={t("plgSearch")} />
            <button
              type="button"
              className="secondary"
              onClick={() => void check().then((ok) => ok && toast.ok(t("tstMarketChecked")))}
              disabled={loading}
              aria-busy={loading}
            >
              <BusyLabel state={loading ? "busy" : "idle"} busyText={t("plgChecking")}>
                {t("plgCheckUpdates")}
              </BusyLabel>
            </button>
          </div>
          {market?.configured && market.categories.length > 0 && (
            <div className="plg-cats" role="group" aria-label={t("plgCategories")}>
              <button type="button" className={cat === null ? "chip on" : "chip"} aria-pressed={cat === null} onClick={() => setCat(null)}>
                {t("plgAll")}
              </button>
              {market.categories.map((c) => (
                <button type="button" key={c} className={cat === c ? "chip on" : "chip"} aria-pressed={cat === c} onClick={() => setCat(cat === c ? null : c)}>
                  {t(`plgCat_${c}`) === `plgCat_${c}` ? c : t(`plgCat_${c}`)}
                </button>
              ))}
            </div>
          )}
          {market?.configured && (
            <p className="small muted plg-market-meta">
              {t("plgIndexFrom", { url: market.index_url })} · {t("plgIndexSigned", { name: market.signer.name })} · {t("plgIndexAt", { at: dateTime(Date.parse(market.generated_at)) })}
            </p>
          )}
        </>
      )}
      {market?.configured && (market.installed_revoked.length > 0 || market.newly_revoked.length > 0) && (
        <div className="banner plg-revoked-banner" role="alert">
          <strong>{t("plgRevokedTitle")}</strong>
          <ul>
            {market.installed_revoked.map((r) => (
              <li key={r.id}>{t("plgRevokedLine", { id: r.id, v: r.version, reason: r.reason })}</li>
            ))}
          </ul>
        </div>
      )}
      {err && market && <p className="error">{err}</p>}
      {err && !market && notPublic && <EmptyState className="plg-market-notpublic" title={t("plgMarketNotPublicTitle")} body={t("plgMarketNotPublic")} compact />}
      {err && !market && !notPublic && <ErrorState title={t("ldErrMarket")} detail={err} onRetry={check} retryLabel={t("ldRetry")} />}
      {inst.err && <p className="error">{inst.err}</p>}
      {inst.progress}
      {done && (
        <p className="ok small" role="status">
          {done}
        </p>
      )}
      {loading && !market && <MarketSkeleton />}
      {market?.configured &&
        (items.length === 0 ? (
          <div className="empty">{q || cat ? t("plgNoMatch") : t("plgMarketNone")}</div>
        ) : (
          <ul className={`plg-grid ${stagger}`}>
            {items.map((m) => (
              <MarketCard key={m.entry.id} m={m} active={open === m.entry.id} onOpen={() => setOpen(open === m.entry.id ? null : m.entry.id)} busy={inst.busy === m.entry.id} onInstall={() => inst.stage(m.entry.id, () => api<Staged>("POST", "/kernel/install/market", { id: m.entry.id }))} />
            ))}
          </ul>
        ))}
      {selected && <MarketDetail m={selected} onClose={() => setOpen(null)} busy={inst.busy === selected.entry.id} onInstall={() => inst.stage(selected.entry.id, () => api<Staged>("POST", "/kernel/install/market", { id: selected.entry.id }))} />}
      <InstallFromFile onInstalled={() => {
        onInstalled();
        void check();
      }} />
      <SourcesCard onChanged={check} />
      {inst.dialog}
    </div>
  );
}

function ActionButton({ m, busy, onInstall }: { m: MarketItem; busy: boolean; onInstall: () => void }) {
  const t = useT();
  const a = marketAction(m);
  if (a === "revoked") return <span className="chip plg-state-failed">{t("plgRevoked")}</span>;
  if (a === "installed") return <span className="chip plg-state-active">{t("plgInstalledChip")}</span>;
  return (
    <button type="button" className={a === "update" ? "" : "secondary"} disabled={busy} aria-busy={busy} onClick={onInstall}>
      <BusyLabel state={busy ? "busy" : "idle"} busyText={t("plgVerifying")}>
        {a === "update" ? t("plgUpdateTo", { v: m.entry.version }) : t("plgInstall")}
      </BusyLabel>
    </button>
  );
}

function MarketCard({ m, active, onOpen, busy, onInstall }: { m: MarketItem; active: boolean; onOpen: () => void; busy: boolean; onInstall: () => void }) {
  const t = useT();
  const lang = useLang();
  const e = m.entry;
  const risk = topRisk(e.permissions);
  return (
    <li className={active ? "plg-card on" : "plg-card"}>
      <button className="plg-card-main" onClick={onOpen} aria-expanded={active} aria-label={t("plgDetailsOf", { name: pick(e.name, lang) })}>
        <span className="plg-card-top">
          <strong>{pick(e.name, lang)}</strong>
          <TierChip tier={m.tier} />
        </span>
        <span className="muted small">
          {t("plgVersion", { v: e.version })}
          {m.installed_version && m.update_available && ` · ${t("plgInstalledVersion", { v: m.installed_version })}`} · <code>{e.id}</code>
        </span>
        <span className="plg-card-desc">{pick(e.description, lang)}</span>
      </button>
      <div className="plg-card-foot">
        <span className="small muted plg-card-risk">
          {risk && <span className={`plg-risk-dot plg-risk-${risk}`} />}
          {risk ? t(`plgRisk_${risk}`) : t("plgNoPermissionsShort")} · {t("plgPermCount", { n: e.permissions.length })}
        </span>
        <ActionButton m={m} busy={busy} onInstall={onInstall} />
      </div>
    </li>
  );
}

function MarketDetail({ m, onClose, busy, onInstall }: { m: MarketItem; onClose: () => void; busy: boolean; onInstall: () => void }) {
  const t = useT();
  const lang = useLang();
  const e = m.entry;
  const perms = [...e.permissions].sort((a, b) => ({ high: 0, medium: 1, low: 2 })[a.risk] - ({ high: 0, medium: 1, low: 2 })[b.risk]);
  return (
    <section className="card plg-market-detail" aria-label={t("plgDetailsOf", { name: pick(e.name, lang) })}>
      <div className="row-between">
        <div>
          <h2>{pick(e.name, lang)}</h2>
          <p className="muted small">
            <code>{e.id}</code> · {t("plgVersion", { v: e.version })}
          </p>
        </div>
        <span className="inline">
          <TierChip tier={m.tier} />
          <button type="button" className="link" onClick={onClose}>
            {t("plgHide")}
          </button>
        </span>
      </div>
      <p>{pick(e.description, lang)}</p>
      {m.revoked && (
        <p className="error small" role="alert">
          {t("plgRevokedBecause", { reason: m.revoked.reason, at: dateTime(Date.parse(m.revoked.revoked_at)) })}
        </p>
      )}
      <div className="plg-detail">
        <div className="plg-col">
          <h3>{t("plgPermissions")}</h3>
          {perms.length === 0 ? (
            <p className="muted small">{t("plgNoPermissions")}</p>
          ) : (
            <ul className="plg-perms">
              {perms.map((x) => (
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
        </div>
        <div className="plg-col">
          <h3>{t("plgAbout")}</h3>
          <dl className="plg-facts">
            {e.repository && (
              <>
                <dt>{t("plgRepo")}</dt>
                <dd>
                  <a href={e.repository} target="_blank" rel="noreferrer noopener">
                    {e.repository.replace(/^https:\/\//, "")}
                  </a>
                </dd>
              </>
            )}
            {e.commit && (
              <>
                <dt>{t("plgCommit")}</dt>
                <dd>
                  {e.repository?.startsWith("https://github.com/") ? (
                    <a href={`${e.repository}/commit/${e.commit}`} target="_blank" rel="noreferrer noopener">
                      <code>{e.commit.slice(0, 12)}</code>
                    </a>
                  ) : (
                    <code>{e.commit.slice(0, 12)}</code>
                  )}
                </dd>
              </>
            )}
            <dt>{t("plgLicense")}</dt>
            <dd>{e.license ?? "—"}</dd>
            <dt>{t("plgPublished")}</dt>
            <dd>{dateTime(Date.parse(e.published_at))}</dd>
            <dt>{t("plgSize")}</dt>
            <dd>{formatSize(e.size)}</dd>
            {e.category && (
              <>
                <dt>{t("plgCategory")}</dt>
                <dd>{t(`plgCat_${e.category}`) === `plgCat_${e.category}` ? e.category : t(`plgCat_${e.category}`)}</dd>
              </>
            )}
            <dt>SHA-256</dt>
            <dd>
              <code className="small" title={e.sha256}>
                {shortHash(e.sha256)}
              </code>
            </dd>
            <dt>{t("plgAttestation")}</dt>
            <dd className="small">{e.attestation_url ? t("plgAttChecked") : t("plgAtt_none")}</dd>
          </dl>
          <div className="inline">
            <ActionButton m={m} busy={busy} onInstall={onInstall} />
          </div>
        </div>
      </div>
    </section>
  );
}

// ---- install from a file ----------------------------------------------------------------------------------------

function InstallFromFile({ onInstalled }: { onInstalled: () => void }) {
  const t = useT();
  const [pkg, setPkg] = useState<File | null>(null);
  const [sig, setSig] = useState<File | null>(null);
  const [done, setDone] = useState("");
  const inst = useInstaller((id) => {
    setDone(t("plgInstalledOk", { id }));
    setPkg(null);
    setSig(null);
    onInstalled();
  });
  const upload = () =>
    inst.stage("file", async () => {
      const fd = new FormData();
      fd.append("package", pkg!);
      fd.append("signature", sig!);
      const r = await fetch("/api/kernel/install/upload", { method: "POST", body: fd, credentials: "same-origin" });
      const body = await r.json().catch(() => ({}));
      if (!r.ok) throw new ApiError(r.status, body.error ?? r.statusText, body.details);
      return body as Staged;
    });
  return (
    <details className="card plg-file">
      <summary>
        <strong>{t("plgFromFile")}</strong>
      </summary>
      <p className="muted small">{t("plgFromFileIntro")}</p>
      <div className="plg-file-row">
        <label>
          {t("plgPackage")}
          <input type="file" accept=".spx" onChange={(e) => setPkg(e.target.files?.[0] ?? null)} />
        </label>
        <label>
          {t("plgSignature")}
          <input type="file" accept=".minisig" onChange={(e) => setSig(e.target.files?.[0] ?? null)} />
        </label>
      </div>
      <div className="inline">
        <button type="button" disabled={!pkg || !sig || inst.busy !== null} aria-busy={inst.busy !== null} onClick={upload}>
          <BusyLabel state={inst.busy ? "busy" : "idle"} busyText={t("plgVerifying")}>
            {t("plgVerifyInstall")}
          </BusyLabel>
        </button>
        {done && <span className="ok small">{done}</span>}
      </div>
      {inst.progress}
      {inst.err && <p className="error small">{inst.err}</p>}
      {inst.dialog}
    </details>
  );
}

// ---- marketplace settings and signing keys ----------------------------------------------------------------------

interface InstallSettings {
  index_url: string | null;
  trusted_keys: { name: string; key: string; key_id: string; added_at: string }[];
  official_keys: { name: string; key_id: string }[];
}

function IndexUrlForm({ initial = "", onSaved }: { initial?: string; onSaved: () => void }) {
  const t = useT();
  const [url, setUrl] = useState(initial);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  useEffect(() => setUrl(initial), [initial]);
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setErr("");
    setBusy(true);
    try {
      await api("PUT", "/kernel/install/index-url", { url });
      toast.ok(t("tstIndexSaved"));
      onSaved();
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="plg-index-form" onSubmit={save}>
      <label>
        {t("plgIndexUrl")}
        <input type="url" inputMode="url" placeholder="https://…/" value={url} onChange={(e) => setUrl(e.target.value)} />
        <small className="muted">{t("plgIndexUrlHelp")}</small>
      </label>
      <button disabled={busy} aria-busy={busy}>
        <BusyLabel state={busy ? "busy" : "idle"}>{t("save")}</BusyLabel>
      </button>
      {err && <p className="error small">{err}</p>}
    </form>
  );
}

function SourcesCard({ onChanged }: { onChanged: () => void }) {
  const t = useT();
  const [s, setS] = useState<InstallSettings | null>(null);
  const [name, setName] = useState("");
  const [key, setKey] = useState("");
  const [err, setErr] = useState("");
  const [adding, setAdding] = useState(false);
  const toast = useToast();
  const load = useCallback(() => api<InstallSettings>("GET", "/kernel/install/settings").then(setS, (e) => setErr(errorText(e))), []);
  useEffect(() => {
    void load();
  }, [load]);
  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    setErr("");
    setAdding(true);
    try {
      await api("POST", "/kernel/install/keys", { name, key });
      setName("");
      setKey("");
      toast.ok(t("tstKeyAdded"));
      await load();
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setAdding(false);
    }
  };
  const remove = async (id: string, n: string) => {
    if (!window.confirm(t("plgKeyRemoveConfirm", { name: n }))) return;
    try {
      await api("DELETE", `/kernel/install/keys/${encodeURIComponent(id)}`);
      toast.ok(t("tstKeyRemoved"));
      await load();
    } catch (x) {
      setErr(errorText(x));
    }
  };
  if (!s)
    return err ? (
      <p className="error small">{err}</p>
    ) : (
      <div className="card plg-sources" aria-busy="true">
        <Skeleton width={150} />
      </div>
    );
  return (
    <details className="card plg-sources">
      <summary>
        <strong>{t("plgSources")}</strong>
      </summary>
      <IndexUrlForm
        initial={s.index_url ?? ""}
        onSaved={() => {
          void load();
          onChanged();
        }}
      />
      <h3>{t("plgKeys")}</h3>
      <p className="muted small">{t("plgKeysIntro")}</p>
      <ul className="plg-keys">
        {s.official_keys.length === 0 ? (
          <li className="muted small">{t("plgNoOfficialKey")}</li>
        ) : (
          s.official_keys.map((k) => (
            <li key={k.key_id}>
              <span>
                {k.name} <code className="small">{k.key_id}</code>
              </span>
              <TierChip tier="reviewed" />
            </li>
          ))
        )}
        {s.trusted_keys.map((k) => (
          <li key={k.key_id}>
            <span>
              {k.name} <code className="small">{k.key_id}</code>
              <small className="muted block">{t("plgKeyAdded", { at: dateTime(Date.parse(k.added_at)) })}</small>
            </span>
            <span className="inline">
              <TierChip tier="developer" />
              <button type="button" className="link danger" onClick={() => void remove(k.key_id, k.name)}>
                {t("plgRemove")}
              </button>
            </span>
          </li>
        ))}
      </ul>
      <form className="plg-key-form" onSubmit={add}>
        <label>
          {t("plgKeyName")}
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} />
        </label>
        <label>
          {t("plgKeyText")}
          <textarea rows={2} value={key} onChange={(e) => setKey(e.target.value)} placeholder="RWQ…" spellCheck={false} />
        </label>
        <p className="small warn">{t("plgKeyWarn")}</p>
        <button disabled={!name.trim() || !key.trim() || adding} aria-busy={adding}>
          <BusyLabel state={adding ? "busy" : "idle"}>{t("plgKeyAdd")}</BusyLabel>
        </button>
      </form>
      {err && <p className="error small">{err}</p>}
    </details>
  );
}

// ---- package details in the installed list ------------------------------------------------------------------------

export interface PackageInfo {
  signer: string;
  signer_key_id: string;
  official_key: boolean;
  sha256: string;
  installed_at: string;
  attestation: { status: string; identity?: string };
  revoked: { reason: string; revoked_at: string } | null;
  previous: string | null;
}

interface RollbackPlan {
  from: string;
  to: string;
  revert: { version: number; reversible: boolean }[];
  irreversible: number[];
}

export function PackageCard({ id, info, onChanged }: { id: string; info: PackageInfo; onChanged: () => void }) {
  const t = useT();
  const toast = useToast();
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const rollback = async () => {
    const url = `/kernel/plugins/${encodeURIComponent(id)}/rollback`;
    setBusy(true);
    setErr("");
    try {
      // What going back does to the plugin's tables: the newer version's migrations are undone with their down
      // scripts; any without one stay, and the owner is told before anything happens.
      const plan = await api<RollbackPlan>("GET", url);
      const list = (vs: number[]) => vs.map((v) => String(v).padStart(4, "0")).join(", ");
      const v = { v: plan.to, from: plan.from };
      const text = plan.irreversible.length
        ? t("plgRollbackIrreversible", { ...v, list: list(plan.irreversible) })
        : plan.revert.length
          ? t("plgRollbackUndo", { ...v, list: list(plan.revert.map((m) => m.version)) })
          : t("plgRollbackConfirm", v);
      if (!window.confirm(text)) return;
      await api("POST", url, { keep_newer_tables: plan.irreversible.length > 0 });
      toast.ok(t("tstRolledBack", { v: plan.to }));
      onChanged();
    } catch (e) {
      setErr(refusalText(e, t));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="plg-block">
      <h3>{t("plgPackageInfo")}</h3>
      {info.revoked && (
        <p className="error small" role="alert">
          {t("plgRevokedBecause", { reason: info.revoked.reason, at: dateTime(Date.parse(info.revoked.revoked_at)) })}
        </p>
      )}
      <dl className="plg-facts">
        <dt>{t("plgSignedBy")}</dt>
        <dd>
          {info.signer} <code className="small">{info.signer_key_id}</code>
        </dd>
        <dt>{t("plgAttestation")}</dt>
        <dd className={info.attestation.status === "verified" ? "ok" : "muted"}>{t(`plgAtt_${info.attestation.status}`)}</dd>
        <dt>{t("plgInstalledAt")}</dt>
        <dd>{dateTime(Date.parse(info.installed_at))}</dd>
        <dt>SHA-256</dt>
        <dd>
          <code className="small" title={info.sha256}>
            {shortHash(info.sha256)}
          </code>
        </dd>
      </dl>
      {info.previous && (
        <div className="inline">
          <button type="button" className="secondary" disabled={busy} aria-busy={busy} onClick={rollback}>
            <BusyLabel state={busy ? "busy" : "idle"}>{t("plgRollbackTo", { v: info.previous })}</BusyLabel>
          </button>
        </div>
      )}
      {err && <p className="error small">{err}</p>}
    </div>
  );
}

// ---- process plugins ----------------------------------------------------------------------------------------------

interface ProcessList {
  processes: { id: string; origin: "url" | "command"; command: string | null; webhook: string | null; token_set: boolean; token_issued_at: string | null; rpc_url: string }[];
  command_dir: string;
  dev_mode: boolean;
}

export function ProcessPlugins({ onChanged }: { onChanged: () => void }) {
  const t = useT();
  const [list, setList] = useState<ProcessList | null>(null);
  const [manifest, setManifest] = useState("");
  const [webhook, setWebhook] = useState("");
  const [shown, setShown] = useState<{ id: string; token: string; rpc_url?: string } | null>(null);
  const [err, setErr] = useState("");
  const [registering, setRegistering] = useState(false);
  const load = useCallback(() => api<ProcessList>("GET", "/kernel/process").then(setList, (e) => setErr(errorText(e))), []);
  useEffect(() => {
    void load();
  }, [load]);
  const register = async (e: React.FormEvent) => {
    e.preventDefault();
    setErr("");
    setRegistering(true);
    try {
      const r = await api<{ id: string; token: string; rpc_url: string }>("POST", "/kernel/process", { manifest, webhook: webhook || null });
      setShown(r);
      setManifest("");
      setWebhook("");
      await load();
      onChanged();
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setRegistering(false);
    }
  };
  const rotate = async (id: string) => {
    setErr("");
    try {
      const r = await api<{ token: string | null }>("POST", `/kernel/process/${encodeURIComponent(id)}/token`);
      if (r.token) setShown({ id, token: r.token });
      await load();
    } catch (x) {
      setErr(errorText(x));
    }
  };
  const revoke = async (id: string) => {
    if (!window.confirm(t("plgProcRevokeConfirm", { id }))) return;
    setErr("");
    try {
      await api("DELETE", `/kernel/process/${encodeURIComponent(id)}/token`);
      if (shown?.id === id) setShown(null);
      await load();
    } catch (x) {
      setErr(errorText(x));
    }
  };
  if (!list) return null;
  return (
    <div className="card plg-proc">
      <h2>{t("plgProc")}</h2>
      <p className="muted small">{t("plgProcIntro")}</p>
      <p className="muted small">{t("plgProcDir", { dir: list.command_dir })}</p>
      {list.processes.length > 0 && (
        <ul className="plg-keys">
          {list.processes.map((p) => (
            <li key={p.id}>
              <span>
                <code>{p.id}</code> <span className="chip">{p.origin === "command" ? t("plgProcCommand") : t("plgProcUrl")}</span>
                <small className="muted block">{p.command ?? p.webhook ?? t("plgProcNoWebhook")}</small>
                <small className={p.token_set ? "muted block" : "warn block"}>{p.token_set ? t("plgProcTokenSet") : t("plgProcNoToken")}</small>
              </span>
              <span className="inline">
                <button type="button" className="secondary" onClick={() => void rotate(p.id)}>
                  {p.origin === "command" ? t("plgProcRestart") : t("plgHookRotate")}
                </button>
                {p.token_set && (
                  <button type="button" className="link danger" onClick={() => void revoke(p.id)}>
                    {t("plgProcRevoke")}
                  </button>
                )}
              </span>
            </li>
          ))}
        </ul>
      )}
      {shown && (
        <div className="plg-token" role="status">
          <code>{shown.token}</code>
          <p className="small warn">{t("plgProcShown", { id: shown.id })}</p>
          {shown.rpc_url && (
            <p className="small">
              {t("plgProcRpc")} <code>{shown.rpc_url}</code>
            </p>
          )}
        </div>
      )}
      <form className="plg-proc-form" onSubmit={register}>
        <label>
          {t("plgProcManifest")}
          <textarea rows={6} value={manifest} onChange={(e) => setManifest(e.target.value)} spellCheck={false} placeholder={'id = "acme.pystats"\nkind = "process"\n…'} />
        </label>
        <label>
          {t("plgProcWebhook")}
          <input value={webhook} onChange={(e) => setWebhook(e.target.value)} placeholder="http://127.0.0.1:8765/" />
          <small className="muted">{t("plgProcWebhookHelp")}</small>
        </label>
        <button disabled={!manifest.trim() || registering} aria-busy={registering}>
          <BusyLabel state={registering ? "busy" : "idle"}>{t("plgProcRegister")}</BusyLabel>
        </button>
      </form>
      {err && <p className="error small">{err}</p>}
    </div>
  );
}
