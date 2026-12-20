# Testing

| what | command | where |
| --- | --- | --- |
| Rust unit and integration tests | `cargo test --workspace` | `crates/*`, `plugins/*` |
| Golden tests (fixtures must not change) | `cargo test -p sealpilot golden` | `crates/sealpilot` |
| Web unit tests | `cd web && npm test` | `web/src/**/*.test.ts`, `web/packages` |
| Browser end-to-end tests | `cd web && npm run e2e` | `web/e2e` |

## Browser end-to-end tests (Playwright)

Two targets, each with its own config:

- **demo** (`e2e/demo.config.ts`): the demo build (`npm run build:demo`) served by `vite preview`. No server, no Rust:
  the mock API in `web/src/demo` answers in the browser. Fast; runs on every pull request and push. It covers:
  - every top-level page in both languages, light and dark, at 1300 and 390 px, with no console error or uncaught
    exception, no `undefined`/`NaN` in the text, and no sideways scroll at 390 px;
  - layout shift on the first load of the main pages: CLS must stay under 0.1;
  - the flows: Live with positions, the add-account form's checks, the key-check banner (`?keycheck=unsafe`), Rules
    edit and save, Channels add/test/remove, Plugins on/off, the Market install with its permissions dialog (the example
    listing, `?market=preview`), the Market's "not public yet" state (the demo's default), the AI chat stream (text appears before the final answer;
    Stop keeps what arrived), the Trades filters, the Dashboard and the Trial;
  - visual snapshots of a few key screens (`e2e/demo/visual.spec.ts`).
- **server** (`e2e/server.config.ts`): the real debug binary. `e2e/server/global-setup.ts` starts it on a temporary
  data directory and a free port with a fresh master key, reads the first-run setup token from its log, and starts a
  mock HTTP server on another loopback port. The `setup` project goes through first-run setup, a wrong token and a
  short password, logout and login, in the UI, and leaves the session for the rest. Runs on pushes to `main`.
  - The `exchange` project runs last, against a mock Bybit account the mock server plays
    (`e2e/server/bybit-mock.ts`): a key that can trade is refused with the reason and Bybit's advice, a read-only key
    is added and passes its key check, the first sync brings three fills and a closed trade, and an open position
    without a stop shows on Live and raises the no-stop alert.
  - For that the binary is built with the **test-only cargo feature `e2e-mock`**
    (`cargo build -p sealpilot --features e2e-mock`). With it, and `SEALPILOT_E2E_EXCHANGE_URL=http://127.0.0.1:<port>`
    (global-setup sets it), the Bybit adapter sends its requests to that address directly instead of through the
    kernel's egress guard, which refuses loopback on purpose, and opens no stream. Keys are still sealed and signed by
    the vault. Without the feature the variable does nothing. Release builds never turn the feature on: release.yml
    and the Dockerfile fail if the binary contains the variable's name (`plugins/exchange-common/src/e2e_mock.rs`).

### Scripts (in `web/`)

| script | does |
| --- | --- |
| `npm run e2e` | both targets |
| `npm run e2e:demo` | builds the demo, runs the demo target |
| `npm run e2e:server` | builds the web app and the server binary (it embeds `web/dist`), runs the server target |
| `npm run e2e:update` | builds the demo and rewrites the visual baselines |
| `npm run typecheck:e2e` | type-checks `web/e2e` |

Extra arguments go after `--` with `npx playwright test -c e2e/demo.config.ts …` directly, e.g. `-g Trades`,
`--ui`, `--headed` or `--repeat-each 5` to look for flakiness.

### The browser

`E2E_CHROMIUM=/usr/bin/chromium` runs a system Chromium. Without it Playwright's own Chromium is used
(`npx playwright install chromium`); outside CI, when that is not installed and `/usr/bin/chromium` exists, the system
one is picked up. CI always uses Playwright's Chromium, cached between runs.

Other knobs: `E2E_DEMO_PORT` (default 4317) for the demo's preview server, `E2E_SERVER_BIN` for a server binary other
than `target/debug/sealpilot`.

### Determinism and the visual baselines

The demo's data is seeded (`web/src/demo/data.ts`). Demo tests also start the page clock at a fixed time
(`DEMO_NOW` in `e2e/fixtures.ts`), replace `Math.random` with a seeded generator, and run in the `UTC` time zone with
an `en-US` locale. Screenshots freeze the clock completely, prefer reduced motion, disable CSS animations, hide the
caret, toasts and the route progress bar, and wait for the web fonts.

Baselines live in `web/e2e/demo/__screenshots__/` and exist for the demo target only (the server's screens depend on
its state). They are compared with a tolerance (`maxDiffPixelRatio` 0.02, per-pixel `threshold` 0.25) so that small
anti-aliasing differences between machines pass. After an intended UI change, run `npm run e2e:update`, look at the
new images, and commit them with the change. If CI's renderer drifts from your machine's, run the e2e workflow by hand
with *update_snapshots* checked: it uploads baselines rendered on the CI runner as the `e2e-visual-baselines`
artifact, to commit in their place.

### When a test fails

Traces and screenshots of failed tests are kept in `web/test-results/` (CI uploads them, with the HTML report, as
the `e2e-demo-results` / `e2e-server-results` artifacts). Open a trace with
`npx playwright show-trace web/test-results/<test>/trace.zip`. The server target also writes the server's log to
`web/test-results/server.log`.

### What the server target cannot cover

A release server has no setting that points exchanges or message services at a test address, and its egress guard
(`crates/kernel/src/egress.rs`) refuses loopback and private addresses on purpose: a key or a message must never be
sent to a local service by mistake. The one bypass is the test-only `e2e-mock` feature above: it covers Bybit only,
accepts only `http://127.0.0.1:<port>`, and is never compiled into a release. Beyond it, the server target stops
where a real exchange or message service would be needed:

- accounts: the add form's checks, and the Bybit flows on the mock (`exchange.spec.ts`); other exchanges are covered
  by the Rust tests on recorded responses;
- channels: saving tests the channel first; the test asserts that an SMTP server on 127.0.0.1 (the mock) is refused
  and nothing is saved or sent;
- AI: a model address on 127.0.0.1 is refused before any key leaves;
- Market: the plugin index address may be loopback (for a local index), so that one call does reach the mock; the
  test checks the request arrived and the tab reports the 404. With the official index the tab shows "not public yet".
  That one check contacts the official index URL (or fails offline, which the tab reports the same way);
- the `server` project runs with no exchange account: Live, Dashboard, Trades and Trial are checked for their empty
  states there; the `exchange` project then checks Live and Trades with the mock account's data, and the demo target
  covers the rest of those screens with data.
