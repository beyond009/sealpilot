# python-stats: a process plugin in Python

The smallest useful process plugin: no dependencies beyond the Python 3
standard library. It reads your closed trades, writes a summary (trades, win
rate, net PnL, fees) to its KV store, and updates it whenever a trade closes.

- `plugin.toml`: the manifest (`kind = "process"`, `read:trades`,
  `route:api`, `route:hook`, listens to `trade.closed@1`);
- `process.toml`: how the kernel starts it;
- `stats.py`: the program.

## Run it

Process plugins need developer mode (Plugins → Installed → Developer mode).

**Started by SealPilot.** Copy this directory to
`<data dir>/plugins/process/python-stats/`, turn developer mode off and on (or
restart), then turn the plugin on. The kernel starts `python3 stats.py` with
`SEALPILOT_RPC_URL`, `SEALPILOT_TOKEN` and `SEALPILOT_WEBHOOK_URL` set, and
stops it when the plugin is turned off.

**Started by you.** On the Plugins page, under Process plugins, paste
`plugin.toml` and the webhook `http://127.0.0.1:8765/`. Copy the token (it is
shown once), turn the plugin on, then:

```sh
SEALPILOT_RPC_URL=http://127.0.0.1:8080/api/kernel/process/acme.pystats/rpc \
SEALPILOT_TOKEN=spp_... python3 stats.py
```

Its routes, forwarded by the kernel to the webhook:

```sh
# Signed in (the session cookie):
curl -b 'sealpilot_session=...' http://127.0.0.1:8080/api/p/acme.pystats/summary
# With the hook token (Plugins → the plugin → Hook token):
curl -X POST -H 'Authorization: Bearer <hook token>' http://127.0.0.1:8080/hook/acme.pystats/recompute
```

Try a call the manifest does not grant, for example
`call("notify.send", {"title": "hi"})`. It fails with code `-32001`,
`data.needed = "notify:send"`, and the denial shows in the plugin's audit log.

The protocol is described in
[docs/plugins/process-protocol.md](../../docs/plugins/process-protocol.md).
