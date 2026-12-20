// Browser part of exchange.kraken: its key fields and hint in the Accounts page's add form (slot accounts.exchange).
import { exchangeClient } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.kraken", order: 70, style: "api", strings });
