#!/usr/bin/env python3
"""Writes the golden harness's input fixtures (made-up trading data in each exchange's own API format).

The JSON files next to this script are its output and are committed; the snapshots under ../snapshots are
recorded from them. Rerun only to change the scenario (then re-record the snapshots and review the diff):

    python3 -I tests/fixtures/golden/input/generate.py

Every account, key, address and trade here is invented. Times are UTC; the user's zone is UTC+8.
"""

import calendar
import json
import os
import time

HERE = os.path.dirname(os.path.abspath(__file__))
MAKER, TAKER = 0.0002, 0.0005


def T(s):
    """'2026-02-02 01:10[:20]' (UTC) -> epoch ms."""
    fmt = "%Y-%m-%d %H:%M:%S" if s.count(":") == 2 else "%Y-%m-%d %H:%M"
    return calendar.timegm(time.strptime(s, fmt)) * 1000


def r(x, n=8):
    return float(f"{x:.{n}g}")


def num(x):
    """Exchanges send decimals as strings."""
    s = f"{r(x, 12):.12f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def dump(name, v):
    with open(os.path.join(HERE, name), "w") as f:
        json.dump(v, f, indent=1, sort_keys=True)
        f.write("\n")


class Book:
    """Average-cost position per (symbol, side) to give each fill its realized PnL, as exchanges report it."""

    def __init__(self):
        self.pos = {}

    def fill(self, key, signed_qty, px):
        q, avg = self.pos.get(key, (0.0, 0.0))
        realized = 0.0
        if q == 0 or (q > 0) == (signed_qty > 0):
            nq = q + signed_qty
            avg = (abs(q) * avg + abs(signed_qty) * px) / abs(nq)
            q = nq
        else:
            close = min(abs(signed_qty), abs(q))
            realized = close * (px - avg) * (1 if q > 0 else -1)
            nq = q + signed_qty
            if abs(nq) < 1e-12:
                q, avg = 0.0, 0.0
            elif (nq > 0) != (q > 0):
                q, avg = nq, px
            else:
                q = nq
        self.pos[key] = (q, avg)
        return realized


# ---------------------------------------------------------------- OKX (hedge mode, positions history)

OKX_CT = {
    "BTC-USDT-SWAP": (0.01, "BTC", "USDT", "SWAP"),
    "ETH-USDT-SWAP": (0.1, "ETH", "USDT", "SWAP"),
    "SOL-USDT-SWAP": (1, "SOL", "USDT", "SWAP"),
    "DOGE-USDT-SWAP": (1000, "DOGE", "USDT", "SWAP"),
    "XRP-USDT-SWAP": (100, "XRP", "USDT", "SWAP"),
    "PEPE-USDT-SWAP": (10000000, "PEPE", "USDT", "SWAP"),
    "BTC-USD-SWAP": (100, "USD", "BTC", "SWAP"),
    "BTC-USDT-260327": (0.01, "BTC", "USDT", "FUTURES"),
}

okx_ids = {"bill": 900000, "trade": 500000}


def okx_position(pos_id, inst, direction, fills, funding=0.0, kind="2", lever=10, liq_fee=0.0):
    """fills: (time, side, contracts, px, maker, ordId). Returns (positions-history row, fills-history rows)."""
    ct_val, ct_ccy, settle, inst_type = OKX_CT[inst]
    inverse = ct_ccy == "USD"
    sign = 1 if direction == "long" else -1
    rows, opened, closed = [], [], []
    held, avg, max_pos, pnl, fee = 0.0, 0.0, 0.0, 0.0, 0.0
    for t, side, cts, px, maker, ord_id in fills:
        okx_ids["bill"] += 7
        okx_ids["trade"] += 3
        notional_usd = cts * ct_val if inverse else cts * ct_val * px
        f = -(MAKER if maker else TAKER) * notional_usd
        f_ccy = "USDT"
        if inverse:
            f, f_ccy = f / px, "BTC"
        opening = (side == "buy") == (direction == "long")
        fill_pnl = 0.0
        if opening:
            avg = (held * avg + cts * px) / (held + cts)
            held += cts
            max_pos = max(max_pos, held)
            opened.append((cts, px))
        else:
            if inverse:
                fill_pnl = sign * cts * ct_val * (1 / avg - 1 / px)
            else:
                fill_pnl = sign * cts * ct_val * (px - avg)
            held -= cts
            closed.append((cts, px))
        pnl += fill_pnl
        fee += f
        rows.append({
            "instType": inst_type, "instId": inst, "tradeId": str(okx_ids["trade"]), "ordId": ord_id,
            "billId": str(okx_ids["bill"]), "fillPx": num(px), "fillSz": num(cts), "side": side,
            "posSide": direction, "execType": "M" if maker else "T", "fee": num(f), "feeCcy": f_ccy,
            "fillPnl": num(fill_pnl), "ts": str(T(t)),
        })
    open_avg = sum(c * p for c, p in opened) / sum(c for c, _ in opened)
    close_avg = sum(c * p for c, p in closed) / sum(c for c, _ in closed)
    fee += liq_fee
    hist = {
        "instType": inst_type, "instId": inst, "posId": pos_id, "mgnMode": "cross", "posSide": direction,
        "direction": direction, "type": kind, "lever": str(lever), "cTime": str(T(fills[0][0])),
        "uTime": str(T(fills[-1][0]) + 200), "openAvgPx": num(open_avg), "closeAvgPx": num(close_avg),
        "openMaxPos": num(max_pos), "closeTotalPos": num(max_pos), "pnl": num(pnl), "fee": num(fee),
        "fundingFee": num(funding), "liqPenalty": num(liq_fee),
        "realizedPnl": num(pnl + fee + funding), "ccy": settle,
    }
    return hist, rows


def okx_account():
    positions = [
        okx_position("7001", "BTC-USDT-SWAP", "long", [
            ("2026-01-27 03:00", "buy", 2, 102000, False, "o100"),
            ("2026-01-27 03:40", "sell", 2, 102300, True, "o101")]),
        okx_position("7002", "BTC-USDT-SWAP", "long", [
            ("2026-02-02 01:10", "buy", 3, 97000, True, "o102"),
            ("2026-02-02 01:10:20", "buy", 2, 97010, False, "o102"),
            ("2026-02-02 07:40", "sell", 5, 97800, False, "o103")], funding=-0.35),
        okx_position("7003", "ETH-USDT-SWAP", "short", [
            ("2026-02-03 13:00", "sell", 10, 3300, False, "o104"),
            ("2026-02-03 15:30", "sell", 10, 3350, True, "o105"),
            ("2026-02-04 02:10", "buy", 20, 3380, False, "o106")], funding=-1.2),
        okx_position("7004", "BTC-USD-SWAP", "long", [
            ("2026-02-10 08:00", "buy", 10, 96000, False, "o107"),
            ("2026-02-12 10:00", "sell", 10, 97500, True, "o108")], funding=-0.0000021),
        okx_position("7005", "SOL-USDT-SWAP", "long", [
            ("2026-02-15 15:50", "buy", 50, 200, False, "o109"),
            ("2026-02-16 03:00", "sell", 50, 191, False, "o110")], funding=-0.5, kind="3", lever=20,
            liq_fee=-9.55),
        okx_position("7006", "BTC-USDT-SWAP", "short", [
            ("2026-02-16 15:30", "sell", 4, 95500, True, "o111"),
            ("2026-02-16 18:00", "buy", 4, 95000, False, "o112")]),
        okx_position("7007", "ETH-USDT-SWAP", "long", [
            ("2026-02-16 16:05", "buy", 15, 3250, False, "o113"),
            ("2026-02-16 19:30", "sell", 15, 3290, True, "o114")]),
        okx_position("7008", "BTC-USDT-SWAP", "long", [
            ("2026-02-16 18:10", "buy", 8, 95100, False, "o115"),
            ("2026-02-17 01:00", "sell", 8, 94800, False, "o116")]),
        okx_position("7009", "ETH-USDT-SWAP", "short", [
            ("2026-02-28 10:00", "sell", 12, 3200, False, "o117"),
            ("2026-02-28 16:30", "buy", 12, 3170, True, "o118")], funding=0.42),
        okx_position("7010", "BTC-USDT-260327", "long", [
            ("2026-03-02 09:00", "buy", 6, 98200, False, "o119"),
            ("2026-03-03 11:00", "sell", 6, 99100, False, "o120")]),
    ]
    return {
        "venue": "okx",
        "auth": "golden-okx-key",
        "add": {"exchange": "okx", "label": "OKX main", "key": "golden-okx-key",
                "secret": "golden-okx-secret", "passphrase": "golden-pass"},
        "objects": {"config": {"perm": "read_only", "ip": "203.0.113.7", "uid": "1"}},
        "tables": {
            "positions_history": [h for h, _ in positions],
            "fills_history": [f for _, fs in positions for f in fs],
            "positions": [], "algo_pending": [], "orders_pending": [], "bills": [],
            "balance": [{"totalEq": "6100.25"}],
        },
    }


# ---------------------------------------------------------------- Binance (fills + income)

bn_ids = {"trade": 3000000, "tran": 88000000, "order": 7700000}


def bn_trades(book, rows, income, symbol, fills, pos_side="BOTH"):
    """fills: (time, side, qty, px, maker[, commissionAsset[, realized override]])."""
    for f in fills:
        t, side, qty, px, maker = f[:5]
        asset = f[5] if len(f) > 5 else "USDT"
        bn_ids["trade"] += 11
        bn_ids["order"] += 1
        signed = qty if side == "BUY" else -qty
        realized = book.fill((symbol, pos_side), signed, px)
        if len(f) > 6:
            realized = f[6]
        fee_usdt = (MAKER if maker else TAKER) * qty * px
        commission = fee_usdt if asset == "USDT" else fee_usdt / 600.0
        rows.append({
            "symbol": symbol, "id": bn_ids["trade"], "orderId": bn_ids["order"], "side": side,
            "positionSide": pos_side, "price": num(px), "qty": num(qty), "quoteQty": num(qty * px),
            "realizedPnl": num(realized), "commission": num(commission), "commissionAsset": asset,
            "time": T(t), "maker": maker, "buyer": side == "BUY",
        })
        bn_ids["tran"] += 1
        income.append({"symbol": symbol, "incomeType": "COMMISSION", "income": num(-commission),
                       "asset": asset, "time": T(t), "tranId": bn_ids["tran"], "tradeId": str(bn_ids["trade"])})
        if realized != 0:
            bn_ids["tran"] += 1
            income.append({"symbol": symbol, "incomeType": "REALIZED_PNL", "income": num(realized),
                           "asset": "USDT", "time": T(t), "tranId": bn_ids["tran"],
                           "tradeId": str(bn_ids["trade"])})


def bn_income(income, symbol, kind, amount, t):
    bn_ids["tran"] += 1
    income.append({"symbol": symbol, "incomeType": kind, "income": num(amount), "asset": "USDT",
                   "time": T(t), "tranId": bn_ids["tran"], "tradeId": ""})


def binance_pm():
    book, rows, income = Book(), [], []
    bn_trades(book, rows, income, "ETHUSDT", [
        ("2026-01-27 10:00", "BUY", 1, 3400, False), ("2026-01-27 10:20", "SELL", 1, 3410, True)])
    bn_trades(book, rows, income, "BTCUSDT", [
        ("2026-02-05 09:00", "BUY", 0.006, 96500, True), ("2026-02-05 09:00:05", "BUY", 0.004, 96510, False),
        ("2026-02-05 11:30", "SELL", 0.01, 96900, False)])
    # The two opening fills are one order.
    rows[-2]["orderId"] = rows[-3]["orderId"]
    bn_trades(book, rows, income, "ETHUSDT", [
        ("2026-02-06 10:00", "BUY", 2, 3200, False), ("2026-02-06 14:00", "SELL", 5, 3150, False),
        ("2026-02-07 02:00", "BUY", 3, 3100, True)])
    bn_income(income, "ETHUSDT", "FUNDING_FEE", -0.9, "2026-02-07 00:00")
    bn_income(income, "ETHUSDT", "FUNDING_FEE", 0.35, "2026-02-06 08:00")
    bn_trades(book, rows, income, "1000PEPEUSDT", [
        ("2026-02-08 08:00", "BUY", 200000, 0.0121, False),
        ("2026-02-09 01:00", "BUY", 100000, 0.0115, True, "BNB"),
        ("2026-02-09 20:00", "SELL", 300000, 0.0118, False)])
    bn_income(income, "1000PEPEUSDT", "FUNDING_FEE", -0.42, "2026-02-09 08:00")
    bn_trades(book, rows, income, "XRPUSDT", [
        ("2026-02-20 03:00", "SELL", 1000, 2.40, False), ("2026-02-20 05:00", "BUY", 1000, 2.35, True)])
    bn_trades(book, rows, income, "BTCUSDT", [
        ("2026-03-01 12:00", "BUY", 0.05, 98000, False), ("2026-03-02 04:00", "SELL", 0.05, 96000, False)])
    bn_income(income, "BTCUSDT", "INSURANCE_CLEAR", -12, "2026-03-02 04:00:30")
    bn_income(income, "", "TRANSFER", 500, "2026-02-01 00:00")
    return {
        "venue": "binance", "auth": "golden-bnpm-key",
        "add": {"exchange": "binance", "label": "BN portfolio", "key": "golden-bnpm-key",
                "secret": "golden-bnpm-secret"},
        "objects": {"kind": "binance_pm", "api_restrictions": {"enableReading": True, "ipRestrict": True,
                                                                 "enableFutures": False, "enableWithdrawals": False}},
        "tables": {"user_trades": rows, "income": income, "position_risk": [], "open_orders": [],
                   "algo_orders": []},
    }


def binance_um():
    book, rows, income = Book(), [], []
    bn_trades(book, rows, income, "SOLUSDT", [("2025-09-12 08:00", "SELL", 2, 220, False, "USDT", 40.0)],
              pos_side="LONG")
    book.pos[("SOLUSDT", "LONG")] = (0.0, 0.0)
    bn_trades(book, rows, income, "SOLUSDT", [("2026-02-11 02:00", "BUY", 5, 190, False)], "LONG")
    bn_trades(book, rows, income, "SOLUSDT", [("2026-02-11 03:00", "SELL", 3, 191, True)], "SHORT")
    bn_trades(book, rows, income, "SOLUSDT", [("2026-02-11 09:00", "SELL", 5, 196, False)], "LONG")
    bn_trades(book, rows, income, "SOLUSDT", [("2026-02-11 12:00", "BUY", 3, 188, False)], "SHORT")
    bn_income(income, "SOLUSDT", "FUNDING_FEE", -0.4, "2026-02-11 08:00")
    bn_trades(book, rows, income, "DOGEUSDT", [
        ("2026-02-22 01:00", "BUY", 10000, 0.30, False), ("2026-02-22 06:00", "SELL", 4000, 0.31, True),
        ("2026-02-23 08:00", "SELL", 6000, 0.295, False)], "LONG")
    bn_trades(book, rows, income, "SOLUSDT", [
        ("2026-03-04 15:30", "SELL", 8, 185, False), ("2026-03-04 16:45", "BUY", 8, 183, True)], "SHORT")
    return {
        "venue": "binance", "auth": "golden-bnum-key",
        "add": {"exchange": "binance", "label": "BN hedge", "key": "golden-bnum-key",
                "secret": "golden-bnum-secret"},
        "objects": {"kind": "binance_um", "api_restrictions": {"enableReading": True, "ipRestrict": False}},
        "tables": {"user_trades": rows, "income": income, "position_risk": [], "open_orders": [],
                   "algo_orders": []},
    }


# ---------------------------------------------------------------- Bybit (transaction log)

by_ids = {"n": 40000}


def by_trades(book, log, execs, symbol, fills):
    """fills: (time, side, qty, px, maker[, type])."""
    for f in fills:
        t, side, qty, px, maker = f[:5]
        kind = f[5] if len(f) > 5 else "TRADE"
        by_ids["n"] += 13
        tid = f"e-{symbol.lower()}-{by_ids['n']}"
        oid = f"ord-{by_ids['n']}"
        realized = book.fill(symbol, qty if side == "Buy" else -qty, px)
        fee = (MAKER if maker else TAKER) * qty * px
        log.append({
            "id": f"tx-{by_ids['n']}", "symbol": symbol, "category": "linear", "side": side,
            "transactionTime": str(T(t)), "type": kind, "qty": num(qty), "size": num(qty),
            "currency": "USDT", "tradePrice": num(px), "funding": "", "fee": num(fee),
            "cashFlow": num(realized), "change": num(realized - fee), "tradeId": tid, "orderId": oid,
        })
        execs.append({"execId": tid, "symbol": symbol, "isMaker": maker,
                      "execType": "BustTrade" if kind == "LIQUIDATION" else "Trade", "execTime": str(T(t))})


def by_funding(log, symbol, amount, t):
    by_ids["n"] += 13
    log.append({"id": f"tx-{by_ids['n']}", "symbol": symbol, "category": "linear", "side": "None",
                "transactionTime": str(T(t)), "type": "SETTLEMENT", "qty": "0", "size": "0",
                "currency": "USDT", "tradePrice": "0", "funding": num(amount), "fee": "0", "cashFlow": "0",
                "change": num(amount), "tradeId": "", "orderId": ""})


def bybit():
    book, log, execs = Book(), [], []
    by_trades(book, log, execs, "BTCUSDT", [
        ("2026-01-20 08:00", "Buy", 0.01, 104000, False), ("2026-01-20 08:45", "Sell", 0.01, 104500, True)])
    by_trades(book, log, execs, "SOLUSDT", [
        ("2026-02-14 06:00", "Sell", 20, 195, False), ("2026-02-14 06:25", "Buy", 20, 193.5, True)])
    by_trades(book, log, execs, "ETHUSDT", [
        ("2026-02-24 09:00", "Sell", 3, 3150, False),
        ("2026-02-25 01:00", "Buy", 3, 3260, False, "LIQUIDATION")])
    by_trades(book, log, execs, "DOGEUSDT", [
        ("2026-02-26 02:00", "Buy", 5000, 0.30, True), ("2026-02-26 02:00:30", "Buy", 5000, 0.3005, False),
        ("2026-02-26 09:00", "Buy", 5000, 0.31, False), ("2026-02-27 01:00", "Sell", 15000, 0.315, False)])
    log[-3]["orderId"] = log[-4]["orderId"]
    by_funding(log, "DOGEUSDT", -0.6, "2026-02-26 08:00")
    by_funding(log, "DOGEUSDT", -0.5, "2026-02-27 00:00")
    by_trades(book, log, execs, "BTCUSDT", [
        ("2026-03-01 14:00", "Buy", 0.02, 99000, False), ("2026-03-01 22:00", "Sell", 0.02, 99600, True)])
    return {
        "venue": "bybit", "auth": "golden-bybit-key",
        "add": {"exchange": "bybit", "label": "Bybit UTA", "key": "golden-bybit-key",
                "secret": "golden-bybit-secret"},
        "objects": {"query_api": {"readOnly": 1, "uta": 1, "ips": ["203.0.113.7"]}},
        "tables": {"transaction_log": log, "executions": execs, "positions": [], "stop_orders": [],
                   "orders": [], "closed_pnl": []},
    }


# ---------------------------------------------------------------- Gate (position closes + trades)

GATE_MULT = {"BTC_USDT": 0.0001, "ETH_USDT": 0.01, "DOGE_USDT": 10, "PEPE_USDT": 10000000}
gate_ids = {"n": 61000}


def gate_trades(trades, contract, fills):
    """fills: (time, size contracts signed, px, maker). Returns (gross pnl, fees, entry, exit, max)."""
    book = Book()
    gross = fees = 0.0
    held = mx = 0.0
    opens, closes = [], []
    for t, size, px, maker in fills:
        gate_ids["n"] += 9
        qty = size * GATE_MULT[contract]
        before = held
        gross += book.fill(contract, qty, px)
        held += qty
        if abs(held) > abs(before):
            opens.append((abs(qty), px))
        else:
            closes.append((abs(qty), px))
        mx = max(mx, abs(held) / GATE_MULT[contract])
        fee = (MAKER if maker else TAKER) * abs(qty) * px
        fees += fee
        trades.append({"id": gate_ids["n"], "trade_id": str(gate_ids["n"]), "contract": contract,
                       "create_time": T(t) / 1000 + 0.125, "order_id": str(gate_ids["n"] + 1),
                       "size": size, "price": num(px), "role": "maker" if maker else "taker",
                       "fee": num(fee), "point_fee": "0", "text": "web"})
    avg = lambda xs: sum(q * p for q, p in xs) / sum(q for q, _ in xs) if xs else 0
    return gross, fees, avg(opens), avg(closes), mx


def gate_close(closes, contract, side, t_open, t_close, res, funding=0.0, text="web"):
    gross, fees, entry, exit_, mx = res
    long_px, short_px = (entry, exit_) if side == "long" else (exit_, entry)
    closes.append({"time": T(t_close) / 1000 + 0.5, "contract": contract, "side": side,
                   "pnl": num(gross - fees + funding), "pnl_pnl": num(gross), "pnl_fee": num(-fees),
                   "pnl_fund": num(funding), "text": text, "max_size": num(mx), "accum_size": "0",
                   "first_open_time": (T(t_open) // 1000) if t_open else 0,
                   "long_price": num(long_px), "short_price": num(short_px)})


def gate():
    trades, closes = [], []
    gate_close(closes, "BTC_USDT", "long", "2026-02-18 07:00", "2026-02-18 20:00", gate_trades(trades, "BTC_USDT", [
        ("2026-02-18 07:00", 200, 97500, False), ("2026-02-18 20:00", -200, 98400, True)]), funding=-0.22)
    gate_close(closes, "ETH_USDT", "short", "2026-02-19 10:00", "2026-02-19 22:00", gate_trades(trades, "ETH_USDT", [
        ("2026-02-19 10:00", -150, 3300, False), ("2026-02-19 22:00", 150, 3360, False)]), text="liq-77310")
    res = gate_trades(trades, "DOGE_USDT", [("2026-02-21 04:00", -1000, 0.31, False)])
    gate_close(closes, "DOGE_USDT", "long", None, "2026-02-21 04:00",
               (12.0, res[1], 0.2988, 0.31, 1000))
    gate_close(closes, "PEPE_USDT", "long", "2026-03-03 01:00", "2026-03-03 18:00", gate_trades(trades, "PEPE_USDT", [
        ("2026-03-03 01:00", 20, 0.0000125, False), ("2026-03-03 05:00", 10, 0.0000120, True),
        ("2026-03-03 18:00", -30, 0.0000119, False)]))
    return {
        "venue": "gate", "auth": "golden-gate-key",
        "add": {"exchange": "gate", "label": "Gate perp", "key": "golden-gate-key",
                "secret": "golden-gate-secret"},
        "objects": {"main_keys": [{"key": "golden-ga****", "mode": 1, "ip_whitelist": [],
                                   "perms": [{"name": "futures", "read_only": True},
                                             {"name": "wallet", "read_only": True}]}]},
        "tables": {"position_close": closes, "my_trades": trades, "positions": [], "price_orders": [],
                   "orders": [], "account_book": []},
    }


# ---------------------------------------------------------------- Hyperliquid (fills + funding)

HL_USER = "0x0000000000000000000000000000000000c0ffee"
hl_ids = {"tid": 910000000, "oid": 4400000}


def hl_fill(coin, t, side, sz, px, direction, closed=0.0, liq=False, crossed=True):
    hl_ids["tid"] += 17
    hl_ids["oid"] += 1
    fee = 0.00035 * sz * px if crossed else 0.0001 * sz * px
    return {"coin": coin, "px": num(px), "sz": num(sz), "side": side, "time": T(t), "startPosition": "0",
            "dir": direction, "closedPnl": num(closed), "hash": f"0x{hl_ids['tid']:064x}", "oid": hl_ids["oid"],
            "crossed": crossed, "fee": num(fee), "tid": hl_ids["tid"], "feeToken": "USDC",
            "liquidation": ({"liquidatedUser": HL_USER, "markPx": num(px), "method": "market"} if liq else None)}


def hl_funding(coin, t, usdc):
    return {"time": T(t), "hash": "0x" + "0" * 64,
            "delta": {"type": "funding", "coin": coin, "usdc": num(usdc), "szi": "1", "fundingRate": "0.0000125"}}


def hyperliquid():
    fills = [
        hl_fill("HYPE", "2026-02-12 06:00", "B", 100, 25.0, "Open Long"),
        hl_fill("HYPE", "2026-02-13 09:00", "A", 100, 26.2, "Close Long", 120),
        hl_fill("ETH", "2026-02-26 10:00", "B", 1, 3300, "Open Long", crossed=False),
        hl_fill("ETH", "2026-02-26 23:00", "A", 1, 3150, "Close Long", -150, liq=True),
        hl_fill("kPEPE", "2026-02-27 12:00", "B", 200000, 0.0124, "Open Long"),
        hl_fill("@107", "2026-02-27 12:30", "B", 10, 25, "Buy"),
        hl_fill("kPEPE", "2026-02-28 15:30", "A", 200000, 0.0127, "Close Long", 60, crossed=False),
        hl_fill("BTC", "2026-03-01 13:00", "B", 0.01, 97000, "Open Long"),
        hl_fill("BTC", "2026-03-01 18:00", "A", 0.03, 97500, "Long > Short", 5),
        hl_fill("BTC", "2026-03-02 06:00", "B", 0.02, 97200, "Close Short", 6),
    ]
    funding = [hl_funding("HYPE", "2026-02-12 08:00", -0.3), hl_funding("ETH", "2026-02-26 16:00", -0.2),
               hl_funding("BTC", "2026-03-01 16:00", -0.05), hl_funding("BTC", "2026-03-02 00:00", 0.08)]
    return {
        "venue": "hyperliquid", "auth": HL_USER,
        "add": {"exchange": "hyperliquid", "label": "HL wallet", "key": HL_USER.upper().replace("0X", "0x")},
        "objects": {"role": {"role": "user"},
                    "clearinghouse": {"marginSummary": {"accountValue": "2500.0"}, "assetPositions": []}},
        "tables": {"fills": fills, "funding": funding, "open_orders": []},
    }


# ---------------------------------------------------------------- history files (Binance export)

def files():
    os.makedirs(os.path.join(HERE, "files"), exist_ok=True)
    trades = [
        "Time(UTC),Symbol,Side,Position Side,Price,Quantity,Fee,Fee Coin,Realized Profit,Maker,Order Id,Trade Id",
        "2025-08-04 09:15:00,BTCUSDT,BUY,BOTH,114200.0,0.020,1.142,USDT,0,false,9100001,81000001",
        "2025-08-04 13:40:00,BTCUSDT,SELL,BOTH,114900.0,0.020,0.4596,USDT,14.0,true,9100002,81000002",
        "2025-08-06 22:00:00,ETHUSDT,SELL,BOTH,3620.5,1.500,2.715375,USDT,0,false,9100003,81000003",
        "2025-08-07 01:30:00,ETHUSDT,BUY,BOTH,3655.0,1.500,0.0012,BNB,-51.75,false,9100004,81000004",
    ]
    income = [
        "Time(UTC),Symbol,type,Amount,Asset,Transaction ID",
        "2025-08-06 23:59:59,ETHUSDT,FUNDING_FEE,-0.81,USDT,71000001",
        "2025-08-04 12:00:00,BTCUSDT,COMMISSION,-1.142,USDT,71000002",
    ]
    with open(os.path.join(HERE, "files/trade-history-2025-08.csv"), "w") as f:
        f.write("\n".join(trades) + "\n")
    with open(os.path.join(HERE, "files/income-history-2025-08.csv"), "w") as f:
        f.write("\ufeff" + "\n".join(income) + "\n")
    with open(os.path.join(HERE, "files/notes.csv"), "w") as f:
        f.write("Date,Note\n2025-08-04,not a Binance export\n")


# ---------------------------------------------------------------- public data, scenario, live script

def public():
    insts = {"SWAP": [], "FUTURES": []}
    for inst, (v, ccy, settle, kind) in OKX_CT.items():
        insts[kind].append({"instId": inst, "instType": kind, "ctVal": num(v), "ctValCcy": ccy, "settleCcy": settle})
    return {
        "okx_instruments": insts,
        "gate_contracts": [{"name": k, "quanto_multiplier": num(v)} for k, v in GATE_MULT.items()],
        "hl_perp_dexs": [None],
        "candles": {"from": T("2026-01-20 00:00"), "to": T("2026-03-09 02:00"),
                    "base": {"BTC": 97000, "ETH": 3250, "SOL": 192, "DOGE": 0.305, "XRP": 2.38,
                             "PEPE": 0.0000121, "HYPE": 25.4}},
    }


RULES = {
    "max_loss_usd": 50, "max_open_risk_mult": 3, "max_hold_hours": 48, "cooldown_after_win_min": 30,
    "daily_loss_limit_usd": 150, "max_same_direction": 2, "watchlist": ["BTC", "ETH", "SOL", "DOGE", "PEPE"],
    "no_stop_grace_min": 5, "remind_min": 60,
    "enabled": {"no_stop": True, "risk_cap": True, "open_risk": True, "add_loser": True, "long_hold": True,
                "crowded": True, "win_rush": True, "daily_limit": True, "loss_cap": True, "liquidation": True,
                "off_list": True},
    "tz_offset_min": 0, "tz_name": "Asia/Shanghai", "tz_source": "manual", "alert_lang": "en",
    "push_orders": True, "note_prompts": True, "daily_report": True, "report_at": "23:55",
}

CUSTOM_RULE = """export default { name: "Two losses in a row", check(ctx) {
  const last = ctx.trades.slice(-2);
  if (last.length === 2 && last.every(t => t.net < 0))
    for (const p of ctx.positions) ctx.alert(`after two losses: ${p.symbol}`, { key: String(p.openedAt) });
} }"""


def scenario():
    feb1, mar1 = T("2026-01-31 16:00"), T("2026-02-28 16:00")
    return {
        "clock": {"setup": T("2026-03-09 01:55"), "sync": T("2026-03-09 02:00"),
                  "bench": [T("2026-03-09 03:00"), T("2026-03-09 03:05"), T("2026-03-09 03:10")],
                  "end": T("2026-03-12 02:00")},
        "rules": RULES,
        "accounts": ["1-okx.json", "2-binance-pm.json", "3-binance-um.json", "4-bybit.json", "5-gate.json",
                     "6-hyperliquid.json"],
        "imports": [{"account": 2, "files": ["files/trade-history-2025-08.csv",
                                             "files/income-history-2025-08.csv", "files/notes.csv"]}],
        "views": [
            {"name": "trips-tz0", "uri": "/api/trips?tz=0"},
            {"name": "trips-tz480", "uri": "/api/trips?tz=480"},
            {"name": "dashboard-tz0", "uri": "/api/dashboard?tz=0"},
            {"name": "dashboard-tz480", "uri": "/api/dashboard?tz=480"},
            {"name": "dashboard-tz-300", "uri": "/api/dashboard?tz=-300"},
            {"name": "dashboard-account-4", "uri": "/api/dashboard?tz=480&account=4"},
            {"name": "dashboard-february", "uri": f"/api/dashboard?tz=480&from={feb1}&to={mar1}"},
            {"name": "rules", "uri": "/api/settings/rules"},
        ],
        "trial": {"start_ms": feb1, "end_ms": T("2026-03-31 15:59:59"), "target_trades": 40, "accounts": [],
                  "settings": {"stop_grace_min": 5, "min_profit_factor": 1.3, "max_taker_share": 0.5,
                               "min_trades": 15, "equity_floor_usd": 5000}},
        "custom_rule": CUSTOM_RULE,
    }


def okx_live_pos(cts, avg, mark, ctime, algos=()):
    qty = cts * 0.01
    return {"instType": "SWAP", "instId": "BTC-USDT-SWAP", "pos": num(cts), "posSide": "long", "avgPx": num(avg),
            "markPx": num(mark), "last": num(mark), "notionalUsd": num(qty * mark), "upl": num(qty * (mark - avg)),
            "cTime": str(T(ctime)), "lever": "10", "liqPx": "89000", "closeOrderAlgo": list(algos), "mgnMode": "cross"}


def okx_sl(px, sz):
    return {"instId": "BTC-USDT-SWAP", "ordType": "conditional", "side": "sell", "posSide": "long",
            "slTriggerPx": num(px), "sz": num(sz), "closeFraction": "", "algoId": f"a-{px}"}


def live():
    hl_open = hl_fill("ETH", "2026-03-09 14:50", "A", 2, 3300, "Open Short")
    hl_liq = hl_fill("ETH", "2026-03-09 16:08", "B", 2, 3560, "Close Short", -520, liq=True)
    by_book, by_log, by_exec = Book(), [], []
    by_trades(by_book, by_log, by_exec, "SOLUSDT", [("2026-03-09 15:10", "Sell", 30, 190, False)])
    by_open = (list(by_log), list(by_exec))
    by_trades(by_book, by_log, by_exec, "SOLUSDT", [("2026-03-09 16:01", "Buy", 30, 195.3, False)])
    by_close = (by_log[1:], by_exec[1:])
    bn_book, xrp_rows, xrp_income = Book(), [], []
    bn_trades(bn_book, xrp_rows, xrp_income, "XRPUSDT", [("2026-03-09 14:00", "BUY", 2000, 2.40, False)])
    xrp_open = (list(xrp_rows), list(xrp_income))
    bn_trades(bn_book, xrp_rows, xrp_income, "XRPUSDT", [("2026-03-09 15:58", "SELL", 2000, 2.4125, False)])
    xrp_close = (xrp_rows[1:], xrp_income[1:])
    um_book, sol_rows, sol_income = Book(), [], []
    bn_trades(um_book, sol_rows, sol_income, "SOLUSDT", [("2026-03-09 13:20", "BUY", 10, 188, False)], "LONG")
    sol_open = (list(sol_rows), list(sol_income))
    bn_trades(um_book, sol_rows, sol_income, "SOLUSDT", [("2026-03-09 17:25", "SELL", 10, 184.7, False)], "LONG")
    sol_close = (sol_rows[1:], sol_income[1:])
    okx_add, okx_close = okx_position("7011", "BTC-USDT-SWAP", "long", [
        ("2026-03-09 15:38", "buy", 10, 98000, False, "o130"),
        ("2026-03-09 15:51", "buy", 5, 97400, True, "o131"),
        ("2026-03-11 17:55", "sell", 15, 98600, False, "o132")], funding=-2.6)
    doge_trades = []
    doge = gate_trades(doge_trades, "DOGE_USDT", [("2026-03-09 16:20", 3000, 0.30, False),
                                                  ("2026-03-11 17:40", -3000, 0.2896, False)])
    doge_closes = []
    gate_close(doge_closes, "DOGE_USDT", "long", "2026-03-09 16:20", "2026-03-11 17:40", doge)

    xrp_pos = {"symbol": "XRPUSDT", "positionAmt": "2000", "entryPrice": "2.4", "markPrice": "2.41",
               "unRealizedProfit": "20", "liquidationPrice": "1.9", "leverage": "5", "positionSide": "BOTH",
               "notional": "4820"}
    xrp_stop = {"symbol": "XRPUSDT", "orderId": 8800001, "side": "SELL", "positionSide": "BOTH",
                "type": "STOP_MARKET", "price": "0", "origQty": "0", "stopPrice": "2.3", "closePosition": True,
                "reduceOnly": True}
    sol_pos = {"symbol": "SOLUSDT", "positionAmt": "10", "entryPrice": "188", "markPrice": "189.5",
               "unRealizedProfit": "15", "liquidationPrice": "150", "leverage": "5", "positionSide": "LONG",
               "notional": "1895"}
    sol_algo = {"algoId": 55001, "symbol": "SOLUSDT", "side": "SELL", "positionSide": "LONG",
                "orderType": "STOP_MARKET", "triggerPrice": "185", "quantity": "10", "closePosition": False}
    by_pos = {"symbol": "SOLUSDT", "side": "Sell", "size": "30", "avgPrice": "190", "markPrice": "189.5",
              "positionValue": "5685", "unrealisedPnl": "15", "stopLoss": "195", "openTime": str(T("2026-03-09 15:10")),
              "settleCoin": "USDT", "positionIdx": 0, "leverage": "10", "liqPrice": "210"}
    hl_state = lambda mark: {"marginSummary": {"accountValue": "2400"}, "assetPositions": [{"position": {
        "coin": "ETH", "szi": "-2", "entryPx": "3300", "positionValue": num(2 * mark),
        "unrealizedPnl": num(2 * (3300 - mark)), "leverage": {"type": "cross", "value": 10},
        "liquidationPx": "3600"}}]}
    hl_orders = [
        {"coin": "ETH", "side": "B", "isTrigger": True, "triggerPx": "3350", "sz": "1", "reduceOnly": True,
         "isPositionTpsl": False, "limitPx": "3360", "oid": 66001, "orderType": "Stop Market"},
        {"coin": "ETH", "side": "B", "isTrigger": False, "triggerPx": "0", "sz": "0.5", "reduceOnly": False,
         "isPositionTpsl": False, "limitPx": "3200", "oid": 66002, "orderType": "Limit"},
    ]
    gate_pos = {"contract": "DOGE_USDT", "size": 3000, "mode": "single", "entry_price": "0.3", "mark_price": "0.2995",
                "unrealised_pnl": "-15", "value": "8985", "leverage": "0", "cross_leverage_limit": "10",
                "liq_price": "0.21", "open_time": T("2026-03-09 16:20") // 1000}
    gate_stop = {"id": 4401, "order_type": "close-long-position",
                 "initial": {"contract": "DOGE_USDT", "size": 0, "price": "0", "close": True},
                 "trigger": {"price": "0.29", "rule": 2}}

    def okx_order_msg(state, px, sz, filled, t):
        return {"arg": {"channel": "orders", "instType": "SWAP"}, "data": [{
            "instId": "BTC-USDT-SWAP", "ordId": "o131", "side": "buy", "ordType": "limit", "px": px, "sz": sz,
            "accFillSz": filled, "avgPx": px if filled != "0" else "", "state": state, "reduceOnly": "false",
            "pnl": "0", "category": "normal", "uTime": str(T(t))}]}

    steps = [
        {"name": "open-no-stop", "clock": T("2026-03-09 15:40"), "accounts": {
            "1": {"set": {"positions": [okx_live_pos(10, 98000, 97900, "2026-03-09 15:38")],
                          "orders_pending": [{"instId": "BTC-USDT-SWAP", "ordId": "o131", "side": "buy",
                                              "posSide": "long", "px": "97400", "sz": "5", "ordType": "limit",
                                              "reduceOnly": "false"}],
                          "bills": [{"billId": "990001", "instType": "SWAP", "type": "2", "pnl": "12", "fee": "-1.5",
                                     "balChg": "10.5", "ts": str(T("2026-03-09 03:00"))},
                                    {"billId": "990002", "instType": "SWAP", "type": "8", "pnl": "0", "fee": "0",
                                     "balChg": "-0.8", "ts": str(T("2026-03-09 08:00"))},
                                    {"billId": "990003", "instType": "SPOT", "type": "2", "pnl": "99", "fee": "0",
                                     "balChg": "99", "ts": str(T("2026-03-09 09:00"))}],
                          "balance": [{"totalEq": "5230.5"}]}},
            "2": {"set": {"position_risk": [xrp_pos], "open_orders": [xrp_stop]},
                  "append": {"user_trades": xrp_open[0], "income": xrp_open[1]}},
            "3": {"set": {"position_risk": [sol_pos], "algo_orders": [sol_algo]},
                  "append": {"user_trades": sol_open[0], "income": sol_open[1]}},
            "4": {"set": {"positions": [by_pos]},
                  "append": {"transaction_log": by_open[0], "executions": by_open[1]}},
            "6": {"set": {"clearinghouse": hl_state(3290), "open_orders": hl_orders},
                  "append": {"fills": [hl_open]}},
        }},
        {"name": "grace-passed", "clock": T("2026-03-09 15:47"), "accounts": {
            "1": {"set": {"positions": [okx_live_pos(10, 98000, 97800, "2026-03-09 15:38")],
                          "balance": [{"totalEq": "4800"}]}},
            "6": {"set": {"clearinghouse": hl_state(3310)}},
        }, "stream": [
            {"account": 4, "raw": {"topic": "order", "data": [{
                "symbol": "SOLUSDT", "orderId": "by-live-1", "side": "Buy", "orderStatus": "New",
                "orderType": "Limit", "price": "185", "qty": "10", "cumExecQty": "0", "avgPrice": "",
                "reduceOnly": True, "closedPnl": "0", "createType": "CreateByUser",
                "updatedTime": str(T("2026-03-09 15:46")), "stopOrderType": ""}]}},
            {"account": 4, "raw": {"topic": "position", "data": [{}]}},
        ]},
        {"name": "add-and-stop", "clock": T("2026-03-09 15:52"), "accounts": {
            "1": {"set": {"positions": [okx_live_pos(15, 97800, 97300, "2026-03-09 15:38")],
                          "algo_pending": [okx_sl(97000, 15)], "orders_pending": []}},
        }, "stream": [
            {"account": 1, "raw": okx_order_msg("filled", "97400", "5", "5", "2026-03-09 15:51")},
            {"account": 1, "raw": {"arg": {"channel": "orders-algo"}, "data": [{"algoId": "a-97000"}]}},
            {"account": 2, "raw": {"e": "ORDER_TRADE_UPDATE", "E": T("2026-03-09 15:51:30"), "T": T("2026-03-09 15:51:30"),
                                   "o": {"s": "XRPUSDT", "c": "web_1", "S": "SELL", "o": "LIMIT", "q": "2000",
                                         "p": "2.5", "ap": "0", "X": "NEW", "i": 8800002, "z": "0", "R": True,
                                         "rp": "0"}}},
        ]},
        {"name": "midnight-loss", "clock": T("2026-03-09 16:02"), "accounts": {
            "1": {"set": {"positions": [okx_live_pos(15, 97800, 97700, "2026-03-09 15:38")],
                          "algo_pending": [okx_sl(97500, 15)]}},
            "4": {"set": {"positions": []},
                  "append": {"transaction_log": by_close[0], "executions": by_close[1],
                             "closed_pnl": [{"symbol": "SOLUSDT", "closedPnl": num(-30 * 5.3 - 0.0005 * 30 * 195.3),
                                             "updatedTime": str(T("2026-03-09 16:01")), "execType": "Trade",
                                             "side": "Buy", "qty": "30"}]}},
        }},
        {"name": "liquidation", "clock": T("2026-03-09 16:10"), "accounts": {
            "6": {"set": {"clearinghouse": {"marginSummary": {"accountValue": "1880"}, "assetPositions": []},
                          "open_orders": []},
                  "append": {"fills": [hl_liq]}},
            "2": {"set": {"position_risk": [], "open_orders": []},
                  "append": {"user_trades": xrp_close[0], "income": xrp_close[1]}},
        }, "stream": [
            {"account": 6, "raw": {"channel": "user", "data": {"fills": [hl_liq]}}},
            {"account": 6, "raw": {"channel": "user", "data": {"fills": [hl_liq]}}},
            {"account": 1, "raw": {"arg": {"channel": "liquidation-warning"},
                                   "data": [{"instId": "BTC-USDT-SWAP", "markPx": "97700", "liqPx": "89000"}]}},
            {"account": 2, "raw": {"e": "riskLevelChange", "E": T("2026-03-09 16:09"), "s": "MARGIN_CALL"}},
            {"account": 2, "raw": {"e": "riskLevelChange", "E": T("2026-03-09 16:09"), "s": "NORMAL"}},
        ]},
        {"name": "rush-and-crowd", "clock": T("2026-03-09 16:25"), "accounts": {
            "5": {"set": {"positions": [gate_pos], "price_orders": [gate_stop]},
                  "append": {"my_trades": doge_trades[:1],
                             "account_book": [{"time": T("2026-03-09 16:20") / 1000, "type": "fee",
                                               "change": num(-0.0005 * 9000), "text": "DOGE_USDT"}]}},
        }, "stream": [
            {"account": 5, "raw": {"channel": "futures.orders", "event": "update", "time": T("2026-03-09 16:20") // 1000,
                                   "result": [{"contract": "DOGE_USDT", "id": 4402, "size": 3000, "left": 0,
                                               "price": "0", "fill_price": "0.3", "status": "finished",
                                               "finish_as": "filled", "is_reduce_only": False,
                                               "update_time": T("2026-03-09 16:20"), "create_time_ms": T("2026-03-09 16:20"),
                                               "is_liq": False}]}},
        ]},
        {"name": "lang-zh", "clock": T("2026-03-09 17:30"), "rules": dict(RULES, alert_lang="zh"), "accounts": {
            "3": {"set": {"position_risk": [], "algo_orders": []},
                  "append": {"user_trades": sol_close[0], "income": sol_close[1]}},
            "5": {"set": {"positions": [dict(gate_pos, mark_price="0.296", unrealised_pnl="-120", value="8880")]}},
        }, "stream": [
            {"account": 6, "raw": {"channel": "orderUpdates", "data": [{"status": "canceled", "statusTimestamp": T("2026-03-09 17:29"),
                                                                        "order": {"coin": "ETH", "side": "B", "limitPx": "3200",
                                                                                  "sz": "0.5", "origSz": "0.5", "oid": 66002,
                                                                                  "reduceOnly": False}}]}},
            {"account": 3, "raw": {"e": "listenKeyExpired", "E": T("2026-03-09 17:29")}},
        ]},
        {"name": "two-days-later", "clock": T("2026-03-11 16:00"), "accounts": {
            "1": {"set": {"positions": [okx_live_pos(15, 97800, 98200, "2026-03-09 15:38")], "bills": [],
                          "balance": [{"totalEq": "4950"}]}},
            "5": {"set": {"positions": [dict(gate_pos, mark_price="0.2985", unrealised_pnl="-45", value="8955")]}},
        }, "api": ["/api/report"]},
        {"name": "closes", "clock": T("2026-03-11 18:00"), "accounts": {
            "1": {"set": {"positions": [], "algo_pending": [], "balance": [{"totalEq": "5160"}]},
                  "append": {"positions_history": [okx_add], "fills_history": okx_close}},
            "5": {"set": {"positions": [], "price_orders": []},
                  "append": {"position_close": doge_closes, "my_trades": doge_trades[1:]}},
        }, "api": ["/api/report", "/api/dashboard?tz=480"]},
    ]
    return {"steps": steps}


if __name__ == "__main__":
    os.makedirs(os.path.join(HERE, "accounts"), exist_ok=True)
    for name, acc in [("1-okx.json", okx_account()), ("2-binance-pm.json", binance_pm()),
                      ("3-binance-um.json", binance_um()), ("4-bybit.json", bybit()),
                      ("5-gate.json", gate()), ("6-hyperliquid.json", hyperliquid())]:
        dump(os.path.join("accounts", name), acc)
    files()
    dump("public.json", public())
    dump("scenario.json", scenario())
    dump("live.json", live())
