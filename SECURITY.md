# Security policy

SealPilot holds exchange API keys and a complete trading record, so we take reports seriously.

## Reporting a vulnerability

Report privately through **GitHub Security Advisories**: on the repository page, open
**Security → Report a vulnerability**. Do not open a public issue, pull request or discussion for a vulnerability.

Please include the affected version or commit, the steps to reproduce, and the impact you expect. We aim to
acknowledge a report within 7 days and to agree on a disclosure date with you once a fix is ready. We credit reporters
in the advisory unless you ask us not to.

There is no bug bounty.

## Supported versions

SealPilot is in early development. Fixes go to the latest commit on `main`; there are no maintained release branches.

## Scope

In scope:

- The server (`crates/`), the built-in plugins (`plugins/`) and the web app (`web/`).
- Anything that lets a key with trade, transfer or withdrawal permission be accepted, or lets SealPilot place,
  change or cancel an order.
- Disclosure of sealed secrets (exchange keys, channel tokens, model keys, the master key), or of account labels or
  secrets to a model provider despite the privacy filter.
- Authentication and session issues, CSRF, XSS, and bypasses of the Content-Security-Policy.
- **Plugin sandbox escapes**: a WASM plugin calling a host function it was not granted, reaching a host outside its
  `net` list or a private address, reading another plugin's storage, escaping the memory or time limits in a way
  that harms the host, or a plugin's browser part breaking out of its iframe, reaching the network or the session,
  or performing a bridge operation outside its manifest.
- The package pipeline: installing a `.spx` with a bad signature, hash or manifest, a downgrade or rollback attack,
  or ignoring a revocation.
- `sp-plugin` and the marketplace CI template in `market/`, where a submitted plugin could subvert the checks.

Out of scope:

- Process plugins (`kind = "process"`): they run as ordinary programs in developer mode and are not sandboxed by
  design. Bugs in the JSON-RPC permission checks are in scope; what the program itself can do on your server is not.
- Problems that need an attacker who already has the admin password, the master key or shell access to the server.
- A malicious plugin listed in the marketplace: report it to the marketplace repository (see its `docs/security.md`).
- Missing hardening headers without a demonstrated impact, rate limits on the demo site, and reports from automated
  scanners without a working proof of concept.
- The public demo at app.sealpilot.org runs entirely in the browser on made-up data; it has no server-side state.
