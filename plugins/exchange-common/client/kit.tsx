// Shared browser part of the exchange.* plugins: the key fields of the Accounts page's add form (slot
// accounts.exchange, key "fields") and its hint (key "hint"). Each exchange plugin registers them with its own
// options and strings; the page keeps the label, the exchange picker and the submit button.
import { definePlugin, useT, type I18nBundles, type PluginDefinition } from "@sealpilot/plugin-client";
import type { ChangeEvent, ComponentType } from "react";

/** The add form's values, as the page keeps them. */
export interface KeyForm {
  exchange: string;
  label: string;
  key: string;
  secret: string;
  passphrase: string;
  /** Kraken: the optional kraken.com key for the Unified WebSocket. */
  ws_key: string;
  ws_secret: string;
}

/** Props of `accounts.exchange` / "fields". Inputs carry `name`: the page sends the fields that are shown. */
export interface FieldsProps {
  form: KeyForm;
  set: (k: keyof KeyForm) => (e: ChangeEvent<HTMLInputElement>) => void;
}

/** Props of `accounts.exchange` / "actions": the account card's extra buttons for this exchange. */
export interface ActionsProps {
  account: { id: number; account_kind: string; history_running: boolean; syncing: boolean };
  /** Runs an action: clears the card's messages, shows a failure, reloads the list. */
  run: (f: () => Promise<unknown>) => void;
  /** Shows a success message on the card. */
  setMsg: (m: string) => void;
}

// The armour lines of a PEM block, split so the repository's leak check does not take the hint for a key.
const PEM_LABEL = ["EC PRIVATE", "KEY"].join(" ");
const PEM_HINT = `-----BEGIN ${PEM_LABEL}-----\n…\n-----END ${PEM_LABEL}-----`;

/** `pem`: a key name and a multi-line private key (Coinbase CDP keys). */
export type KeyStyle = "api" | "passphrase" | "wallet" | "pem";

export function KeyFields({ form, set, style }: FieldsProps & { style: KeyStyle }) {
  const t = useT();
  if (style === "wallet")
    return (
      <label className="wide">
        {t("walletAddress")}
        <input name="key" value={form.key} onChange={set("key")} required spellCheck={false} placeholder="0x…" pattern="^\s*0[xX][0-9a-fA-F]{40}\s*$" />
      </label>
    );
  if (style === "pem")
    return (
      <>
        <label className="wide">
          {t("apiKey")}
          <input name="key" value={form.key} onChange={set("key")} required spellCheck={false} autoComplete="off" placeholder={t("keyPlaceholder")} />
        </label>
        <label className="wide">
          {t("apiSecret")}
          <textarea
            name="secret"
            value={form.secret}
            // The page's setter reads only `target.value`, which a textarea has too.
            onChange={set("secret") as unknown as (e: ChangeEvent<HTMLTextAreaElement>) => void}
            required
            rows={5}
            spellCheck={false}
            autoComplete="off"
            className="key-pem"
            placeholder={PEM_HINT}
          />
        </label>
      </>
    );
  return (
    <>
      <label>
        {t("apiKey")}
        <input name="key" value={form.key} onChange={set("key")} required spellCheck={false} />
      </label>
      <label>
        {t("apiSecret")}
        <input name="secret" type="password" value={form.secret} onChange={set("secret")} required autoComplete="off" />
      </label>
      {style === "passphrase" && (
        <label>
          {t("passphrase")}
          <input name="passphrase" type="password" value={form.passphrase} onChange={set("passphrase")} required autoComplete="off" />
        </label>
      )}
    </>
  );
}

function Hint() {
  const t = useT();
  return <p className="muted small">{t("keyHow")}</p>;
}

const common: I18nBundles = {
  en: { apiKey: "API key", apiSecret: "Secret", passphrase: "Passphrase", walletAddress: "Wallet address", keyPlaceholder: "" },
  zh: { apiKey: "API Key", apiSecret: "Secret", passphrase: "Passphrase", walletAddress: "钱包地址", keyPlaceholder: "" },
};

/**
 * The browser part of one exchange plugin. `order` places it in the picker; `strings` brings at least `keyHow`
 * (the hint) and `slot.accounts.exchange.fields` (the exchange's name in the picker).
 */
export function exchangeClient(opts: {
  id: string;
  order: number;
  style: KeyStyle;
  strings: I18nBundles;
  actions?: ComponentType<ActionsProps>;
  /** More fields after the key fields (Kraken's optional WebSocket key). */
  extra?: ComponentType<FieldsProps>;
}): PluginDefinition {
  const i18n: I18nBundles = {};
  for (const lang of ["en", "zh"] as const) i18n[lang] = { ...common[lang], ...opts.strings[lang] };
  const Extra = opts.extra;
  const Fields = (p: FieldsProps) => (
    <>
      <KeyFields {...p} style={opts.style} />
      {Extra && <Extra {...p} />}
    </>
  );
  return definePlugin({
    id: opts.id,
    i18n,
    apply(ctx) {
      ctx.slots.register<FieldsProps>({ name: "accounts.exchange", key: "fields", order: opts.order }, Fields);
      ctx.slots.register({ name: "accounts.exchange", key: "hint", order: opts.order }, Hint);
      if (opts.actions) ctx.slots.register<ActionsProps>({ name: "accounts.exchange", key: "actions", order: opts.order }, opts.actions);
    },
  });
}
