// Key re-checks (DESIGN.md, "Key re-check"): the server re-checks every key's permissions on start and daily.
// A key that can now trade or withdraw is `unsafe` (a red banner on Accounts and Live); one the exchange rejects
// is `invalid` (shown on its card). A check that got no answer changes nothing.
import { useEffect, useState } from "react";
import { api, type Account, type KeyCheck, type KeyIssue } from "./api";
import { dicts, useLang, useT, type Lang } from "./i18n";

const EX: Record<string, string> = { okx: "OKX", binance: "Binance", bybit: "Bybit", gate: "Gate", hyperliquid: "Hyperliquid", bitget: "Bitget", deribit: "Deribit", coinbase: "Coinbase", kraken: "Kraken", tastytrade: "tastytrade", kraken_ws: "Kraken" };
export const exName = (ex: string) => EX[ex] ?? ex;

export const keyState = (a: Account) => a.key_check?.state ?? "ok";

/** A key-check problem in `lang`: its code with the venue's advice, or the server's text for a code this version
 * does not know (and for problems stored before codes existed). Mirrors crates/exchange/src/keyproblem.rs. */
export function issueText(lang: Lang, i: KeyIssue): string {
  const d = dicts[lang] as Record<string, string>;
  const problem = i.code ? d[`kp_${i.code}`] : undefined;
  if (!problem) return i.text;
  const fill = (s: string, vars: Record<string, string>) => Object.entries(vars).reduce((acc, [k, v]) => acc.split(`{${k}}`).join(v), s);
  const venue = i.venue ?? "";
  let s = fill(problem, { ex: venue ? exName(venue) : d.kpTheExchange });
  if (i.detail) s = fill(d.kpDetail, { p: s, d: i.detail });
  const advice = venue ? d[`kpa_${venue}_${i.code}`] : undefined;
  if (advice) s = fill(d.kpAdvice, { p: s, a: advice });
  return s;
}

/** The check's problems in `lang`; a server that sends no codes gives its English text as is. */
export function problemTexts(lang: Lang, kc: Pick<KeyCheck, "problems" | "issues">): string[] {
  return kc.issues && kc.issues.length > 0 ? kc.issues.map((i) => issueText(lang, i)) : kc.problems;
}

/** The problems of an account's last key check, translated. */
export function KeyProblems({ check }: { check: Pick<KeyCheck, "problems" | "issues"> }) {
  const lang = useLang();
  const texts = problemTexts(lang, check);
  if (texts.length === 0) return null;
  return (
    <ul className="key-problems">
      {texts.map((p, n) => (
        <li key={n}>{p}</li>
      ))}
    </ul>
  );
}

/** The red banners for accounts whose key can now trade. */
export function UnsafeKeyBanners({ accounts, link = false }: { accounts: Account[]; link?: boolean }) {
  const t = useT();
  const bad = accounts.filter((a) => keyState(a) === "unsafe");
  if (bad.length === 0) return null;
  return (
    <>
      {bad.map((a) => (
        <div className="banner key-unsafe" role="alert" key={a.id}>
          <KeyGlyph />
          <div>
            <b>{t("keyUnsafeTitle")}</b>
            <p>{t("keyUnsafeText", { label: a.label, ex: exName(a.exchange) })}</p>
            {link && (
              <a className="link" href="#accounts">
                {t("keyUnsafeFix")}
              </a>
            )}
          </div>
        </div>
      ))}
    </>
  );
}

/** The Live page's banners: the accounts as the app loaded them, refreshed every minute. */
export function LiveKeyBanners({ accounts }: { accounts: Account[] }) {
  const [list, setList] = useState(accounts);
  useEffect(() => {
    const load = () => api<Account[]>("GET", "/accounts").then(setList, () => {});
    const id = setInterval(load, 60_000);
    return () => clearInterval(id);
  }, []);
  return <UnsafeKeyBanners accounts={list} link />;
}

export function KeyGlyph() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="7.5" cy="15.5" r="4.5" />
      <path d="M10.7 12.3 20 3M16 7l3 3M14 9l2 2" />
    </svg>
  );
}
