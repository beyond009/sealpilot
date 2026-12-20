// Browser part of exchange.kraken: its key fields and hint in the Accounts page's add form (slot accounts.exchange),
// plus the optional kraken.com key for the Unified WebSocket (Kraken retires the Derivatives WebSocket on
// 1 March 2027).
import { useT } from "@sealpilot/plugin-client";
import { exchangeClient, type FieldsProps } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

function WsKey({ form, set }: FieldsProps) {
  const t = useT();
  const either = form.ws_key.trim() !== "" || form.ws_secret.trim() !== "";
  return (
    <details className="wide ws-key" open={either || undefined}>
      <summary>{t("wsTitle")}</summary>
      <p className="muted small">{t("wsHow")}</p>
      <label>
        {t("wsKey")}
        <input name="ws_key" value={form.ws_key} onChange={set("ws_key")} required={either} spellCheck={false} autoComplete="off" />
      </label>
      <label>
        {t("wsSecret")}
        <input name="ws_secret" type="password" value={form.ws_secret} onChange={set("ws_secret")} required={either} autoComplete="off" />
      </label>
    </details>
  );
}

export default exchangeClient({ id: "exchange.kraken", order: 70, style: "api", strings, extra: WsKey });
