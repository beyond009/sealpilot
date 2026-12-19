# Process plugin protocol

A process plugin (`kind = "process"`) is a program outside SealPilot, in any
language, that talks JSON-RPC 2.0 over HTTP. It can do what a WASM plugin can
do, with the same permission checks. Unlike a WASM plugin it is not
sandboxed: it runs as an ordinary program with whatever access its user has.
That is why process plugins exist **only in developer mode** and are never
listed in the marketplace.

A minimal example, with an event listener, a browser rpc method and both kinds
of HTTP route, is in [`plugins-examples/python-stats/`](../../plugins-examples/python-stats/).

## 1. Register

Turn on developer mode (Plugins → Installed → Developer mode). Then either:

**A. A command the kernel starts.** Put a directory under
`<data dir>/plugins/process/<name>/` with:

- `plugin.toml`: the manifest, with `kind = "process"`;
- `process.toml`:

  ```toml
  command = ["python3", "stats.py"]          # argv; runs in this directory
  webhook = "http://127.0.0.1:8765/"          # optional, see section 4
  ```

The kernel starts the command when the plugin is enabled and stops it
(SIGKILL) when the plugin is disabled, uninstalled, or developer mode is
turned off. Its stdout and stderr go to the SealPilot log, tagged with the
plugin id. Commands can be set only through files on the server. The web page
cannot set them, so a stolen browser session cannot run programs.

The process gets a clean environment. The app's environment (which holds the
master key) is not passed on. It gets only these variables:

| variable | value |
|---|---|
| `SEALPILOT_PLUGIN_ID` | the plugin id |
| `SEALPILOT_RPC_URL` | `http://127.0.0.1:<port>/api/kernel/process/<id>/rpc` |
| `SEALPILOT_TOKEN` | a fresh token, new at every start |
| `SEALPILOT_WEBHOOK_URL` | the `webhook` from `process.toml`, if set |
| `PATH`, `HOME`, `LANG` | as usual |

**B. A program you start yourself.** On the plugin page, open "Process
plugins", paste the manifest, and optionally give the webhook URL the program
listens on. The token is shown **once**. Pass it to your program, for example
in an environment variable. The RPC URL is shown next to it.

Either way, the plugin is registered turned off. Turn it on in the plugin list
like any other plugin. Calls are refused until it is running.

## 2. The manifest

The same format as every plugin (RFC 0001, section 4), with `kind = "process"`:

```toml
id = "acme.pystats"
name = { zh = "Python 统计", en = "Python stats" }
version = "0.1.0"
api = "1"
kind = "process"
default = "off"

[permissions]
read = ["trades"]

[events]
listen = ["trade.closed@1"]
```

The permissions are the plugin's grants. The kernel shows them in the plugin
list and enforces them on every call. Reserved id prefixes (`ai.`, `exchange.`,
`rules.`, and so on) are refused.

## 3. Calling the kernel

```
POST <SEALPILOT_RPC_URL>
Authorization: Bearer <token>
Content-Type: application/json

{"jsonrpc": "2.0", "id": 1, "method": "trades.query", "params": {"limit": 100}}
```

- One request, or a batch: an array of 1 to 32 requests.
- A request without `id` is a notification: it runs, and no answer is sent
  for it.
- The body is at most 2 MiB. Each plugin can make at most 600 calls a minute.
- HTTP status:
  - `401`: the token is missing or wrong, or was rotated or revoked;
  - `409`: the plugin is not running (turn it on);
  - `200`: everything else, including JSON-RPC errors;
  - `204`: only notifications were sent.

### Methods

Each method runs the same checks as the matching WASM host import (the code is
shared: `sealpilot_wasm_host::checks`). The kernel facility behind it then
checks the grant a second time.

| method | params | result | needs |
|---|---|---|---|
| `plugin.info` | none | `{id, version, permissions, listen, emit}` | none |
| `log` | `{level?: "trace"\|"debug"\|"info"\|"warn"\|"error", message}` | `null` | none |
| `clock.now` | none | Unix ms | none |
| `kv.get` | `{key}` | the string, `{"base64": …}` for binary values, or `null` | none |
| `kv.set` | `{key, value}` (a string) | `null` | none |
| `kv.remove` | `{key}` | `null` | none |
| `kv.list` | `{prefix?}` | `[key, …]` | none |
| `trades.query` | `{accounts?, inst?, base?, dir?: "long"\|"short", from_ms?, to_ms?, limit?}` | closed round trips, newest first | `read:trades` (or `read:trades{accounts=[…]}`) |
| `trades.fills` | same | fills | same |
| `http.fetch` | `{method?, url, headers?: [[name, value]], body? \| body_base64?}` | `{status, headers, body \| body_base64}` | `net:<host>` |
| `vault.sign` | `{reference: "exchange:<account>", hmac_sha256 \| ed25519: base64 \| eip712: object}` | `{signature: base64}` | `secrets:sign:exchange` |
| `llm.complete` | `{messages: [{role, content}], max_tokens?, temperature?, purpose?}` | `{text, model, input_tokens, output_tokens}` | `llm:use` |
| `notify.send` | `{title, body?, severity?: "info"\|"warn"\|"critical", link?, tag?}` | `null` | `notify:send` |
| `events.emit` | `{name, version, payload}` | `null` | the event in `[events] emit` |

Limits are the WASM host's defaults:

- KV keys are at most 256 bytes and values at most 64 KiB.
- HTTP bodies are at most 1 MiB, with at most 64 headers. `Host`,
  `Content-Length` and other hop-by-hop headers cannot be set.
- `http.fetch` uses https only, to a host name (not an IP address), with no
  credentials in the URL.
- A query returns at most 10 000 rows.

The kernel's own checks apply on top:

- egress to private networks is refused;
- account labels are stripped from model prompts;
- notifications are rate-limited.

### Errors

| code | meaning |
|---|---|
| `-32700` | the body is not JSON |
| `-32600` | not a JSON-RPC 2.0 request |
| `-32601` | no such method |
| `-32602` | bad params (`message` says which) |
| `-32603` | internal error |
| `-32001` | **denied**: `data = {needed, action}`, for example `{"needed": "notify:send", "action": "notify.send"}` |
| `-32002` | a limit was hit |
| `-32003` | unavailable: an upstream failed, or the service is not set up |
| `-32004` | not found |

Every denied call is written to the plugin's audit log (Plugins → the plugin →
Audit). A WASM plugin's call is trapped and counted as a failure. A process
cannot be trapped, so its denied call gets an error instead.

## 4. Calls from the kernel (webhook)

If the plugin has a webhook, the kernel POSTs to it. The webhook must be on
the same machine: `http://127.0.0.1:<port>/…` or `http://[::1]:<port>/…`.
Use an IP address, not a host name. Redirects are not followed, and each push
times out after 10 s.

Every push is signed:

```
X-SealPilot-Signature: sha256=<hex HMAC-SHA256 of the raw body>
X-SealPilot-Plugin: <id>
```

The HMAC key is the hex sha256 of the plugin's current token, as ASCII. For
example, in Python:

```python
key = hashlib.sha256(token.encode()).hexdigest().encode()
ok = hmac.compare_digest(sig, "sha256=" + hmac.new(key, body, hashlib.sha256).hexdigest())
```

Reject pushes whose signature does not match.

**Events.** The kernel sends each event in `[events] listen` as a
notification. No answer is expected; reply `200`.

```json
{"jsonrpc": "2.0", "method": "event",
 "params": {"name": "trade.closed", "version": 1, "ts_ms": 1766102400000, "payload": {…}}}
```

**Browser rpc.** A method in `[client] remote` (which needs `routes = ["api"]`)
is forwarded as a request named `rpc.<method>`. Answer it with a JSON-RPC
response. Its `result` goes back to the browser.

```json
{"jsonrpc": "2.0", "id": 1, "method": "rpc.summary", "params": {…}}
```

**HTTP routes.** With `routes = ["api"]` (`route:api`) the plugin gets
`/api/p/<id>/…`, and with `routes = ["hook"]` (`route:hook`) it gets
`/hook/<id>/…`, exactly as a WASM plugin does: the kernel mounts them when the
plugin is turned on and removes them when it is turned off. Without the
permission nothing is mounted (`404`). The kernel checks each request before
it reaches the process:

- `/api/p/<id>/…`: the owner's session (`401` without it). The body is at most
  1 MiB (`413`).
- `/hook/<id>/…`: the plugin's hook token (Plugins → the plugin → Hook token),
  sent as `Authorization: Bearer <token>` or a `token` query parameter (`401`
  without it); a body of at most 64 KiB (`413`); at most 120 requests an hour
  (`429`, with `Retry-After`).

The session cookie, the `Authorization` header and the hook's `token` query
parameter are removed. The request is then forwarded to the webhook, signed
like every push, as a request named `route.handle`:

```json
{"jsonrpc": "2.0", "id": 1, "method": "route.handle",
 "params": {"route": "api", "method": "POST", "path": "/summary", "query": "days=30",
            "headers": [["content-type", "application/json"]],
            "body": "{\"a\": 1}"}}
```

- `route` is `"api"` or `"hook"`;
- `path` is the part after `/api/p/<id>` or `/hook/<id>` (at least `/`);
- `query` is the query string without `?`, or `null`;
- a body that is not UTF-8 comes as `body_base64` instead of `body`.

Answer with a JSON-RPC response whose `result` is the HTTP response:

```json
{"jsonrpc": "2.0", "id": 1, "result":
 {"status": 200, "headers": [["content-type", "application/json"]], "body": "{\"ok\": true}"}}
```

- `status` is 200 to 599 (200 when left out); anything else gives `502`;
- `body` (text) or `body_base64` (bytes), or neither for an empty body;
- `Set-Cookie`, `Content-Security-Policy*`, `Access-Control-*` and
  hop-by-hop headers (`Connection`, `Transfer-Encoding`, `Content-Length`, …)
  are dropped: the app's origin is not the plugin's to configure.

A JSON-RPC error becomes an HTTP error with `{"error": message}`: `-32601` and
`-32004` give `404`, `-32600` and `-32602` give `400`, `-32001` gives `403`,
`-32002` gives `429`, `-32003` gives `503`, and any other code `502`. A process
that does not answer within 10 s, answers with a non-2xx status, or sends a
reply over 2 MiB gives `502`. A plugin with routes but no webhook answers `503`.

## 5. Tokens

- Only the token's sha256 is stored. The token itself is shown once.
- **Rotate** (Plugins → Process plugins → Rotate) issues a new token, and the
  old one stops working at once. For a command plugin, rotating restarts the
  process with a new `SEALPILOT_TOKEN`.
- **Revoke** clears the token. Every call is refused with `401` until a new
  one is issued.
- Turning developer mode off unloads all process plugins. Their registrations
  and data stay. Uninstalling removes the registration, and optionally the
  data.

## 6. Storage

A process plugin has the same namespace as any plugin: KV, settings, and
tables prefixed `p_<id>__`. A command plugin can ship `NNNN_name.sql`
migrations in the directory named by `[storage] migrations`. They run when the
plugin starts, under the same SQL checks as a WASM plugin's.
