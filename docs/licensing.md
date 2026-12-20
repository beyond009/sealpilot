# Licensing

SealPilot uses two licences: one for the application, one for everything a plugin author builds against.

| Part | Licence | Paths |
| --- | --- | --- |
| **Core**: the server, the kernel, the built-in plugins and the web app | **AGPL-3.0-only** ([LICENSE](../LICENSE)) | `crates/` except the two below, `plugins/`, `web/` except `web/packages/`, `tests/`, `scripts/`, `docs/` except `docs/plugins/` |
| **Plugin SDK side**: what a third-party plugin links, copies or is built with | **Apache-2.0** ([LICENSE-APACHE](../LICENSE-APACHE), and a `LICENSE` in each directory) | `crates/sp-plugin`, `crates/plugin-guest` (the guest SDK, crate `sealpilot-plugin`), `wit/`, `web/packages/plugin-client`, `web/packages/ui`, `plugins-examples/`, `market/`, `docs/plugins/` |

A file is under the licence of the directory it is in. Copyright: the SealPilot contributors.

## What this means in plain words

- **Running SealPilot for yourself** has no conditions: use it, change it, keep your changes private.
- **Offering SealPilot to others over a network** (hosting it for other people, a modified version included) means
  offering those users the corresponding source of the version you run (AGPL-3.0 §13). The app links to its source
  from the sign-in page and the plugins page; if you run a modified version, set `SEALPILOT_SOURCE_URL` to where
  your source is (for example your fork), so that link stays correct.
- **Distributing SealPilot** (binaries, images, a fork) means the AGPL-3.0's usual conditions: the source, the
  licence, and your changes under the same licence.
- **Writing a plugin** is not bound by the AGPL. Plugins talk to the kernel only through the WIT interface and the
  SDK (`sealpilot:plugin`, the guest SDK, `@sealpilot/plugin-client`, `@sealpilot/ui`, `sp-plugin`), which are
  Apache-2.0. Under this split a plugin built that way is not a derivative work of the core, and its author picks any
  licence. Plugins listed in the official marketplace must use an OSI-approved licence of their choice, permissive
  or copyleft (checked by `sp-plugin lint`), because the marketplace rebuilds them from source.
- **Copying code** from the core into a plugin, rather than using the SDK, brings the AGPL with it.

## Third-party components

Fonts, logos, trademarks and dependencies: [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md). Dependencies must be
compatible with both licences, so `deny.toml` allows permissive licences and MPL-2.0 only.

## Where the licence is declared

Kept in few places, so a change is one small commit:

- `Cargo.toml` `[workspace.package] license` (inherited by every core crate); explicit `license = "Apache-2.0"` in
  `crates/sp-plugin/Cargo.toml`, `crates/plugin-guest/Cargo.toml` and `plugins-examples/Cargo.toml` (inherited by
  the examples); `crates/wasm-host/fuzz` and `crates/wasm-host/guests/*` (test-only, AGPL).
- `license` in `plugins/*/plugin.toml` (AGPL-3.0-only) and `plugins-examples/*/plugin.toml` (Apache-2.0).
- `license` in `web/package.json` (and its lock file entry) and `web/packages/*/package.json`.
- `LICENSE`, `LICENSE-APACHE` and the per-directory `LICENSE` files listed above.
- The README badge and licence section (English and Chinese), this file, `THIRD_PARTY_NOTICES.md`, `CONTRIBUTING.md`.
- The source link: `DEFAULT_SOURCE_URL` in `crates/sealpilot/src/config.rs` and `web/src/source.ts`.

The core crates are `publish = false`; only the SDK crates may go to crates.io.

## Keeping the split clean

`scripts/check-licence-split.sh` (CI: `audit.yml`) fails when an Apache-2.0 crate reaches an AGPL crate through a
normal or build dependency, or when `web/packages/*` import from the web app.

### Open question: `sealpilot-wasm-host`

`sp-plugin` (Apache-2.0) has two optional features, `inspect` and `wasm`, that link `crates/wasm-host` (core,
AGPL-3.0-only): `inspect` reuses the host's component import check, and `wasm` runs the hostile suite and privacy
probe (`sp-plugin test`) on the real host. The default build of `sp-plugin` does not include it. A binary built with
those features is a combined work under the AGPL; that is legal (Apache-2.0 code can be combined into an AGPL work),
and plugin authors who merely run the tool are not affected, but it blurs the line. The checker reports it as the
one known exception. Two clean ways out:

1. **Recommended: put `crates/wasm-host` on the SDK side (Apache-2.0).** It is the sandbox that implements the
   public WIT contract, has no trading logic and depends on nothing in the core; the marketplace CI ships it inside
   `sp-plugin`. One line in its `Cargo.toml`, a `LICENSE` file, this table, and drop `KNOWN` from the checker.
2. **Split the crate:** move `inspect` and `Grants` (pure `wasmparser`, no runtime) into a new Apache-2.0 crate for
   `sp-plugin --features inspect`, keep the runtime and harness AGPL, and move `sp-plugin test` into a separate
   AGPL binary (for example `sp-plugin-test`) that the marketplace CI installs next to `sp-plugin`.

Contributions are accepted under the licence of the directory they touch (inbound = outbound), with a DCO
sign-off; see [CONTRIBUTING.md](../CONTRIBUTING.md#licence-and-sign-off).
