// The Backups card (Plugins page): when the last encrypted backup ran, how big it was, where it went, when the next
// one runs, a "Back up now" button, and the settings (daily switch and hour, age public keys, optional GitHub
// release). The server only ever receives public keys; the GitHub token is write-only (sealed on the server).
import { Fragment, useCallback, useEffect, useState, type ReactNode } from "react";
import { api, ApiError, errorText } from "./api";
import { dateTime } from "./format";
import { useT } from "./i18n";
import { BusyLabel, Skeleton, Spinner, useAction, useToast } from "@sealpilot/ui";
import { LoadError } from "./loading";
import "./backups.css";

export interface BackupStatus {
  last_ok_at: number | null;
  last_size: number | null;
  last_file: string | null;
  last_destinations: string[];
  last_attempt_at: number | null;
  last_error: string | null;
  last_error_at: number | null;
  alerted: boolean;
}

export interface BackupView {
  enabled: boolean;
  hour: number;
  recipients: string[];
  github: { repo: string; tag: string } | null;
  github_token_set: boolean;
  dir: string;
  next_run_at: number | null;
  running: boolean;
  status: BackupStatus;
}

/** 1536 → "1.5 KB". */
export function bytes(n: number | null | undefined): string {
  if (n === null || n === undefined) return "—";
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}

/** A sentence with `{cmd}` in it, the command set as code. */
function withCode(template: string, cmd: string): ReactNode {
  const parts = template.split("{cmd}");
  return parts.map((p, i) => (
    <Fragment key={i}>
      {p}
      {i < parts.length - 1 && <code>{cmd}</code>}
    </Fragment>
  ));
}

/** The failure reason the server sends with a 502, and the card's state after it. */
function failure(e: unknown): { reason: string; view: BackupView | null } {
  if (e instanceof ApiError && e.details && typeof e.details === "object") {
    const d = e.details as { reason?: string; view?: BackupView };
    return { reason: d.reason ?? e.message, view: d.view ?? null };
  }
  return { reason: errorText(e), view: null };
}

export function BackupsCard() {
  const t = useT();
  const toast = useToast();
  const [v, setV] = useState<BackupView | null>(null);
  const [err, setErr] = useState("");
  const [open, setOpen] = useState(false);
  const load = useCallback(
    () =>
      api<BackupView>("GET", "/backup").then(
        (r) => {
          setV(r);
          setErr("");
          if (r.recipients.length === 0) setOpen(true);
        },
        (e) => setErr(errorText(e)),
      ),
    [],
  );
  useEffect(() => {
    void load();
  }, [load]);
  // A scheduled run in progress: look again until it is done.
  useEffect(() => {
    if (!v?.running) return;
    const id = setTimeout(() => void load(), 3000);
    return () => clearTimeout(id);
  }, [v, load]);

  const now = useAction(
    async () => {
      try {
        const r = await api<BackupView>("POST", "/backup/run");
        setV(r);
        return r;
      } catch (e) {
        const f = failure(e);
        if (f.view) setV(f.view);
        throw e;
      }
    },
    {
      onOk: (r) => toast.ok(t("bkDone", { size: bytes(r.status.last_size) })),
      onError: (e) => toast.error(`${t("bkFailed")}: ${failure(e).reason}`),
    },
  );

  if (!v) {
    return (
      <section className="card bk" aria-busy={!err}>
        <h2>{t("bkTitle")}</h2>
        {err ? <LoadError error={err} onRetry={load} /> : <Skeleton height={86} />}
      </section>
    );
  }

  const st = v.status;
  const failing = !!st.last_error && (!st.last_ok_at || (st.last_error_at ?? 0) > st.last_ok_at);
  const running = now.busy || v.running;
  const state = running ? "running" : failing ? "failing" : v.enabled ? "on" : "off";
  const dests = st.last_destinations.length ? st.last_destinations : ["local", ...(v.github ? ["github"] : [])];
  const noKey = v.recipients.length === 0;

  return (
    <section className="card bk">
      <div className="bk-head">
        <div>
          <h2>{t("bkTitle")}</h2>
          <p className="muted small bk-intro">{t("bkIntro")}</p>
        </div>
        <span className={`chip bk-state bk-state-${state}`}>
          {state === "running" && <Spinner size={11} />}
          {t(`bkState${state[0].toUpperCase()}${state.slice(1)}`)}
        </span>
      </div>
      <dl className="bk-stats">
        <div>
          <dt>{t("bkLastOk")}</dt>
          <dd>{st.last_ok_at ? dateTime(st.last_ok_at) : t("bkNever")}</dd>
        </div>
        <div>
          <dt>{t("bkSize")}</dt>
          <dd>{bytes(st.last_size)}</dd>
        </div>
        <div>
          <dt>{t("bkDest")}</dt>
          <dd>{dests.map((d) => (d === "github" && v.github ? `GitHub · ${v.github.repo}` : t(`bkDest_${d}`))).join(" + ")}</dd>
        </div>
        <div>
          <dt>{t("bkNext")}</dt>
          <dd>{v.next_run_at ? dateTime(v.next_run_at) : t("bkNotScheduled")}</dd>
        </div>
      </dl>
      {failing && (
        <p className="bk-error small" role="alert">
          {t("bkLastError", { when: dateTime(st.last_error_at ?? st.last_attempt_at ?? Date.now()), e: st.last_error ?? "" })}
        </p>
      )}
      <div className="bk-actions">
        <button onClick={() => void now.run()} disabled={running || noKey} aria-busy={now.busy}>
          <BusyLabel state={now.state} busyText={t("bkNowBusy")}>
            {t("bkNow")}
          </BusyLabel>
        </button>
        {noKey && <span className="muted small">{t("bkNowNeedsKey")}</span>}
        <button className="link bk-toggle" onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? t("bkHideSettings") : t("bkSettings")}
        </button>
      </div>
      {open && <BackupSettings v={v} onSaved={setV} />}
    </section>
  );
}

function BackupSettings({ v, onSaved }: { v: BackupView; onSaved: (v: BackupView) => void }) {
  const t = useT();
  const toast = useToast();
  const [enabled, setEnabled] = useState(v.enabled);
  const [hour, setHour] = useState(v.hour);
  const [keys, setKeys] = useState(v.recipients.join("\n"));
  const [repo, setRepo] = useState(v.github?.repo ?? "");
  const [tag, setTag] = useState(v.github?.tag ?? "");
  const [token, setToken] = useState("");
  const [clearToken, setClearToken] = useState(false);
  const [err, setErr] = useState("");
  const save = useAction(
    () =>
      api<BackupView>("PUT", "/backup", {
        enabled,
        hour,
        recipients: keys
          .split(/\s*\n\s*/)
          .map((k) => k.trim())
          .filter(Boolean),
        github_repo: repo.trim() || null,
        github_tag: tag.trim() || null,
        github_token: token.trim() || null,
        clear_github_token: clearToken && !token.trim(),
      }),
    {
      onOk: (r) => {
        setErr("");
        setToken("");
        setClearToken(false);
        onSaved(r);
        toast.ok(t("bkSaved"));
      },
      onError: (e) => setErr(errorText(e)),
    },
  );
  const pad = (h: number) => `${String(h).padStart(2, "0")}:00`;
  return (
    <form
      className="bk-form"
      onSubmit={(e) => {
        e.preventDefault();
        void save.run();
      }}
    >
      <label className="toggle-row">
        <span>
          <strong>{t("bkDaily")}</strong>
          <small className="muted block">{t("bkDailyHelp")}</small>
        </span>
        <span className="bk-daily">
          <select aria-label={t("bkHour")} value={hour} onChange={(e) => setHour(Number(e.target.value))} disabled={!enabled}>
            {Array.from({ length: 24 }, (_, h) => (
              <option key={h} value={h}>
                {pad(h)}
              </option>
            ))}
          </select>
          <input type="checkbox" className="switch" aria-label={t("bkDaily")} checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
        </span>
      </label>

      <label>
        {t("bkKeys")}
        <textarea className="bk-keys" rows={3} spellCheck={false} autoComplete="off" placeholder={t("bkKeysPlaceholder")} value={keys} onChange={(e) => setKeys(e.target.value)} />
        <small className="muted">{t("bkKeysHelp")}</small>
      </label>
      <p className="small bk-how">{withCode(t("bkKeysHow"), "age-keygen -o key.txt")}</p>
      <p className="small bk-master" role="note">
        {t("bkMaster")}
      </p>

      <fieldset className="bk-fieldset">
        <legend>{t("bkLocal")}</legend>
        <code className="bk-path">{v.dir}</code>
        <small className="muted block">{t("bkLocalHelp")}</small>
        <small className="muted block">{withCode(t("bkPull"), `scripts/pull-backup.sh <ssh-host> ${v.dir}`)}</small>
      </fieldset>

      <fieldset className="bk-fieldset">
        <legend>{t("bkGithub")}</legend>
        <small className="muted block">{t("bkGithubHelp")}</small>
        <div className="bk-row">
          <label>
            {t("bkRepo")}
            <input value={repo} onChange={(e) => setRepo(e.target.value)} placeholder={t("bkRepoPlaceholder")} autoComplete="off" spellCheck={false} />
          </label>
          <label>
            {t("bkTag")}
            <input value={tag} onChange={(e) => setTag(e.target.value)} placeholder="sealpilot-backups" autoComplete="off" spellCheck={false} />
          </label>
        </div>
        <label>
          {t("bkToken")}
          <input
            type="password"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            placeholder={v.github_token_set && !clearToken ? "••••" : "github_pat_…"}
            autoComplete="new-password"
            spellCheck={false}
          />
          {v.github_token_set && !token && (
            <small className="muted">
              {clearToken ? t("bkTokenRemoving") : t("bkTokenSaved")}{" "}
              {!clearToken && (
                <button type="button" className="link bk-inline" onClick={() => setClearToken(true)}>
                  {t("bkTokenRemove")}
                </button>
              )}
            </small>
          )}
        </label>
      </fieldset>

      <p className="small muted">{withCode(t("bkRestoreHow"), "sealpilot restore --from <file> --identity key.txt")}</p>
      {err && <p className="error small">{err}</p>}
      <div>
        <button type="submit" disabled={save.busy} aria-busy={save.busy}>
          <BusyLabel state={save.state}>{t("bkSave")}</BusyLabel>
        </button>
      </div>
    </form>
  );
}
