import { useCallback, useEffect, useState } from "react";
import { api, errorText, type AlertRow, type Channel, type ChannelKind } from "./api";
import { dateTime } from "./format";
import { useT } from "./i18n";
import { enablePush, pushSupported, type PushDevice } from "./push";

type Choice = "device" | "telegram" | "email" | "wechat" | "discord";
const CHOICES: Choice[] = ["device", "telegram", "email", "wechat", "discord"];

type Msg = { text: string; ok: boolean } | null;

/** Where alerts go: what is set up, and a guided way to add more. */
export function Channels() {
  const t = useT();
  const [channels, setChannels] = useState<Channel[]>([]);
  const [devices, setDevices] = useState<PushDevice[]>([]);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [msg, setMsg] = useState<Msg>(null);
  const load = useCallback(() => {
    api<Channel[]>("GET", "/channels").then(setChannels, () => {});
    api<PushDevice[]>("GET", "/push").then(setDevices, () => {});
  }, []);
  useEffect(load, [load]);
  const run = async (f: () => Promise<unknown>, ok?: string) => {
    setMsg(null);
    try {
      await f();
      if (ok) setMsg({ text: ok, ok: true });
    } catch (e) {
      setMsg({ text: errorText(e), ok: false });
    }
    load();
  };
  const added = () => {
    setChoice(null);
    setMsg({ text: t("chAdded"), ok: true });
    load();
  };
  const active = channels.filter((c) => c.enabled).length + devices.length;
  return (
    <section>
      <h2>{t("channelsTitle")}</h2>
      <p className={active ? "muted" : "warn"}>{active ? t("chActive", { n: active }) : t("chNone")}</p>

      {(channels.length > 0 || devices.length > 0) && (
        <ul className="rows">
          {channels.map((c) => (
            <li key={`c${c.id}`}>
              <label className="check">
                <input type="checkbox" checked={c.enabled} onChange={(e) => run(() => api("PATCH", `/channels/${c.id}`, { enabled: e.target.checked }))} />
                <span>
                  <strong>{c.label}</strong> <span className="muted small">{t(`ch_${c.kind}`)}</span>
                </span>
              </label>
              <span>
                <button className="link" onClick={() => run(() => api("POST", `/channels/${c.id}/test`), t("testSent"))}>
                  {t("test")}
                </button>
                <button className="link danger" onClick={() => confirm(t("confirmRemove")) && run(() => api("DELETE", `/channels/${c.id}`))}>
                  {t("remove")}
                </button>
              </span>
            </li>
          ))}
          {devices.map((d) => (
            <li key={`d${d.id}`}>
              <span>
                <strong>{d.label || t("choice_device")}</strong> <span className="muted small">{t("deviceSince", { t: dateTime(d.created_at) })}</span>
              </span>
              <span>
                <button className="link" onClick={() => run(() => api("POST", `/push/${d.id}/test`), t("testSent"))}>
                  {t("test")}
                </button>
                <button className="link danger" onClick={() => run(() => api("DELETE", `/push/${d.id}`))}>
                  {t("remove")}
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {msg && <p className={msg.ok ? "ok" : "error"}>{msg.text}</p>}

      <h3 className="section-gap">{t("chAddTitle")}</h3>
      <div className="choices">
        {CHOICES.map((c) => (
          <button key={c} className={`choice ${choice === c ? "on" : ""}`} onClick={() => setChoice(choice === c ? null : c)} aria-expanded={choice === c}>
            <strong>{t(`choice_${c}`)}</strong>
            <span className="muted small">{t(`choiceHint_${c}`)}</span>
          </button>
        ))}
      </div>
      {choice === "device" && <DeviceSetup onDone={added} />}
      {choice === "telegram" && <TelegramSetup onDone={added} />}
      {choice === "email" && <EmailSetup onDone={added} />}
      {choice === "wechat" && <WechatSetup onDone={added} />}
      {choice === "discord" && (
        <SimpleSetup kind="discord" steps={["guide_discord_1", "guide_discord_2"]} links={[]} fields={[{ name: "webhook_url", secret: true }]} onDone={added} />
      )}
    </section>
  );
}

/** Save a channel: the server sends a test message first and stores it only if that worked. */
async function saveChannel(kind: ChannelKind, config: Record<string, string>, label: string) {
  const c: Record<string, string> = { kind };
  for (const [k, v] of Object.entries(config)) c[k] = v.trim();
  await api("POST", "/channels", { label: label.trim(), config: c });
}

function Steps({ keys, links }: { keys: string[]; links: { href: string; text: string }[] }) {
  const t = useT();
  return (
    <ol className="steps">
      {keys.map((k) => (
        <li key={k}>{t(k)}</li>
      ))}
      {links.length > 0 && (
        <li className="links">
          {links.map((l) => (
            <a key={l.href} href={l.href} target="_blank" rel="noreferrer noopener">
              {l.text} ↗
            </a>
          ))}
        </li>
      )}
    </ol>
  );
}

type Field = { name: string; secret?: boolean; placeholder?: string };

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

function FieldsForm({ kind, fields, initial, onDone }: { kind: ChannelKind; fields: Field[]; initial?: Record<string, string>; onDone: () => void }) {
  const t = useT();
  const [vals, setVals] = useState<Record<string, string>>(initial ?? {});
  const [label, setLabel] = useState("");
  const { busy, err, save } = useSave(onDone);
  useEffect(() => setVals((v) => ({ ...v, ...initial })), [initial]);
  return (
    <form
      className="grid"
      autoComplete="off"
      onSubmit={(e) => {
        e.preventDefault();
        save(() => saveChannel(kind, vals, label));
      }}
    >
      {fields.map((f) => (
        <label key={f.name}>
          {t(`fld_${f.name}`)}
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
      <label>
        {t("labelOptional")}
        <input value={label} onChange={(e) => setLabel(e.target.value)} maxLength={40} placeholder={t(`ch_${kind}`)} />
      </label>
      {err && <p className="error wide">{err}</p>}
      <button className="wide" disabled={busy}>
        {busy ? t("chTesting") : t("chSaveAndTest")}
      </button>
    </form>
  );
}

function SimpleSetup({ kind, steps, links, fields, onDone }: { kind: ChannelKind; steps: string[]; links: { href: string; text: string }[]; fields: Field[]; onDone: () => void }) {
  return (
    <div className="card setup">
      <Steps keys={steps} links={links} />
      <FieldsForm kind={kind} fields={fields} onDone={onDone} />
    </div>
  );
}

function DeviceSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const { busy, err, save } = useSave(onDone);
  if (!pushSupported()) return <p className="card setup muted">{t("pushUnsupported")}</p>;
  const insecure = !window.isSecureContext;
  return (
    <div className="card setup">
      <Steps keys={["guide_device_1", "guide_device_2"]} links={[]} />
      {insecure && <p className="warn">{t("pushNeedsHttps")}</p>}
      {err && <p className="error">{err === "permission" || err.endsWith("permission") ? t("pushDenied") : err}</p>}
      <div>
        <button disabled={busy || insecure} onClick={() => save(async () => {
              const id = await enablePush();
              await api("POST", `/push/${id}/test`);
            })}>
          {t("enableHere")}
        </button>
      </div>
    </div>
  );
}

function TelegramSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const [token, setToken] = useState("");
  const [bot, setBot] = useState<string | null>(null);
  const [chats, setChats] = useState<{ id: string; name: string; kind: string }[] | null>(null);
  const [chat, setChat] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const lookup = async () => {
    setErr("");
    setBusy(true);
    try {
      const r = await api<{ bot: string; chats: { id: string; name: string; kind: string }[] }>("POST", "/channels/telegram-lookup", { bot_token: token.trim() });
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
    <div className="card setup">
      <ol className="steps">
        <li>
          {t("guide_tg_1")}{" "}
          <a href="https://t.me/BotFather" target="_blank" rel="noreferrer noopener">
            @BotFather ↗
          </a>
        </li>
        <li>
          {t("guide_tg_2")}
          <div className="inline">
            <input type="password" value={token} onChange={(e) => { setToken(e.target.value); setBot(null); setChats(null); }} placeholder="123456:ABC…" autoComplete="off" spellCheck={false} className="grow" />
            <button type="button" onClick={lookup} disabled={busy || !token.trim()}>
              {t("next")}
            </button>
          </div>
        </li>
        {bot !== null && (
          <li>
            {t("guide_tg_3")}{" "}
            <a href={`https://t.me/${bot}`} target="_blank" rel="noreferrer noopener">
              @{bot} ↗
            </a>
            <div className="inline">
              <button type="button" className="link" onClick={lookup} disabled={busy}>
                {t("tgFindChats")}
              </button>
            </div>
            {chats && chats.length === 0 && <p className="muted small">{t("tgNoChats")}</p>}
            {chats && chats.length > 0 && (
              <div className="radio-list">
                {chats.map((c) => (
                  <label key={c.id} className="check">
                    <input type="radio" name="tgchat" checked={chat === c.id} onChange={() => setChat(c.id)} />
                    {c.name} <span className="muted small">{c.kind}</span>
                  </label>
                ))}
              </div>
            )}
          </li>
        )}
      </ol>
      {(err || saveErr) && <p className="error">{err || saveErr}</p>}
      {chat && (
        <div>
          <button disabled={saving} onClick={() => save(() => saveChannel("telegram", { bot_token: token, chat_id: chat }, ""))}>
            {saving ? t("chTesting") : t("chSaveAndTest")}
          </button>
        </div>
      )}
    </div>
  );
}

const SMTP_PRESETS: { name: string; host: string; port: string }[] = [
  { name: "Gmail", host: "smtp.gmail.com", port: "465" },
  { name: "Outlook", host: "smtp-mail.outlook.com", port: "587" },
  { name: "QQ", host: "smtp.qq.com", port: "465" },
  { name: "163", host: "smtp.163.com", port: "465" },
];

function EmailSetup({ onDone }: { onDone: () => void }) {
  const t = useT();
  const [way, setWay] = useState<"resend" | "smtp" | null>(null);
  const [preset, setPreset] = useState<Record<string, string> | undefined>(undefined);
  return (
    <div className="card setup">
      <div className="seg" role="group">
        <button className={way === "resend" ? "on" : ""} onClick={() => setWay("resend")}>
          Resend
        </button>
        <button className={way === "smtp" ? "on" : ""} onClick={() => setWay("smtp")}>
          {t("smtpOwn")}
        </button>
      </div>
      {way === null && <p className="muted small">{t("emailPick")}</p>}
      {way === "resend" && (
        <>
          <Steps
            keys={["guide_resend_1", "guide_resend_2", "guide_resend_3"]}
            links={[
              { href: "https://resend.com/domains", text: t("linkDomains") },
              { href: "https://resend.com/api-keys", text: t("linkApiKeys") },
            ]}
          />
          <FieldsForm kind="resend" fields={[{ name: "api_key", secret: true, placeholder: "re_…" }, { name: "from", placeholder: "alerts@example.com" }, { name: "to" }]} onDone={onDone} />
        </>
      )}
      {way === "smtp" && (
        <>
          <Steps keys={["guide_smtp_1", "guide_smtp_2"]} links={[]} />
          <div className="inline">
            {SMTP_PRESETS.map((p) => (
              <button key={p.name} type="button" className="link" onClick={() => setPreset({ smtp_host: p.host, smtp_port: p.port })}>
                {p.name}
              </button>
            ))}
          </div>
          <FieldsForm
            kind="email"
            initial={preset}
            fields={[{ name: "smtp_host" }, { name: "smtp_port", placeholder: "465" }, { name: "username" }, { name: "password", secret: true }, { name: "from" }, { name: "to" }]}
            onDone={onDone}
          />
        </>
      )}
    </div>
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
    api<AlertRow[]>("GET", "/alerts").then((rows) => {
      const since = Date.now() - 14 * 86_400_000;
      const days = new Map<string, number>();
      for (const r of rows) if (r.ts >= since) days.set(new Date(r.ts).toDateString(), (days.get(new Date(r.ts).toDateString()) ?? 0) + 1);
      setN(Math.max(0, ...days.values()) + 1);
    }, () => {});
  }, []);
  return n;
}

const WX_FIELD: Record<WxWay, { name: string; placeholder: string }> = {
  pushplus: { name: "token", placeholder: "32 位字母和数字" },
  serverchan: { name: "send_key", placeholder: "SCT…" },
  wecom: { name: "webhook_url", placeholder: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=…" },
};

const WX_STEPS: Record<WxWay, { steps: string[]; links: { href: string; text: string }[] }> = {
  pushplus: {
    steps: ["guide_pp_1", "guide_pp_2", "guide_pp_3", "guide_pp_4"],
    links: [
      { href: "https://www.pushplus.plus/", text: "pushplus.plus" },
      { href: "https://www.pushplus.plus/doc/function/verify.html", text: "wxLink_verify" },
      { href: "https://www.pushplus.plus/push1.html", text: "wxLink_token" },
    ],
  },
  serverchan: {
    steps: ["guide_sc_1", "guide_sc_2", "guide_sc_3"],
    links: [
      { href: "https://sct.ftqq.com/sendkey", text: "wxLink_sendkey" },
      { href: "https://sct.ftqq.com/docs/getting-started/sendkey/", text: "wxLink_scdocs" },
    ],
  },
  wecom: { steps: ["guide_wecom_1", "guide_wecom_2", "guide_wecom_3"], links: [] },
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
  const pick = (w: WxWay) => {
    setWay(w);
    setKey("");
  };
  return (
    <div className="card setup">
      <p className="muted small">{t("wechatIntro")}</p>
      <div className="wx-ways">
        {WX_WAYS.map((w) => (
          <button key={w} className={`choice ${way === w ? "on" : ""}`} onClick={() => pick(w)} aria-pressed={way === w}>
            <strong>
              {t(`wx_${w}`)} {w === "pushplus" && <span className="tag">{t("wxRecommended")}</span>}
            </strong>
            <span className="facts">
              <span>{t(`wxQuota_${w}`)}</span>
              <span>{t(`wxNeeds_${w}`)}</span>
              <span>{t(`wxWhere_${w}`)}</span>
            </span>
            {busiest !== null && busiest > quota[w] && <span className="warn small">{t("wxOverQuota", { n: busiest })}</span>}
          </button>
        ))}
      </div>
      {way && (
        <>
          <Steps keys={WX_STEPS[way].steps} links={WX_STEPS[way].links.map((l) => ({ ...l, text: l.text.startsWith("wxLink") ? t(l.text) : l.text }))} />
          <form
            className="grid"
            autoComplete="off"
            onSubmit={(e) => {
              e.preventDefault();
              if (!problem) save(() => saveChannel(way, { [WX_FIELD[way].name]: key }, label));
            }}
          >
            <label>
              {t(`fld_${WX_FIELD[way].name}`)}
              <input type="password" value={key} onChange={(e) => setKey(e.target.value)} placeholder={way === "pushplus" ? t("wxTokenPh") : WX_FIELD[way].placeholder} required autoComplete="off" spellCheck={false} />
            </label>
            <label>
              {t("labelOptional")}
              <input value={label} onChange={(e) => setLabel(e.target.value)} maxLength={40} placeholder={t(`ch_${way}`)} />
            </label>
            {problem && <p className="warn wide">{t(problem)}</p>}
            {err && (
              <p className="error wide">
                {err}
                {hint && (
                  <>
                    <br />
                    {t(hint)}
                  </>
                )}
              </p>
            )}
            <button className="wide" disabled={busy || !!problem || !key.trim()}>
              {busy ? t("chTesting") : t("chSaveAndTest")}
            </button>
            <p className="muted small wide">{t(`wxAfter_${way}`)}</p>
          </form>
        </>
      )}
    </div>
  );
}
