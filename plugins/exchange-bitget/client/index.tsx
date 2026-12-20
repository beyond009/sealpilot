// Browser part of exchange.bitget: its key fields (key, secret, passphrase) and hint in the Accounts page's add form
// (slot accounts.exchange).
import { exchangeClient } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.bitget", order: 60, style: "passphrase", strings });
