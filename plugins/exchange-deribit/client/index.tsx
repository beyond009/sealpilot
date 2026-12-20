// Browser part of exchange.deribit: its key fields (client id, client secret) and hint in the Accounts page's add
// form (slot accounts.exchange). The kit's "API key" / "Secret" labels are renamed in i18n.ts.
import { exchangeClient } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.deribit", order: 70, style: "api", strings });
