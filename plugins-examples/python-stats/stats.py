#!/usr/bin/env python3
"""A minimal SealPilot process plugin: standard library only.

It reads closed trades over JSON-RPC, keeps a summary in its KV store, and
recomputes it when the kernel pushes a `trade.closed` event to its webhook.
It also serves HTTP routes, which the kernel forwards to the same webhook as
`route.handle` requests: `GET /api/p/acme.pystats/summary` (behind the owner's
session) and `POST /hook/acme.pystats/recompute` (behind the hook token).
Protocol: docs/plugins/process-protocol.md.

Started by the kernel (process.toml), it gets SEALPILOT_RPC_URL, SEALPILOT_TOKEN
and SEALPILOT_WEBHOOK_URL from the environment. Started by hand, set them
yourself (the token is shown once when you register the plugin on the page).
"""

import hashlib
import hmac
import json
import os
import sys
import threading
import urllib.request
from base64 import b64decode
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

RPC_URL = os.environ["SEALPILOT_RPC_URL"]
TOKEN = os.environ["SEALPILOT_TOKEN"]
WEBHOOK = os.environ.get("SEALPILOT_WEBHOOK_URL", "http://127.0.0.1:8765/")
# Pushes are signed with HMAC-SHA256 keyed by the hex sha256 of our token.
PUSH_KEY = hashlib.sha256(TOKEN.encode()).hexdigest().encode()

_next_id = 0
_lock = threading.Lock()


class RpcError(Exception):
    def __init__(self, error):
        super().__init__(f"{error.get('code')}: {error.get('message')}")
        self.error = error


def call(method, params=None):
    """One JSON-RPC call to the kernel."""
    global _next_id
    with _lock:
        _next_id += 1
        rid = _next_id
    body = json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}}).encode()
    req = urllib.request.Request(
        RPC_URL,
        data=body,
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=30) as res:
        reply = json.load(res)
    if "error" in reply:
        raise RpcError(reply["error"])
    return reply["result"]


def log(message, level="info"):
    try:
        call("log", {"level": level, "message": message})
    except Exception as e:  # the log must never take the plugin down
        print(f"log failed: {e}", file=sys.stderr)


def summarize():
    trades = call("trades.query", {"limit": 10000})
    wins = sum(1 for t in trades if t["net"] > 0)
    summary = {
        "trades": len(trades),
        "win_rate": round(wins / len(trades), 4) if trades else None,
        "net": round(sum(t["net"] for t in trades), 2),
        "fees": round(sum(t["fee"] for t in trades), 2),
        "updated_ms": call("clock.now"),
    }
    call("kv.set", {"key": "summary", "value": json.dumps(summary)})
    log(f"{summary['trades']} trades, net {summary['net']}")
    return summary


def respond(status, value):
    """A `route.handle` result: an HTTP response with a JSON body."""
    return {
        "status": status,
        "headers": [["content-type", "application/json"]],
        "body": json.dumps(value),
    }


def route(p):
    """One forwarded HTTP request. The kernel already checked the owner's session (route "api") or the hook
    token, body cap and rate limit (route "hook"); cookies, Authorization and the token never reach us."""
    body = p.get("body")
    if body is None and p.get("body_base64"):
        body = b64decode(p["body_base64"]).decode("utf-8", "replace")
    if p["route"] == "api" and p["method"] == "GET" and p["path"] == "/summary":
        return respond(200, json.loads(call("kv.get", {"key": "summary"}) or "null"))
    if p["route"] == "hook" and p["method"] == "POST" and p["path"] == "/recompute":
        return respond(200, summarize())
    return respond(404, {"error": f"no route {p['method']} {p['path']}"})


class Hook(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        want = "sha256=" + hmac.new(PUSH_KEY, body, hashlib.sha256).hexdigest()
        if not hmac.compare_digest(self.headers.get("X-SealPilot-Signature", ""), want):
            self.send_response(401)
            self.end_headers()
            return
        msg = json.loads(body)
        result = None
        if msg.get("method") == "event" and msg["params"]["name"] == "trade.closed":
            # Answer at once; recompute in the background.
            threading.Thread(target=summarize, daemon=True).start()
        elif msg.get("method") == "rpc.summary":
            result = json.loads(call("kv.get", {"key": "summary"}) or "null")
        elif msg.get("method") == "route.handle":
            result = route(msg["params"])
        out = json.dumps({"jsonrpc": "2.0", "id": msg.get("id"), "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def log_message(self, *args):
        pass


def main():
    info = call("plugin.info")
    print(f"{info['id']} {info['version']}: {', '.join(info['permissions'])}")
    try:
        summarize()
    except RpcError as e:
        # A permission the manifest does not grant comes back as -32001 with data.needed.
        print(f"summary failed: {e}", file=sys.stderr)
    u = urlparse(WEBHOOK)
    ThreadingHTTPServer((u.hostname, u.port or 80), Hook).serve_forever()


if __name__ == "__main__":
    main()
