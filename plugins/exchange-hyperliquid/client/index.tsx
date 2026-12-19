// Browser part of exchange.hyperliquid: its key fields and hint in the Accounts page's add form (slot accounts.exchange).
import { exchangeClient } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.hyperliquid", order: 50, style: "wallet", strings });
