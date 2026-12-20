//! Known file layouts and how a header row is matched to them.
//!
//! A header cell is compared in a normal form ([`norm`]: lower case, without spaces, `_ - . / ( ) :` and their
//! full-width forms). An alias ending in `*` matches any header that starts with it (`time*` covers
//! `Time(UTC+8)`). A format applies when every required field and at least one of its markers is found; among
//! those the one that recognises the most columns wins, exchange layouts before the generic one.

use std::collections::BTreeMap;

use serde::Serialize;

/// What a column holds.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// Date and time together (or a timestamp).
    Time,
    /// The date alone, with the time of day in `Clock`.
    Date,
    Clock,
    Symbol,
    /// Buy or sell; `open long`, `close short` and the like also give the position side.
    Side,
    /// `long` / `short` (hedge mode).
    PosSide,
    Qty,
    /// The unit of `Qty`, where an export has one (contracts cannot be converted).
    QtyUnit,
    Price,
    Fee,
    FeeCcy,
    /// Realized PnL the exchange reported for the fill.
    Realized,
    TradeId,
    OrderId,
    /// Maker / taker.
    Role,
    /// Row type: a fill or an income kind (SealPilot's own file, Binance's income export).
    Kind,
    /// Amount of an income row.
    Amount,
    /// Currency of an income row.
    Asset,
}

impl Field {
    pub const ALL: &'static [Field] = &[
        Field::Time,
        Field::Date,
        Field::Clock,
        Field::Symbol,
        Field::Side,
        Field::PosSide,
        Field::Qty,
        Field::QtyUnit,
        Field::Price,
        Field::Fee,
        Field::FeeCcy,
        Field::Realized,
        Field::TradeId,
        Field::OrderId,
        Field::Role,
        Field::Kind,
        Field::Amount,
        Field::Asset,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Field::Time => "time",
            Field::Date => "date",
            Field::Clock => "clock",
            Field::Symbol => "symbol",
            Field::Side => "side",
            Field::PosSide => "pos_side",
            Field::Qty => "qty",
            Field::QtyUnit => "qty_unit",
            Field::Price => "price",
            Field::Fee => "fee",
            Field::FeeCcy => "fee_ccy",
            Field::Realized => "realized",
            Field::TradeId => "trade_id",
            Field::OrderId => "order_id",
            Field::Role => "role",
            Field::Kind => "kind",
            Field::Amount => "amount",
            Field::Asset => "asset",
        }
    }

    pub fn from_id(s: &str) -> Option<Field> {
        Field::ALL.iter().copied().find(|f| f.id() == s)
    }
}

/// Which column holds each field.
pub type Mapping = BTreeMap<Field, usize>;

/// How a file's rows become fills or income.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    /// Every row is a fill.
    Fills,
    /// Every row is an income row (funding and fees); other income types are skipped.
    Income,
    /// SealPilot's own file: the `type` column says which.
    Native,
}

#[derive(Debug)]
pub struct Format {
    pub id: &'static str,
    pub name: &'static str,
    /// The exchange a new account made for this file is shown as.
    pub venue: &'static str,
    pub rows: RowKind,
    pub aliases: &'static [(Field, &'static [&'static str])],
    pub required: &'static [Field],
    /// At least one of these headers must be present (what tells this layout apart from the others).
    pub markers: &'static [&'static str],
    /// Fees are signed already (a cost is negative). Otherwise a fee is a cost whatever its sign.
    pub fee_signed: bool,
    /// Quantities may be contracts rather than coins (the import asks for each symbol's contract size).
    pub contracts: bool,
}

const TIME_REQ: &[Field] = &[Field::Time, Field::Symbol, Field::Price, Field::Qty];

pub static FORMATS: &[Format] = &[
    Format {
        id: "sealpilot",
        name: "SealPilot fills",
        venue: "other",
        rows: RowKind::Native,
        aliases: &[
            (Field::Kind, &["type"]),
            (Field::Time, &["tsms"]),
            (Field::Symbol, &["inst"]),
            (Field::Side, &["side"]),
            (Field::PosSide, &["posside"]),
            (Field::Price, &["price"]),
            (Field::Qty, &["qty"]),
            (Field::Fee, &["feeusd"]),
            (Field::Realized, &["realizedusd"]),
            (Field::Amount, &["amountusd"]),
            (Field::Role, &["maker"]),
            (Field::TradeId, &["tradeid"]),
            (Field::OrderId, &["orderid"]),
        ],
        required: &[Field::Kind, Field::Time, Field::Symbol],
        markers: &["realizedusd", "amountusd", "tsms"],
        fee_signed: true,
        contracts: false,
    },
    Format {
        id: "okx",
        name: "OKX trade history",
        venue: "okx",
        rows: RowKind::Fills,
        aliases: &[
            (Field::TradeId, &["tradeid", "成交id", "交易id"]),
            (Field::OrderId, &["orderid", "订单id"]),
            (
                Field::Time,
                &[
                    "filltime*",
                    "time*",
                    "tradetime*",
                    "createdtime*",
                    "成交时间*",
                    "时间*",
                ],
            ),
            (
                Field::Symbol,
                &[
                    "instrument",
                    "instrumentid",
                    "instid",
                    "symbol",
                    "产品名称",
                    "产品",
                    "交易品种",
                    "币对",
                ],
            ),
            (Field::Side, &["side", "action", "交易方向", "方向", "操作"]),
            (Field::PosSide, &["positionside", "posside", "持仓方向"]),
            (
                Field::Price,
                &["fillprice", "filledprice", "成交价格", "成交价", "成交均价"],
            ),
            (
                Field::Qty,
                &[
                    "filled",
                    "filledqty",
                    "fillsize",
                    "fillqty",
                    "amount",
                    "成交数量",
                    "数量",
                ],
            ),
            (Field::QtyUnit, &["tradingunit", "unit", "单位", "交易单位"]),
            (Field::Fee, &["fee", "手续费"]),
            (
                Field::FeeCcy,
                &[
                    "feecurrency",
                    "feeunit",
                    "feeccy",
                    "手续费币种",
                    "手续费单位",
                ],
            ),
            (Field::Realized, &["pnl", "realizedpnl", "收益", "盈亏"]),
            (Field::Role, &["execType", "exectype", "流动性方向"]),
        ],
        required: &[
            Field::Time,
            Field::Symbol,
            Field::Side,
            Field::Price,
            Field::Qty,
        ],
        markers: &[
            "instrument",
            "instrumentid",
            "instid",
            "fillprice",
            "filledprice",
            "产品名称",
            "成交价格",
            "tradingunit",
        ],
        fee_signed: true,
        contracts: true,
    },
    Format {
        id: "binance_futures",
        name: "Binance futures trade history",
        venue: "binance",
        rows: RowKind::Fills,
        aliases: &[
            (
                Field::Time,
                &["dateutc*", "timeutc*", "date*", "time*", "时间*", "日期*"],
            ),
            (Field::Symbol, &["symbol", "合约", "交易对"]),
            (Field::Side, &["side", "方向"]),
            (Field::PosSide, &["positionside", "持仓方向"]),
            (Field::Price, &["price", "价格", "成交价格"]),
            (Field::Qty, &["quantity", "qty", "数量", "成交数量"]),
            (Field::Fee, &["fee", "手续费"]),
            (
                Field::FeeCcy,
                &["feecoin", "feeasset", "手续费币种", "手续费资产"],
            ),
            (
                Field::Realized,
                &["realizedprofit", "realizedpnl", "已实现盈亏"],
            ),
            (Field::TradeId, &["tradeid", "id", "成交id"]),
            (Field::OrderId, &["orderid", "订单号", "订单id"]),
            (Field::Role, &["role", "maker", "角色"]),
        ],
        required: TIME_REQ,
        markers: &["realizedprofit", "quoteasset", "已实现盈亏", "feecoin"],
        fee_signed: false,
        contracts: false,
    },
    Format {
        id: "binance_spot",
        name: "Binance spot trade history",
        venue: "binance",
        rows: RowKind::Fills,
        aliases: &[
            (
                Field::Time,
                &["dateutc*", "date*", "time*", "时间*", "日期*"],
            ),
            (Field::Symbol, &["pair", "market", "交易对"]),
            (Field::Side, &["side", "type", "方向", "类型"]),
            (Field::Price, &["price", "价格"]),
            (Field::Qty, &["executed", "filled", "成交数量", "执行"]),
            (Field::Fee, &["fee", "手续费"]),
            (Field::TradeId, &["tradeid", "id"]),
            (Field::OrderId, &["orderid", "订单号"]),
        ],
        required: TIME_REQ,
        markers: &["executed", "pair", "执行"],
        fee_signed: false,
        contracts: false,
    },
    Format {
        id: "binance_income",
        name: "Binance futures transaction history (funding)",
        venue: "binance",
        rows: RowKind::Income,
        aliases: &[
            (
                Field::Time,
                &["timeutc*", "dateutc*", "time*", "date*", "时间*"],
            ),
            (Field::Symbol, &["symbol", "合约"]),
            (Field::Kind, &["type", "incometype", "类型"]),
            (Field::Amount, &["amount", "income", "金额", "数量"]),
            (Field::Asset, &["asset", "coin", "资产", "币种"]),
            (Field::TradeId, &["transactionid", "tranid", "交易id"]),
        ],
        required: &[Field::Time, Field::Kind, Field::Amount],
        markers: &["incometype", "transactionid", "tranid"],
        fee_signed: true,
        contracts: false,
    },
    Format {
        id: "bybit",
        name: "Bybit trade history",
        venue: "bybit",
        rows: RowKind::Fills,
        aliases: &[
            (Field::Symbol, &["contracts", "contract", "symbol", "合约"]),
            (Field::Side, &["direction", "side", "方向"]),
            (
                Field::Qty,
                &["filledqty", "execqty", "qty", "成交数量", "数量"],
            ),
            (
                Field::Price,
                &["filledprice", "execprice", "price", "成交价格", "成交价"],
            ),
            (
                Field::Fee,
                &["feepaid", "tradingfee", "execfee", "fee", "手续费"],
            ),
            (Field::FeeCcy, &["feecurrency", "feecoin", "手续费币种"]),
            (
                Field::TradeId,
                &["transactionid", "execid", "tradeid", "成交id"],
            ),
            (Field::OrderId, &["orderno", "orderid", "订单号", "订单id"]),
            (
                Field::Time,
                &[
                    "tradetime*",
                    "transactiontime*",
                    "exectime*",
                    "filledtime*",
                    "time*",
                    "成交时间*",
                    "时间*",
                ],
            ),
            (Field::Realized, &["closedpnl", "realizedpnl", "已实现盈亏"]),
            (Field::Role, &["filledtype", "exectype", "成交类型"]),
        ],
        required: TIME_REQ,
        markers: &[
            "contracts",
            "filledtype",
            "feepaid",
            "execfeerate",
            "exectype",
            "transactionid",
            "orderno",
            "成交类型",
        ],
        fee_signed: false,
        contracts: false,
    },
    Format {
        id: "gate",
        name: "Gate futures trade history",
        venue: "gate",
        rows: RowKind::Fills,
        aliases: &[
            (Field::Time, &["time*", "成交时间*", "时间*"]),
            (Field::Symbol, &["contract", "合约", "币种"]),
            (Field::Side, &["side", "方向"]),
            (Field::Qty, &["size", "成交数量", "数量", "张数"]),
            (Field::Price, &["price", "fillprice", "成交价格", "价格"]),
            (Field::Fee, &["fee", "手续费"]),
            (Field::Role, &["role", "角色"]),
            (Field::TradeId, &["tradeid", "成交id"]),
            (Field::OrderId, &["orderid", "订单id"]),
            (Field::Realized, &["pnl", "realizedpnl", "盈亏"]),
        ],
        required: TIME_REQ,
        markers: &["contract", "size", "张数"],
        fee_signed: false,
        contracts: true,
    },
    Format {
        id: "bitget",
        name: "Bitget futures fills",
        venue: "bitget",
        rows: RowKind::Fills,
        aliases: &[
            (
                Field::Time,
                &[
                    "date*",
                    "time*",
                    "ordertime*",
                    "filltime*",
                    "日期*",
                    "时间*",
                ],
            ),
            (
                Field::Symbol,
                &["futures", "symbol", "tradingpair", "pair", "合约", "交易对"],
            ),
            (Field::Side, &["direction", "side", "方向"]),
            (
                Field::Price,
                &[
                    "price",
                    "fillprice",
                    "averageprice",
                    "成交均价",
                    "成交价格",
                    "价格",
                ],
            ),
            (
                Field::Qty,
                &[
                    "amount",
                    "quantity",
                    "filledamount",
                    "fillquantity",
                    "成交数量",
                    "数量",
                ],
            ),
            (Field::Fee, &["fee", "fees", "tradingfee", "手续费"]),
            (Field::Realized, &["realizedpnl", "pnl", "已实现盈亏"]),
            (Field::TradeId, &["tradeid", "fillid", "成交id"]),
            (Field::OrderId, &["orderid", "订单号"]),
        ],
        required: TIME_REQ,
        markers: &["futures"],
        fee_signed: false,
        contracts: false,
    },
    Format {
        id: "generic",
        name: "Trade journal (generic)",
        venue: "other",
        rows: RowKind::Fills,
        aliases: &[
            (
                Field::Time,
                &[
                    "datetime",
                    "timestamp",
                    "dateandtime",
                    "executedat",
                    "filledat",
                    "executiontime",
                    "成交时间",
                ],
            ),
            (Field::Date, &["date", "tradedate", "日期"]),
            (Field::Clock, &["time", "时间"]),
            (
                Field::Symbol,
                &[
                    "symbol",
                    "ticker",
                    "instrument",
                    "market",
                    "pair",
                    "coin",
                    "asset",
                    "品种",
                    "币种",
                    "标的",
                ],
            ),
            (
                Field::Side,
                &[
                    "side",
                    "action",
                    "buysell",
                    "bs",
                    "type",
                    "direction",
                    "方向",
                    "买卖",
                ],
            ),
            (
                Field::Qty,
                &[
                    "quantity", "qty", "size", "shares", "amount", "volume", "数量",
                ],
            ),
            (
                Field::Price,
                &[
                    "price",
                    "fillprice",
                    "executionprice",
                    "avgprice",
                    "价格",
                    "成交价",
                ],
            ),
            (
                Field::Fee,
                &["fee", "fees", "commission", "commissions", "comm", "手续费"],
            ),
            (Field::FeeCcy, &["feecurrency", "feecoin", "feeasset"]),
            (Field::Realized, &["realizedpnl", "pnl", "profit", "盈亏"]),
            (
                Field::TradeId,
                &["tradeid", "executionid", "fillid", "execid", "id"],
            ),
            (Field::OrderId, &["orderid"]),
        ],
        required: &[Field::Symbol, Field::Side, Field::Price, Field::Qty],
        markers: &[],
        fee_signed: false,
        contracts: false,
    },
];

pub fn by_id(id: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.id == id)
}

/// A header cell in normal form.
pub fn norm(h: &str) -> String {
    h.trim()
        .trim_start_matches('\u{feff}')
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !"_-./():（）：".contains(*c))
        .collect()
}

fn alias_matches(alias: &str, header: &str) -> bool {
    let alias = alias.to_lowercase();
    match alias.strip_suffix('*') {
        Some(prefix) => header.starts_with(prefix),
        None => header == alias,
    }
}

/// Maps a header row to a format's fields: for each field, the first alias (in the format's order) that a
/// still-unused column matches. Exact aliases are tried before prefix ones, so `Time` beats `Time(UTC)` only
/// when both are there.
pub fn map_header(f: &Format, header: &[String]) -> Mapping {
    let normed: Vec<String> = header.iter().map(|h| norm(h)).collect();
    let mut used = vec![false; normed.len()];
    let mut m = Mapping::new();
    for exact in [true, false] {
        for (field, aliases) in f.aliases {
            if m.contains_key(field) {
                continue;
            }
            'alias: for a in aliases.iter() {
                if a.ends_with('*') == exact {
                    continue;
                }
                for (i, h) in normed.iter().enumerate() {
                    if !used[i] && !h.is_empty() && alias_matches(a, h) {
                        m.insert(*field, i);
                        used[i] = true;
                        break 'alias;
                    }
                }
            }
        }
    }
    m
}

/// Whether the mapping has what the format needs to read a row.
pub fn complete(f: &Format, m: &Mapping) -> bool {
    let has_time = m.contains_key(&Field::Time) || m.contains_key(&Field::Date);
    f.required.iter().all(|r| match r {
        Field::Time => has_time,
        // A signed size can stand in for the side.
        Field::Side => m.contains_key(&Field::Side) || f.id == "gate",
        other => m.contains_key(other),
    }) && has_time
}

/// The best format for a header row, with its mapping and a score (columns recognised).
pub fn detect(header: &[String]) -> Option<(&'static Format, Mapping, usize)> {
    let normed: Vec<String> = header.iter().map(|h| norm(h)).collect();
    let mut best: Option<(&'static Format, Mapping, usize)> = None;
    for f in FORMATS {
        if !f.markers.is_empty()
            && !f
                .markers
                .iter()
                .any(|mk| normed.iter().any(|h| alias_matches(mk, h)))
        {
            continue;
        }
        let m = map_header(f, header);
        if !complete(f, &m) {
            continue;
        }
        // Markers count double, so a specific layout beats the generic one with the same columns.
        let score = m.len() * 2 + if f.markers.is_empty() { 0 } else { 3 };
        if best.as_ref().is_none_or(|b| score > b.2) {
            best = Some((f, m, score));
        }
    }
    best
}

/// A time zone written in a header, such as `Time(UTC+8)` or `日期(UTC+08:00)`: minutes east of UTC.
pub fn header_zone(h: &str) -> Option<i32> {
    let l = h.to_lowercase();
    let i = l.find("utc").or_else(|| l.find("gmt"))?;
    let rest = &l[i + 3..];
    let rest = rest.trim_start();
    let (sign, rest) = match rest.chars().next()? {
        '+' => (1, &rest[1..]),
        '-' | '−' => (-1, &rest[rest.chars().next()?.len_utf8()..]),
        _ => return Some(0),
    };
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ':')
        .collect();
    let (h, m) = match digits.split_once(':') {
        Some((h, m)) => (h.parse::<i32>().ok()?, m.parse::<i32>().unwrap_or(0)),
        None if digits.len() == 4 => (digits[..2].parse().ok()?, digits[2..].parse().ok()?),
        None => (digits.parse().ok()?, 0),
    };
    if h > 14 || m >= 60 {
        return None;
    }
    Some(sign * (h * 60 + m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(cols: &[&str]) -> Vec<String> {
        cols.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn zones_in_headers() {
        assert_eq!(header_zone("Date(UTC)"), Some(0));
        assert_eq!(header_zone("Time(UTC+8)"), Some(480));
        assert_eq!(header_zone("时间(UTC+08:00)"), Some(480));
        assert_eq!(header_zone("Trade Time(UTC-0530)"), Some(-330));
        assert_eq!(header_zone("Time"), None);
    }

    #[test]
    fn detects_each_layout() {
        let cases: &[(&[&str], &str)] = &[
            (
                &[
                    "Date(UTC)",
                    "Symbol",
                    "Side",
                    "Price",
                    "Quantity",
                    "Amount",
                    "Fee",
                    "Fee Coin",
                    "Realized Profit",
                    "Quote Asset",
                ],
                "binance_futures",
            ),
            (
                &[
                    "Date(UTC)",
                    "Pair",
                    "Side",
                    "Price",
                    "Executed",
                    "Amount",
                    "Fee",
                ],
                "binance_spot",
            ),
            (
                &[
                    "Time",
                    "Symbol",
                    "Income Type",
                    "Amount",
                    "Asset",
                    "Transaction ID",
                ],
                "binance_income",
            ),
            (
                &[
                    "Trade ID",
                    "Order ID",
                    "Time",
                    "Instrument",
                    "Side",
                    "Fill price",
                    "Filled",
                    "Trading Unit",
                    "Fee",
                    "Fee currency",
                    "PnL",
                ],
                "okx",
            ),
            (
                &[
                    "Contracts",
                    "Filled Type",
                    "Direction",
                    "Filled Qty",
                    "Filled Price",
                    "Fee Paid",
                    "Transaction ID",
                    "Order No.",
                    "Trade Time(UTC+0)",
                ],
                "bybit",
            ),
            (
                &[
                    "Trade ID", "Time", "Contract", "Size", "Price", "Fee", "Role", "Order ID",
                ],
                "gate",
            ),
            (
                &[
                    "Date",
                    "Futures",
                    "Direction",
                    "Price",
                    "Amount",
                    "Fee",
                    "Realized PnL",
                    "Order ID",
                ],
                "bitget",
            ),
            (
                &[
                    "Date",
                    "Time",
                    "Symbol",
                    "Side",
                    "Qty",
                    "Price",
                    "Commission",
                ],
                "generic",
            ),
            (
                &[
                    "type",
                    "account_id",
                    "exchange",
                    "time_utc",
                    "ts_ms",
                    "inst",
                    "side",
                    "pos_side",
                    "price",
                    "qty",
                    "fee_usd",
                    "realized_usd",
                    "amount_usd",
                    "maker",
                    "trade_id",
                    "order_id",
                ],
                "sealpilot",
            ),
            (
                &[
                    "成交时间",
                    "产品名称",
                    "交易方向",
                    "成交价格",
                    "成交数量",
                    "手续费",
                    "手续费币种",
                ],
                "okx",
            ),
        ];
        for (cols, want) in cases {
            let got = detect(&h(cols)).map(|d| d.0.id);
            assert_eq!(got, Some(*want), "{cols:?}");
        }
        assert!(detect(&h(&["foo", "bar"])).is_none());
    }

    #[test]
    fn split_date_and_time_in_generic() {
        let (f, m, _) = detect(&h(&["Date", "Time", "Symbol", "Side", "Qty", "Price"])).unwrap();
        assert_eq!(f.id, "generic");
        assert_eq!(m[&Field::Date], 0);
        assert_eq!(m[&Field::Clock], 1);
    }
}
