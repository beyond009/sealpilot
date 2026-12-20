import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { BusyLabel, Skeleton } from "@sealpilot/ui";
import { ChannelsSkeleton } from "./loading";
import { api, errorText, type AlertRow, type Channel, type ChannelKind } from "./api";
import "./channels.css";
import { dateTime } from "./format";
import { useT } from "./i18n";
import { enablePush, pushSupported, type PushDevice } from "./push";
import { SelftestCard } from "./Ops";

type Choice = "device" | "telegram" | "email" | "wechat" | "discord";
const CHOICES: Choice[] = ["device", "telegram", "wechat", "email", "discord"];
const KIND_ICON: Record<ChannelKind, Choice> = {
  telegram: "telegram",
  discord: "discord",
  wecom: "wechat",
  serverchan: "wechat",
  pushplus: "wechat",
  resend: "email",
  email: "email",
};

type Flash = { key: string; text: string; ok: boolean } | null;

/** Where alerts go: what is set up, and a guided way to add more. */
export function Channels() {
  const t = useT();
  const [channels, setChannels] = useState<Channel[] | null>(null);
  const [devices, setDevices] = useState<PushDevice[]>([]);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [flash, setFlash] = useState<Flash>(null);
  const [fresh, setFresh] = useState<string | null>(null);
  const panel = useRef<HTMLDivElement>(null);
  const load = useCallback(async () => {
    const [c, d] = await Promise.all([api<Channel[]>("GET", "/channels").catch(() => []), api<PushDevice[]>("GET", "/push").catch(() => [])]);
    setChannels(c);
    setDevices(d);
    return { c, d };
  }, []);
  useEffect(() => {
    load();
  }, [load]);
  useEffect(() => {
    if (choice) panel.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }, [choice]);
  const run = async (key: string, f: () => Promise<unknown>, ok?: string) => {
    setFlash(null);
    try {
      await f();
      if (ok) setFlash({ key, text: ok, ok: true });
    } catch (e) {
      setFlash({ key, text: errorText(e), ok: false });
    }
    load();
  };
  const added = async () => {
    const before = new Set([...(channels ?? []).map((c) => `c${c.id}`), ...devices.map((d) => `d${d.id}`)]);
    setChoice(null);
    const { c, d } = await load();
    const key = [...c.map((x) => `c${x.id}`), ...d.map((x) => `d${x.id}`)].find((k) => !before.has(k)) ?? null;
    setFresh(key);
    if (key) setFlash({ key, text: t("chAdded"), ok: true });
  };
  const active = (channels ?? []).filter((c) => c.enabled).length + devices.length;
  const total = (channels?.length ?? 0) + devices.length;
  return (
    <section className="ch">
      <div className="ch-head">
        <div>
          <h2>{t("channelsTitle")}</h2>
          <p className="muted">{t("chSubtitle")}</p>
        </div>
        {channels === null && <Skeleton shape="block" width={250} height={34} className="ch-pill-skel" />}
        {channels !== null && total > 0 && (
          <span className={`ch-pill ${active ? "on" : "off"}`}>
            <span className="dot" aria-hidden />
            {active ? t("chActive", { n: active }) : t("chNone")}
          </span>
        )}
      </div>

      {channels !== null && total > 0 && (
        <>
          <h3 className="ch-label">{t("chConnected")}</h3>
          <ul className="ch-list">
            {channels.map((c) => {
              const key = `c${c.id}`;
              return (
                <Row
                  key={key}
                  icon={KIND_ICON[c.kind]}
                  title={c.label}
                  sub={t(`ch_${c.kind}`)}
                  fresh={fresh === key}
                  off={!c.enabled}
                  flash={flash?.key === key ? flash : null}
                  toggle={{ on: c.enabled, set: (on) => run(key, () => api("PATCH", `/channels/${c.id}`, { enabled: on })) }}
                  onTest={() => run(key, () => api("POST", `/channels/${c.id}/test`), t("testSent"))}
                  onRemove={() => run(key, () => api("DELETE", `/channels/${c.id}`))}
                />
              );
            })}
            {devices.map((d) => {
              const key = `d${d.id}`;
              return (
                <Row
                  key={key}
                  icon="device"
                  title={d.label || t("choice_device")}
                  sub={`${t("choice_device")} · ${t("deviceSince", { t: dateTime(d.created_at) })}`}
                  fresh={fresh === key}
                  flash={flash?.key === key ? flash : null}
                  onTest={() => run(key, () => api("POST", `/push/${d.id}/test`), t("testSent"))}
                  onRemove={() => run(key, () => api("DELETE", `/push/${d.id}`))}
                />
              );
            })}
          </ul>
        </>
      )}

      {channels === null && <ChannelsSkeleton />}

      {channels !== null && <SelftestCard />}

      {channels !== null && total === 0 && !choice && (
        <div className="ch-empty">
          <Icon kind="device" size={22} />
          <div>
            <strong>{t("chEmptyTitle")}</strong>
            <p className="muted">{t("chEmptyBody")}</p>
          </div>
        </div>
      )}

      <h3 className="ch-label">{total > 0 ? t("chAddMore") : t("chAddTitle")}</h3>
      <div className="ch-tiles" role="list">
        {CHOICES.map((c) => (
          <button key={c} role="listitem" className={`ch-tile ${choice === c ? "on" : ""}`} onClick={() => setChoice(choice === c ? null : c)} aria-expanded={choice === c}>
            <Icon kind={c} />
            <span className="ch-tile-text">
              <strong>{t(`choice_${c}`)}</strong>
              <span>{t(`choiceHint_${c}`)}</span>
            </span>
          </button>
        ))}
      </div>

      {choice && (
        <div className="ch-panel" ref={panel}>
          <div className="ch-panel-head">
            <Icon kind={choice} />
            <h3>{t("chAddX", { x: spaced(t(`choice_${choice}`)) })}</h3>
            <button className="ch-x" onClick={() => setChoice(null)} aria-label={t("chClose")}>
              ×
            </button>
          </div>
          <div className="ch-panel-body">
            {choice === "device" && <DeviceSetup onDone={added} />}
            {choice === "telegram" && <TelegramSetup onDone={added} />}
            {choice === "email" && <EmailSetup onDone={added} />}
            {choice === "wechat" && <WechatSetup onDone={added} />}
            {choice === "discord" && (
              <>
                <Steps>
                  <Step n={1} text={t("guide_discord_1")} />
                  <Step n={2} text={t("guide_discord_2")} />
                </Steps>
                <FieldsForm kind="discord" fields={[{ name: "webhook_url", secret: true, placeholder: "https://discord.com/api/webhooks/…" }]} onDone={added} />
              </>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

/** A space between Chinese text and a Latin name ("添加 Telegram"), none before Chinese ("添加邮件"). */
function spaced(x: string) {
  return /^[A-Za-z0-9]/.test(x) ? ` ${x}` : x;
}

function Row(p: {
  icon: Choice;
  title: string;
  sub: string;
  fresh: boolean;
  off?: boolean;
  flash: Flash;
  toggle?: { on: boolean; set: (on: boolean) => void };
  onTest: () => Promise<void> | void;
  onRemove: () => void;
}) {
  const t = useT();
  const [confirming, setConfirming] = useState(false);
  const [testing, setTesting] = useState(false);
  return (
    <li className={`ch-row ${p.fresh ? "fresh" : ""} ${p.off ? "off" : ""}`}>
      <Icon kind={p.icon} />
      <div className="ch-row-main">
        <strong>{p.title}</strong>
        {(p.sub !== p.title || p.off) && (
          <span className="muted small">{[p.sub !== p.title ? p.sub : null, p.off ? t("chPaused") : null].filter(Boolean).join(" · ")}</span>
        )}
        {p.flash && <span className={`small ${p.flash.ok ? "ok" : "error"}`}>{p.flash.text}</span>}
      </div>
      <div className="ch-row-actions">
        {confirming ? (
          <>
            <span className="small muted">{t("confirmRemove")}</span>
            <button className="ch-btn danger" onClick={() => { setConfirming(false); p.onRemove(); }}>
              {t("remove")}
            </button>
            <button className="ch-btn ghost" onClick={() => setConfirming(false)}>
              {t("cancel")}
            </button>
          </>
        ) : (
          <>
            <button
              className="ch-btn"
              disabled={testing || p.off}
              aria-busy={testing}
              onClick={async () => {
                setTesting(true);
                await p.onTest();
                setTesting(false);
              }}
            >
              <BusyLabel state={testing ? "busy" : "idle"} busyText={t("chTestingShort")}>
                {t("chSendTest")}
              </BusyLabel>
            </button>
            <button className="ch-btn ghost danger" onClick={() => setConfirming(true)}>
              {t("remove")}
            </button>
            {p.toggle && (
              <label className="ch-switch" title={p.toggle.on ? t("chOn") : t("chPaused")}>
                <input type="checkbox" role="switch" checked={p.toggle.on} onChange={(e) => p.toggle!.set(e.target.checked)} aria-label={p.title} />
                <span aria-hidden />
              </label>
            )}
          </>
        )}
      </div>
    </li>
  );
}

/** Simple line glyphs, one per kind of destination; colours come from the tile tint. */
function Icon({ kind, size = 20 }: { kind: Choice; size?: number }) {
  const paths: Record<Choice, ReactNode> = {
    device: (
      <>
        <path d="M6 8a6 6 0 1 1 12 0c0 7 3 8 3 8H3s3-1 3-8" />
        <path d="M10.3 20a1.9 1.9 0 0 0 3.4 0" />
      </>
    ),
    telegram: (
      <>
        <path d="M21 4 3 11l6 2.2L18 7l-7 7.6L17 20z" />
        <path d="m9 13.2.8 5.8 2.7-3.4" />
      </>
    ),
    email: (
      <>
        <rect x="3" y="5" width="18" height="14" rx="2" />
        <path d="m4 7 8 6 8-6" />
      </>
    ),
    wechat: (
      <>
        <path d="M15.5 9.5C15 6.4 12.2 4 8.8 4 5 4 2 6.7 2 10c0 1.9 1 3.5 2.5 4.6L4 17l2.6-1.4c.7.2 1.4.3 2.2.3" />
        <path d="M22 15c0-2.8-2.6-5-5.8-5s-5.7 2.2-5.7 5 2.5 5 5.7 5c.6 0 1.2-.1 1.8-.2L20.5 21l-.4-2c1.2-.9 1.9-2.3 1.9-4" />
      </>
    ),
    discord: (
      <>
        <path d="M8 6.5C9.3 6 10.6 5.8 12 5.8s2.7.2 4 .7c1.8 2.6 2.7 5.6 2.6 9-1.3 1-2.7 1.7-4.1 2.1l-.9-1.6M8 6.5c-1.8 2.6-2.7 5.6-2.6 9 1.3 1 2.7 1.7 4.1 2.1l.9-1.6" />
        <path d="M8.2 15.2c2.5 1.2 5.1 1.2 7.6 0" />
        <circle cx="9.5" cy="12" r=".9" />
        <circle cx="14.5" cy="12" r=".9" />
      </>
    ),
  };
  return (
    <span className={`ch-icon ${kind}`} aria-hidden>
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
        {paths[kind]}
      </svg>
    </span>
  );
}

function Steps({ children }: { children: ReactNode }) {
  return <ol className="ch-steps">{children}</ol>;
}

function Step({ n, text, done, children, links }: { n: number; text: ReactNode; done?: boolean; children?: ReactNode; links?: { href: string; text: string }[] }) {
  return (
    <li className={done ? "done" : ""}>
      <span className="ch-step-n" aria-hidden>
        {done ? "✓" : n}
      </span>
      <div className="ch-step-body">
        <div>{text}</div>
        {links && links.length > 0 && (
          <div className="ch-links">
            {links.map((l) => (
              <ExtLink key={l.href} href={l.href}>
                {l.text}
              </ExtLink>
            ))}
          </div>
        )}
        {children}
      </div>
    </li>
  );
}

function ExtLink({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a className="ch-ext" href={href} target="_blank" rel="noreferrer noopener">
      {children}
      <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden>
        <path d="M4.5 2.5h5v5M9.5 2.5 3 9" />
      </svg>
    </a>
  );
}

/** Save a channel: the server sends a test message first and stores it only if that worked. */
async function saveChannel(kind: ChannelKind, config: Record<string, string>, label: string) {
  const c: Record<string, string> = { kind };
  for (const [k, v] of Object.entries(config)) c[k] = v.trim();
  await api("POST", "/channels", { label: label.trim(), config: c });
}

type Field = { name: string; secret?: boolean; placeholder?: string; half?: boolean };

function useSave(onDone: () => void) {
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const save = async (f: () => Promise<void>) => {
    setBusy(true);
    setErr("");
    try {
      await f();
      onDone();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return { busy, err, save };
}

function Footer({ busy, disabled, note, label }: { busy: boolean; disabled?: boolean; note?: ReactNode; label?: string }) {
  const t = useT();
  return (
    <div className="ch-foot">
      <span className="muted small">{note ?? t("chTestFirst")}</span>
      <button className="ch-primary" disabled={busy || disabled} aria-busy={busy}>
        {busy && <span className="ch-spin" aria-hidden />}
        {busy ? t("chTesting") : (label ?? t("chSaveAndTest"))}
      </button>
    </div>
  );
}

function ErrorBox({ text, hint }: { text: string; hint?: string | null }) {
  return (
    <div className="ch-alert error" role="alert">
      <div>{text}</div>
      {hint && <div className="ch-alert-hint">{hint}</div>}
    </div>
  );
}

function FieldsForm({ kind, fields, initial, onDone }: { kind: ChannelKind; fields: Field[]; initial?: Record<string, string>; onDone: () => void }) {
  const t = useT();
  const [vals, setVals] = useState<Record<string, string>>(initial ?? {});
  const [label, setLabel] = useState("");
  const { busy, err, save } = useSave(onDone);
  useEffect(() => setVals((v) => ({ ...v, ...initial })), [initial]);
  return (
    <form
      className="ch-form"
      autoComplete="off"
      onSubmit={(e) => {
        e.preventDefault();
        save(() => saveChannel(kind, vals, label));
      }}
    >
      <div className="ch-fields">
        {fields.map((f) => (
          <label key={f.name} className={f.half ? "" : "full"}>
            <span>{t(`fld_${f.name}`)}</span>
            <input
              type={f.secret ? "password" : "text"}
              value={vals[f.name] ?? ""}
              placeholder={f.placeholder}
              onChange={(e) => setVals({ ...vals, [f.name]: e.target.value })}
              required
              autoComplete="off"
              spellCheck={false}
            />
          </label>
        ))}
        <label className={fields.every((f) => f.half) ? "" : "full"}>
          <span>{t("labelOptional")}</span>
          <input value={label} onChange={(e) => setLabel(e.target.value)} maxLength={40} placeholder={t(`ch_${kind}`)} />
        </label>
      </div>
      {err && <ErrorBox text={err} />}
      <Footer busy={busy} />
    </form>
  );
}

function DeviceSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const { busy, err, save } = useSave(onDone);
  if (!pushSupported()) return <div className="ch-alert">{t("pushUnsupported")}</div>;
  const insecure = !window.isSecureContext;
  return (
    <form
      className="ch-form"
      onSubmit={(e) => {
        e.preventDefault();
        save(async () => {
          const id = await enablePush();
          await api("POST", `/push/${id}/test`);
        });
      }}
    >
      <Steps>
        <Step n={1} text={t("guide_device_1")} />
        <Step n={2} text={t("guide_device_2")} />
      </Steps>
      {insecure && <div className="ch-alert warn">{t("pushNeedsHttps")}</div>}
      {err && <ErrorBox text={/permission/i.test(err) ? t("pushDenied") : err} />}
      <Footer busy={busy} disabled={insecure} label={t("enableHere")} note={t("chDeviceNote")} />
    </form>
  );
}

type TgChat = { id: string; name: string; kind: string };

function TelegramSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const [token, setToken] = useState("");
  const [bot, setBot] = useState<string | null>(null);
  const [chats, setChats] = useState<TgChat[] | null>(null);
  const [chat, setChat] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const lookup = async () => {
    setErr("");
    setBusy(true);
    try {
      const r = await api<{ bot: string; chats: TgChat[] }>("POST", "/channels/telegram-lookup", { bot_token: token.trim() });
      setBot(r.bot);
      setChats(r.chats);
      if (r.chats.length === 1) setChat(r.chats[0].id);
    } catch (e) {
      const m = errorText(e);
      // Telegram answers Unauthorized / Not Found for a wrong token.
      setErr(/Unauthorized|Not Found|bot token/i.test(m) ? t("tgBadToken") : m);
    } finally {
      setBusy(false);
    }
  };
  const { busy: saving, err: saveErr, save } = useSave(onDone);
  return (
    <form
      className="ch-form"
      autoComplete="off"
      onSubmit={(e) => {
        e.preventDefault();
        if (!bot) lookup();
        else if (chat) save(() => saveChannel("telegram", { bot_token: token, chat_id: chat }, ""));
      }}
    >
      <Steps>
        <Step n={1} done={bot !== null} text={t("guide_tg_1")} links={[{ href: "https://t.me/BotFather", text: "@BotFather" }]} />
        <Step n={2} done={bot !== null} text={t("guide_tg_2")}>
          <div className="ch-inline">
            <input
              type="password"
              value={token}
              onChange={(e) => {
                setToken(e.target.value);
                setBot(null);
                setChats(null);
                setChat("");
              }}
              placeholder="123456789:AA…"
              autoComplete="off"
              spellCheck={false}
            />
            <button type="button" className="ch-btn" onClick={lookup} disabled={busy || !token.trim()}>
              {busy && !bot ? <span className="ch-spin dark" aria-hidden /> : null}
              {bot ? t("tgTokenOk", { bot }) : t("next")}
            </button>
          </div>
        </Step>
        <Step
          n={3}
          done={!!chat}
          text={
            bot ? (
              <>
                {t("guide_tg_3")} <ExtLink href={`https://t.me/${bot}`}>@{bot}</ExtLink>
              </>
            ) : (
              <span className="muted">{t("guide_tg_3_wait")}</span>
            )
          }
        >
          {bot !== null && (
            <>
              <button type="button" className="ch-btn" onClick={lookup} disabled={busy}>
                {busy ? <span className="ch-spin dark" aria-hidden /> : null}
                {t("tgFindChats")}
              </button>
              {chats && chats.length === 0 && <p className="muted small">{t("tgNoChats")}</p>}
              {chats && chats.length > 0 && (
                <div className="ch-options">
                  {chats.map((c) => (
                    <label key={c.id} className={`ch-option ${chat === c.id ? "on" : ""}`}>
                      <input type="radio" name="tgchat" checked={chat === c.id} onChange={() => setChat(c.id)} />
                      <span>{c.name}</span>
                      <span className="muted small">{c.kind}</span>
                    </label>
                  ))}
                </div>
              )}
            </>
          )}
        </Step>
      </Steps>
      {(err || saveErr) && <ErrorBox text={err || saveErr} />}
      <Footer busy={saving} disabled={!chat} />
    </form>
  );
}

const SMTP_PRESETS: { name: string; host: string; port: string }[] = [
  { name: "Gmail", host: "smtp.gmail.com", port: "465" },
  { name: "Outlook", host: "smtp-mail.outlook.com", port: "587" },
  { name: "QQ", host: "smtp.qq.com", port: "465" },
  { name: "163", host: "smtp.163.com", port: "465" },
];

/** Pick one of a few ways, each with the facts that decide it. */
function WayPicker<W extends string>({ ways, value, onPick, recommended }: { ways: { id: W; title: string; facts: string[]; warn?: string | null }[]; value: W | null; onPick: (w: W) => void; recommended?: W }) {
  const t = useT();
  return (
    <div className="ch-ways" role="radiogroup">
      {ways.map((w) => (
        <button type="button" role="radio" aria-checked={value === w.id} key={w.id} className={`ch-way ${value === w.id ? "on" : ""}`} onClick={() => onPick(w.id)}>
          <span className="ch-way-title">
            <span className="ch-radio" aria-hidden />
            <strong>{w.title}</strong>
            {recommended === w.id && <span className="ch-tag">{t("wxRecommended")}</span>}
          </span>
          <ul>
            {w.facts.map((f) => (
              <li key={f}>{f}</li>
            ))}
          </ul>
          {w.warn && <span className="ch-way-warn">{w.warn}</span>}
        </button>
      ))}
    </div>
  );
}

function EmailSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const [way, setWay] = useState<"resend" | "smtp" | null>(null);
  const [preset, setPreset] = useState<Record<string, string> | undefined>(undefined);
  return (
    <>
      <WayPicker
        value={way}
        onPick={setWay}
        ways={[
          { id: "smtp", title: t("smtpOwn"), facts: [t("emailFact_smtp_1"), t("emailFact_smtp_2")] },
          { id: "resend", title: "Resend", facts: [t("emailFact_resend_1"), t("emailFact_resend_2")] },
        ]}
      />
      {way === "resend" && (
        <>
          <Steps>
            <Step n={1} text={t("guide_resend_1")} links={[{ href: "https://resend.com/domains", text: t("linkDomains") }]} />
            <Step n={2} text={t("guide_resend_2")} links={[{ href: "https://resend.com/api-keys", text: t("linkApiKeys") }]} />
            <Step n={3} text={t("guide_resend_3")} />
          </Steps>
          <FieldsForm
            kind="resend"
            fields={[{ name: "api_key", secret: true, placeholder: "re_…" }, { name: "from", placeholder: "alerts@example.com", half: true }, { name: "to", half: true }]}
            onDone={onDone}
          />
        </>
      )}
      {way === "smtp" && (
        <>
          <Steps>
            <Step n={1} text={t("guide_smtp_1")}>
              <div className="ch-chips">
                {SMTP_PRESETS.map((p) => (
                  <button
                    key={p.name}
                    type="button"
                    className={`ch-chip ${preset?.smtp_host === p.host ? "on" : ""}`}
                    onClick={() => setPreset({ smtp_host: p.host, smtp_port: p.port })}
                  >
                    {p.name}
                  </button>
                ))}
              </div>
            </Step>
            <Step n={2} text={t("guide_smtp_2")} />
          </Steps>
          <FieldsForm
            kind="email"
            initial={preset}
            fields={[
              { name: "smtp_host", half: true },
              { name: "smtp_port", placeholder: "465", half: true },
              { name: "username", half: true },
              { name: "password", secret: true, half: true },
              { name: "from", half: true },
              { name: "to", half: true },
            ]}
            onDone={onDone}
          />
        </>
      )}
    </>
  );
}

type WxWay = "pushplus" | "serverchan" | "wecom";
const WX_WAYS: WxWay[] = ["pushplus", "serverchan", "wecom"];

/** What a key for each WeChat service looks like, checked before anything is sent. */
function wxKeyProblem(way: WxWay, v: string): string | null {
  const x = v.trim();
  if (!x) return null;
  if (way === "pushplus") return /^[0-9a-f]{32}$/i.test(x) ? null : "wxBad_pushplus";
  if (way === "serverchan") {
    if (/^sctp/i.test(x)) return "wxBad_sctp";
    return /^SCT\w+$/.test(x) ? null : "wxBad_serverchan";
  }
  return /^https:\/\/qyapi\.weixin\.qq\.com\/cgi-bin\/webhook\/send\?key=[\w-]+$/.test(x) ? null : "wxBad_wecom";
}

/** A plain hint for the refusals people actually hit, shown under the service's own message. */
function wxErrorHint(way: WxWay, m: string): string | null {
  if (way === "pushplus" && /实名|verify|real/i.test(m)) return "wxHint_pp_verify";
  if (way === "pushplus" && /token/i.test(m)) return "wxBad_pushplus";
  if (way === "serverchan" && /(超过|上限|limit|quota|次数)/i.test(m)) return "wxHint_sc_quota";
  if (way === "serverchan" && /(sendkey|key)/i.test(m)) return "wxBad_serverchan";
  if (way === "wecom" && /(93000|invalid webhook|key)/i.test(m)) return "wxBad_wecom";
  return null;
}

/** The busiest day of the last 14, counting the daily report, so the free quotas can be judged. */
function useBusiestDay(): number | null {
  const [n, setN] = useState<number | null>(null);
  useEffect(() => {
    api<AlertRow[]>("GET", "/alerts").then(
      (rows) => {
        const since = Date.now() - 14 * 86_400_000;
        const days = new Map<string, number>();
        for (const r of rows) {
          if (r.ts < since) continue;
          const d = new Date(r.ts).toDateString();
          days.set(d, (days.get(d) ?? 0) + 1);
        }
        setN(Math.max(0, ...days.values()) + 1);
      },
      () => {},
    );
  }, []);
  return n;
}

const WX_FIELD: Record<WxWay, { name: string; placeholder?: string }> = {
  pushplus: { name: "token" },
  serverchan: { name: "send_key", placeholder: "SCT…" },
  wecom: { name: "webhook_url", placeholder: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=…" },
};

const WX_STEPS: Record<WxWay, { key: string; links?: { href: string; text: string }[] }[]> = {
  pushplus: [
    { key: "guide_pp_1", links: [{ href: "https://www.pushplus.plus/", text: "pushplus.plus" }] },
    { key: "guide_pp_2", links: [{ href: "https://www.pushplus.plus/doc/function/verify.html", text: "wxLink_verify" }] },
    { key: "guide_pp_3", links: [{ href: "https://www.pushplus.plus/push1.html", text: "wxLink_token" }] },
  ],
  serverchan: [
    { key: "guide_sc_1", links: [{ href: "https://sct.ftqq.com/", text: "sct.ftqq.com" }] },
    { key: "guide_sc_2", links: [{ href: "https://sct.ftqq.com/sendkey", text: "wxLink_sendkey" }, { href: "https://sct.ftqq.com/docs/getting-started/sendkey/", text: "wxLink_scdocs" }] },
    { key: "guide_sc_3" },
  ],
  wecom: [{ key: "guide_wecom_1" }, { key: "guide_wecom_2" }, { key: "guide_wecom_3" }],
};

function WechatSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const [way, setWay] = useState<WxWay | null>(null);
  const [key, setKey] = useState("");
  const [label, setLabel] = useState("");
  const busiest = useBusiestDay();
  const { busy, err, save } = useSave(onDone);
  const problem = way ? wxKeyProblem(way, key) : null;
  const hint = way && err ? wxErrorHint(way, err) : null;
  const quota: Record<WxWay, number> = { pushplus: 200, serverchan: 5, wecom: Infinity };
  return (
    <>
      <p className="muted ch-intro">{t("wechatIntro")}</p>
      <WayPicker
        value={way}
        recommended="pushplus"
        onPick={(w) => {
          setWay(w);
          setKey("");
        }}
        ways={WX_WAYS.map((w) => ({
          id: w,
          title: t(`wx_${w}`),
          facts: [t(`wxQuota_${w}`), t(`wxNeeds_${w}`), t(`wxWhere_${w}`)],
          warn: busiest !== null && busiest > quota[w] ? t("wxOverQuota", { n: busiest }) : null,
        }))}
      />
      {way && (
        <form
          className="ch-form"
          autoComplete="off"
          onSubmit={(e) => {
            e.preventDefault();
            if (!problem) save(() => saveChannel(way, { [WX_FIELD[way].name]: key }, label));
          }}
        >
          <Steps>
            {WX_STEPS[way].map((s, i) => (
              <Step key={s.key} n={i + 1} text={t(s.key)} links={s.links?.map((l) => ({ ...l, text: l.text.startsWith("wxLink") ? t(l.text) : l.text }))} />
            ))}
            <Step n={WX_STEPS[way].length + 1} text={t("chPasteBelow")}>
              <div className="ch-fields">
                <label className="full">
                  <span>{t(`fld_${WX_FIELD[way].name}`)}</span>
                  <input
                    type="password"
                    value={key}
                    onChange={(e) => setKey(e.target.value)}
                    placeholder={way === "pushplus" ? t("wxTokenPh") : WX_FIELD[way].placeholder}
                    required
                    autoComplete="off"
                    spellCheck={false}
                    aria-invalid={!!problem}
                  />
                  {problem && <span className="ch-field-warn">{t(problem)}</span>}
                </label>
                <label className="full">
                  <span>{t("labelOptional")}</span>
                  <input value={label} onChange={(e) => setLabel(e.target.value)} maxLength={40} placeholder={t(`ch_${way}`)} />
                </label>
              </div>
            </Step>
          </Steps>
          {err && <ErrorBox text={err} hint={hint ? t(hint) : null} />}
          <Footer busy={busy} disabled={!!problem || !key.trim()} note={t(`wxAfter_${way}`)} />
        </form>
      )}
    </>
  );
}
