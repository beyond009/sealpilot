# Importing and exporting trades

Two official plugins, both on by default, both working only on your server: nothing they read or write leaves it.

- **Import trades** (`import.csv`) adds trades from CSV or Excel files: history an exchange no longer serves,
  or a venue SealPilot has no API for.
- **Exports & reports** (`export.reports`) writes your trades and fills as CSV or XLSX, a yearly summary per coin
  and a printable yearly review.

Both appear in the sidebar's plugin group and can be turned off on the Plugins page.

## Import

### Files

CSV (comma, semicolon, tab or pipe; UTF-8 with or without BOM, or UTF-16) and XLSX (the first sheet). Up to
**20 MB** and **200,000 rows** per file. The file is read row by row; a title line above the header is skipped.

Recognised layouts:

| Layout | Notes |
| --- | --- |
| OKX trade history | Times in the zone the header names (`Time(UTC+8)`); English or Chinese headers; quantities in contracts need the contract size. |
| Binance futures trade history | `Realized Profit` is used as is; fees in BNB cannot be valued and count as 0 (reported). |
| Binance spot trade history | `0.002BTC`-style values are split into number and unit; a fee paid in the coin is valued at the fill price. |
| Binance futures transaction history | Funding fees only; other rows are left out and counted. |
| Bybit trade history | Signed fees as Bybit writes them. |
| Gate futures trade history | Signed size (negative sells); sizes are contracts. |
| Bitget futures fills | `Open Long`, `Close Short`… give side and position side. |
| SealPilot fills | What `export.reports` writes: fills and funding, round trips exactly. |
| Trade journal (generic) | `date,time,symbol,side,qty,price,fee,fee_currency,trade_id`: download the template from the import page. Date and time may be one column or two; AM/PM is understood. |

Any other layout gets a **column mapping** step: pick which column holds the time (or a date and a time of day),
symbol, side, quantity and price; fee, fee currency, realized P&L, ids and maker/taker are optional. Dates like
`03/04/2025` are read day-first or month-first from the values, or as you choose; decimal commas are understood.

### Preview

Before anything is stored, the whole file is read and the page shows the layout it found, the number of rows, the
date range, and the first rows with every problem marked: the row, the column and why (not a number, not a date,
not buy or sell, a price of 0, quantities in contracts without a contract size). Rows with problems stop the
import unless you choose to leave them out.

### Where the trades go

- **A new account**: an account of kind *Imported from files* with the name and exchange you give. It has no key:
  it is never key-checked or synced; import a newer file to add trades.
- **An existing account**: the rows join what the exchange's API delivered. Rows already there are recognised and
  skipped (see below).

### Duplicates and idempotency

A row is a duplicate when it has the same exchange trade id as a stored fill, or, without an id, the same second,
symbol, side, quantity and price (identical rows in one file stay separate fills). Importing the same file twice
adds nothing and records nothing the second time.

### P&L, fees, round trips

- Realized P&L comes from the file when it has it; otherwise it is worked out first-in first-out within the file
  (linear contracts).
- Fees are costs unless the layout writes them signed. Fees in USD stablecoins count as is, fees in the traded coin
  are valued at the fill price, others count as 0 and are listed.
- Round trips are rebuilt the way the history sync builds them, funding included. On OKX and Gate accounts, whose
  round trips come from the exchange, imported fills make round trips only where the exchange reported none.

### Undo

Every import is listed with its file, account, date range and counts. **Undo** deletes exactly the rows that import
added (they carry its id) and rebuilds the account's round trips. An account the import created stays, empty, until
you remove it on the Accounts page.

## Export

### Trades and fills

Filters: date range (by close for trades, by time for fills, in your time zone), account, symbol, direction and
result. Formats: CSV (UTF-8 with BOM, opens in Excel; cells starting with `=`, `+` or `@` get a leading apostrophe so a
spreadsheet does not run them) and XLSX.

- **Trades**: one row per round trip: account, symbol, direction, open and close times, entry and exit, size,
  realized P&L, fees, funding, net and the rules it broke.
- **Fills**: every fill and funding payment in SealPilot's own layout. Importing it into an empty SealPilot gives
  the same statistics.

### Yearly summary per coin

For a year in your time zone: trades, win rate, realized P&L, fees, funding and net per coin, using the round-trip
netting the app already computes (realized P&L matched first-in first-out within each round trip). Funding paid
outside any closed trade is shown separately. Download as CSV or XLSX.

**Not tax advice.** The figures are a record of your trading; tax rules differ by country (holding periods, spot
versus derivatives, how fees count). Check with a tax adviser.

### Printable yearly review

A self-contained page for a year: headline figures, equity curve, monthly P&L, what broken rules cost, best and worst
trades, a table per coin and, when the journal plugins are on, journal highlights (tags, notes, plans). It has no
scripts and loads nothing from elsewhere. Open it and use the browser's Print → Save as PDF; it is laid out for A4.

## For developers

- Both plugins are builtin Rust crates (`plugins/import-csv`, `plugins/export-reports`) with a shared crate for CSV,
  XLSX and text encodings (`plugins/io-common`; XLSX is read and written with a small zip + XML reader, no
  spreadsheet dependency).
- `import.csv` writes through the kernel's `TradeWriter` (`write:trades`), which only official plugins listed in
  `TRADE_WRITERS` may hold: `sync.history` and `import.csv`. See
  [kernel trading additions](rfc/notes/kernel-trading-additions.md).
- `export.reports` only reads (`read:trades`, `read:accounts`, journal reads); labels appear in its files because it
  holds `read:accounts.labels`.
- Routes: `/api/p/import.csv/{formats,template.csv,preview,import,imports,imports/<id>}` (the file is the raw request
  body; options as `?opts=<json>`), `/api/p/export.reports/{years,trades.csv,trades.xlsx,fills.csv,fills.xlsx,tax,
  tax.csv,tax.xlsx,review}`.
