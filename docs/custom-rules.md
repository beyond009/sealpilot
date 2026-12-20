# SealPilot custom rules

A custom rule is one JavaScript file. SealPilot runs it after every check of your accounts (about once a
minute, and right after an order or position changes). The rule looks at your positions, orders and past
trades and calls `ctx.alert(...)` when something needs your attention. The alert goes to all your push
channels, like the built-in rules.

Write rules by hand, or give this whole document to any AI (a local model, ChatGPT, Claude, …) and
describe the rule you want. Paste the result into Rules → Custom rules, test it on your history, then turn
it on.

A rule can only read and alert. It cannot trade, has no network and no files, and your keys are
read-only anyway. A rule with a bug can at worst send wrong alerts.

## The file

```js
export default {
  name: "Short name shown in alerts",
  description: "Optional: one sentence on what it checks",
  check(ctx) {
    for (const p of ctx.positions) {
      if (p.notional > 50000) {
        ctx.alert(`${p.symbol} ${p.side} is $${Math.round(p.notional)}`, { key: `big:${p.account}:${p.symbol}:${p.openedAt}` });
      }
    }
  },
};
```

- Plain modern JavaScript (ES2023). One file, `export default` an object with `name` and `check(ctx)`.
  No `import`, no `require`, no `fetch`, no timers. `check` must be synchronous (not `async`).
- `check` gets a fresh `ctx` each run. Keep anything you need between runs in `ctx.state`.
- Use `ctx.now` for the current time, not `new Date()`: during a history replay `ctx.now` is the past
  moment being replayed. (`Date.now()` returns `ctx.now` too.)

## ctx

All amounts are in USD (the quote currency, USDT/USDC). All times are Unix milliseconds. Quantities are in
the base asset (BTC, ETH, …).

| Field | Type | Meaning |
|---|---|---|
| `now` | number | Time of this run. |
| `replay` | boolean | `true` while the rule is replayed over past trades (see below). |
| `dayStart` | number | Start of the current trading day (set by the time zone in the rule settings). |
| `tzOffsetMin` | number | Minutes east of UTC of the user's trading day. Local hour: `new Date(ctx.now + ctx.tzOffsetMin * 60000).getUTCHours()`. |
| `lang` | `"en"` \| `"zh"` | The user's alert language. Write alert text in it. |
| `accounts` | Account[] | The connected accounts. |
| `positions` | Position[] | Open positions now. |
| `stops` | Stop[] | Stop-loss orders now. |
| `orders` | Order[] | Other open orders now (limit orders, take-profits, …). |
| `dayPnl` | number | Realized result today (trades, fees, funding), all accounts. |
| `dayPnlByAccount` | `{ [accountId: string]: number }` | The same per account. |
| `trades` | Trade[] | Closed trades, **oldest first**; the last is the most recent. Up to the last 3,000 in live runs. |
| `settings` | object | The built-in rule settings (see below). |
| `state` | object | This rule's own memory, kept between runs (JSON only, at most 64 KB). Starts as `{}`. |
| `alert(text, options?)` | function | Send an alert (see below). |
| `log(...values)` | function | Debug output, shown when you test the rule. Not sent anywhere. `console.log` does the same. |

**Account**: `{ id, label, exchange }`. `exchange` is one of `okx`, `binance_pm`, `binance_um`, `bybit`,
`gate`, `hyperliquid`, `bitget`, `bitget_uta`, `deribit`, `coinbase`, `kraken`.

**Position**:

| Field | Type | Meaning |
|---|---|---|
| `account` | number | Account id. |
| `accountLabel` | string | Account name. |
| `symbol` | string | Exchange instrument, e.g. `BTC-USDT-SWAP`, `BTCUSDT`, `BTC_USDT`, `BTC`. |
| `base` | string | Base asset, e.g. `BTC`. Use this to compare across exchanges. |
| `side` | `"long"` \| `"short"` | |
| `qty` | number | Size now, base asset, always positive. |
| `entry` | number | Average entry price. |
| `mark` | number \| null | Mark price. `null` in replays. |
| `upl` | number \| null | Unrealized profit/loss. `null` in replays. |
| `notional` | number | Position value, USD. |
| `leverage` | number \| null | If the exchange reports it. |
| `liqPrice` | number \| null | Liquidation price, if known. `null` in replays. |
| `openedAt` | number | When this position opened. With `account`, `symbol` and `side` it identifies the position. |
| `maxQty`, `maxNotional` | number | Largest size so far. |
| `stopCovered` | number \| null | Share of the position covered by stop orders, 0 to 1. `null` in replays. |
| `stopLoss` | number \| null | Loss in USD if every stop fills at its trigger price (0 if no stop). `null` in replays. |

**Stop**: `{ account, symbol, side, trigger, share }`. `side` is the side of the position it protects,
`share` the part of the position it closes (0 to 1).

**Order**: `{ account, symbol, side, positionSide, price, qty, type, reduceOnly }`. `side` is `"buy"` or
`"sell"`; `positionSide` is `"long"`, `"short"` or `null`; `type` is the exchange's order type.

**Trade** (closed):

| Field | Type | Meaning |
|---|---|---|
| `account`, `accountLabel`, `symbol`, `base`, `side` | | As for positions. |
| `openedAt`, `closedAt` | number | |
| `entry`, `exit` | number | Average entry and exit price. |
| `maxQty` | number | Largest size held. |
| `notional` | number | `maxQty × entry`. |
| `gross` | number | Price result before costs. |
| `fees` | number | Negative = cost. |
| `funding` | number | Funding paid (negative) or received. |
| `net` | number | `gross + fees + funding`: the trade's result. |
| `liquidated` | boolean | |
| `leverage` | number \| null | |
| `adds`, `addsToLoser` | number \| null | How many times the position was added to, and how many of those adds were at a worse price than the entry. `null` if unknown. |

**settings** (the user's built-in rule settings, useful as thresholds): `max_loss_usd` (largest loss
allowed per trade), `max_open_risk_mult`, `daily_loss_limit_usd`, `max_hold_hours`, `max_same_direction`,
`cooldown_after_win_min`, `no_stop_grace_min`, `watchlist` (base assets, may be empty), `alert_lang`,
`tz_offset_min`.

## Alerts

```js
ctx.alert(text, { key, remindMinutes });
```

- `text`: what the user reads, at most 600 characters. Say what happened and the numbers: "BTC long
  $82,000, 41% of the account" is better than "position too big".
- `key` (optional, default: the text): the same key is sent **once**. Make the key identify the
  situation, e.g. `` `big:${p.account}:${p.symbol}:${p.openedAt}` `` alerts once per position, and a new
  position alerts again. Do not put changing numbers in the key, or it alerts every minute.
- `remindMinutes` (optional): send the same key again after this many minutes while the rule still calls
  `alert` with it.
- At most 20 alerts per run. Keys are forgotten after about three days.

The rule runs every minute, so the usual pattern is: check a condition, alert with a stable key. To
alert once a day, put the day in the key: `` `daily:${ctx.dayStart}` ``.

## Replays (testing on history)

Before turning a rule on, **Test** runs it once on the accounts as they are now (nothing is sent), and
then replays it over the past days of closed trades: at every open, every close, and every hour while a
position was open. It shows every alert the rule would have sent and when. Use it to tune thresholds.

The history has closed trades only, so in a replay (`ctx.replay === true`):
- `positions` are rebuilt from trades: `qty` is the largest size, and `mark`, `upl`, `liqPrice`,
  `stopCovered` and `stopLoss` are `null`;
- `stops` and `orders` are empty;
- `dayPnl` counts the trades closed that day so far.

Write rules so they handle `null`: `if (p.upl !== null && p.upl < -500) …`. A rule that needs live-only
data can skip replays: `if (ctx.replay) return;`.

## Limits and errors

- Each run may take 300 ms and 64 MB; the file at most 200 KB.
- An error (an exception, a timeout) is shown on the rule. After 10 failed runs in a row the rule is
  turned off and you get an alert saying why.
- Built-in rules keep running beside custom rules. Switch a built-in rule off in the settings above if a
  custom rule replaces it.

## Examples

### Calm down after losses in a row

```js
export default {
  name: "Losing streak cool-down",
  description: "A new position within 2 hours after 3 losing trades in a row.",
  check(ctx) {
    const last = ctx.trades.slice(-3);
    if (last.length < 3 || !last.every((t) => t.net < 0)) return;
    const after = last[2].closedAt;
    for (const p of ctx.positions) {
      if (p.openedAt > after && p.openedAt - after < 2 * 3600e3) {
        const loss = Math.round(-last.reduce((s, t) => s + t.net, 0));
        const mins = Math.round((p.openedAt - after) / 60000);
        ctx.alert(
          ctx.lang === "zh"
            ? `连亏 3 笔（共 -$${loss}）后 ${mins} 分钟又开了 ${p.base} ${p.side === "long" ? "多" : "空"}`
            : `${p.base} ${p.side} opened ${mins} min after 3 losses in a row (-$${loss})`,
          { key: `streak:${p.account}:${p.symbol}:${p.openedAt}` },
        );
      }
    }
  },
};
```

### One asset too large a share of everything open

```js
export default {
  name: "Concentration",
  check(ctx) {
    const total = ctx.positions.reduce((s, p) => s + p.notional, 0);
    if (total < 5000) return;
    const byBase = {};
    for (const p of ctx.positions) byBase[p.base] = (byBase[p.base] || 0) + p.notional;
    for (const [base, v] of Object.entries(byBase)) {
      const share = v / total;
      if (share > 0.6 && Object.keys(byBase).length > 1) {
        ctx.alert(`${base} is ${Math.round(share * 100)}% of open positions ($${Math.round(v)})`, {
          key: `conc:${base}:${ctx.dayStart}`,
        });
      }
    }
  },
};
```

### No trading at night

```js
export default {
  name: "Night trading",
  description: "New positions between 01:00 and 07:00 local time.",
  check(ctx) {
    for (const p of ctx.positions) {
      const hour = new Date(p.openedAt + ctx.tzOffsetMin * 60000).getUTCHours();
      if (hour >= 1 && hour < 7) {
        ctx.alert(`${p.base} ${p.side} opened at ${hour}:00 local time`, { key: `night:${p.account}:${p.symbol}:${p.openedAt}` });
      }
    }
  },
};
```

### Losing position held without a stop, reminded every 30 minutes

```js
export default {
  name: "Red and unprotected",
  check(ctx) {
    if (ctx.replay) return; // needs live P&L and stops
    for (const p of ctx.positions) {
      if (p.upl < -0.5 * ctx.settings.max_loss_usd && p.stopCovered < 0.5) {
        ctx.alert(`${p.base} ${p.side} is at $${Math.round(p.upl)} with ${Math.round(p.stopCovered * 100)}% stop cover`, {
          key: `red:${p.account}:${p.symbol}:${p.openedAt}`,
          remindMinutes: 30,
        });
      }
    }
  },
};
```

### Remember something between runs

```js
export default {
  name: "Daily trade count",
  check(ctx) {
    const today = ctx.trades.filter((t) => t.closedAt >= ctx.dayStart).length;
    if (ctx.state.day !== ctx.dayStart) ctx.state = { day: ctx.dayStart, warned: false };
    if (today >= 8 && !ctx.state.warned) {
      ctx.state.warned = true;
      ctx.alert(`${today} trades closed today: overtrading?`);
    }
  },
};
```

## Prompt for an AI

> Here is the SealPilot custom-rule specification: (paste this whole document). Write one rule file that
> follows it exactly. The rule: (describe it, with numbers). Write the alert text in (English/Chinese).
> Use stable alert keys so each situation alerts once. Handle `null` fields during replays. Reply with
> only the JavaScript file.
