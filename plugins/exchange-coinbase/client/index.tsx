// Browser part of exchange.coinbase: its key fields (a CDP key name and its EC private key) and hint in the Accounts
// page's add form (slot accounts.exchange).
import { exchangeClient } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.coinbase", order: 60, style: "pem", strings });
