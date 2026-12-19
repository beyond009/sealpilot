// Browser part of exchange.binance: its key fields and hint in the Accounts page's add form (slot accounts.exchange), and the full history download and file import on a Binance account's card.
import { exchangeClient } from "../../exchange-common/client/kit";
import { BinanceActions } from "./actions";
import { strings } from "./i18n";

export default exchangeClient({ id: "exchange.binance", order: 20, style: "api", strings, actions: BinanceActions });
