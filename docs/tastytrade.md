# tastytrade (Beta)

[中文](tastytrade.zh-CN.md)

SealPilot reads a [tastytrade](https://tastytrade.com) brokerage account: US stock and ETF positions, stop orders,
open orders, the account's value and its stock trades. Options, futures and crypto at tastytrade are not read yet.

It connects with an OAuth application that has **only the `read` scope**. SealPilot refuses an application that can
trade, both when you add the account and at every daily re-check.

## Create a read-only credential

You need two-factor authentication on your tastytrade login: tastytrade requires it before an application may have
the `read` scope ([My Profile → Security](https://my.tastytrade.com/app.html#/manage/security)).

1. Sign in at [my.tastytrade.com](https://my.tastytrade.com) and go to **Manage → My Profile → API → OAuth
   Applications**. Click **+ New OAuth client**.
2. Fill in the form:
   - **Client Name**: keep the suggested name, or use something like `sealpilot`.
   - **Redirect URI**: any full URI, such as `https://example.com/callback`. SealPilot does not use it, but the form
     requires one.
   - **Scopes**: tick **`read`** only. Leave `trade` and `openid` unticked.
3. Copy the **Client Secret** before you click **Finish Setup**. tastytrade shows it only once. (The Client ID is not
   needed.)
4. Back on **OAuth Applications**, click **Manage** next to the new application, then **Create Grant**. Copy the
   **refresh token** it shows. It does not expire.
5. Note the **account number** of the account to watch, such as `5WT00001`. tastytrade shows it with the account
   in its apps and on my.tastytrade.com. If the number does not belong to the grant, SealPilot says so.

In SealPilot, go to **Accounts → Add account → tastytrade** and enter:

| Field | Value |
| --- | --- |
| Account number | the account number from step 5 |
| Client secret | the client secret from step 3 |
| Refresh token | the grant's refresh token from step 4 |

tastytrade's own guide to these steps is [OAuth2 authentication](https://developer.tastytrade.com/docs/authentication/oauth2.md).

### Sandbox

tastytrade's [sandbox](https://developer.tastytrade.com/docs/sandbox.md) has separate users, accounts and OAuth
applications. Create them with the [sandbox account tool](https://developer.tastytrade.com/docs/sandbox/tools). A
sandbox grant works in SealPilot too: the check finds that it belongs to the sandbox, and the account is shown as
"tastytrade sandbox". The sandbox resets every 24 hours.

## How SealPilot checks that the credential is read-only

- The kernel, not the plugin, keeps the client secret and the refresh token. It uses them to get a 15-minute access
  token and attaches that token to each request. The `exchange.tastytrade` plugin never sees the secret, the refresh
  token or an access token.
- The check gets a token and reads the scopes it carries. Then it asks tastytrade for a token with **only** the
  `trade` scope. A read-only application is refused that token. An application that gets it can trade, and SealPilot
  refuses it.
- If neither answer shows that the credential is read-only (for example, tastytrade's token server is failing), the
  account is refused with "did not confirm that the grant cannot trade". Try again later.
- The account number must be one that the grant can read.
- Every other request asks for a `read` token only.

## What is read

- **Live**: stock and ETF positions in shares, marked at tastytrade's mark price. Stop and stop-limit orders that
  close a position count as its stop. A bracket's stop does not count until its entry fills. The account is polled
  once a minute because there is no private stream.
- **History**: stock trades, replayed at average cost per symbol to get each closing trade's result, with
  tastytrade's regulatory and clearing fees and commissions. The trades are synced every hour.
- **Rules**: stop required, per-trade risk at the stop, daily loss limit (on your own time zone's day), adding to a
  loser, longest hold and the rest work as they do for futures. Liquidation and funding rules never fire, since stocks
  have neither. The longest-hold rule counts calendar hours, so a position held over a weekend counts the weekend.

## Known limits

- Options, futures, crypto and other instruments at tastytrade are skipped.
- Splits, symbol changes, transfers in and other corporate actions are not replayed. A sale of shares that SealPilot
  never saw bought closes nothing and is left out of the results.
- Dividends and interest are not imported.
- The trade chart has no candles for stock trades yet.
