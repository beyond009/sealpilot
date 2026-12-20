// Browser part of exchange.tastytrade: its fields and hint in the Accounts page's add form (slot accounts.exchange).
// The account number goes in the key field, the OAuth client secret in the secret field and the grant's refresh token
// in the passphrase field.
import { exchangeClient } from "../../exchange-common/client/kit";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.tastytrade", order: 80, style: "passphrase", strings });
