# Kernel additions for the `notify.*` plugins (P2)

Every change this branch makes to `crates/kernel`, measured against `plugins` after the app integration was
merged. All of them add to what is there. No existing public signature changed. The merged `[storage] adopt`
and ownership map (`kernel_table_owner`) are reused, and row-level ownership is layered on top of them.

## Why the kernel had to grow

Channel secrets are a bot token in a URL path, a whole webhook URL, a JSON body field, a bearer key, an SMTP
password, and a VAPID signing key. Before this branch the kernel could only attach a secret as a header, and
plugins could only reach secrets under `exchange/` and `llm/`. Without kernel help, a channel plugin would have
to read its secrets itself. Then nothing would stop it logging them, sending them to another host, or reading
another kind's rows. So the kernel now does it:

- every secret is placed into the request by the kernel;
- the destination is checked *after* the secret is placed;
- whatever the remote echoes back is scrubbed before the plugin sees it.

## New files

| file | what |
|---|---|
| `src/adopt.rs` | **Row-level adoption** of shared app tables. A fixed catalog: `channels` is owned by row, by `kind` (`notify.<kind>` owns `kind='<kind>'`); `push_subscriptions` is owned whole by `notify.webpush`; `settings` only the `vapid` row. For each kind the catalog lists which fields of the sealed JSON are public (`chat_id`, `smtp_host`, …) and which are secret. `Ctx::adopted(table)` gives an `Adopted` handle. It is read-only: rows with plain columns and a fingerprint only, never the sealed column. `public_field` refuses secret fields. `secret(key, field)` returns a `SecretRef` (`adopted/<table>/<key>/<field>`) and never the bytes. `check_claim` validates a manifest's `adopt` entries against the catalog: only the right `notify.<kind>` may claim `channels`. `sql_tables` keeps catalog tables out of the plugin's SQL namespace. `owner_claims` records the row-scoped claims (`channels{kind=telegram}`, `settings{key=vapid}`) in the existing ownership map. `SealedRows` is a `SecretBackend` that answers `adopted/…` refs by opening the row with the app's sealer (`SealOps`) and falls through to the app's backend for everything else. It also stores a generated VAPID key once (`INSERT OR IGNORE`). The event `AdoptedChanged` (`adopted.changed@1`) is emitted by the app after it writes an adopted table. |
| `src/secret_use.rs` | One authorization path for any secret ref a plugin names. `exchange/` and `llm/` go through the existing permissions. `adopted/` goes through the catalog's owner check. `held/<plugin>/<random>` must match the caller's own id. `HeldSecret` (from `vault().hold(bytes)`) is a secret a plugin received in a request body, for example an unsaved channel config or a lookup. It is moved into the kernel at once and dropped when the guard drops. `scrub` removes the plain and percent-encoded forms of a secret from text. |
| `src/transport.rs` | The last network hop behind a trait, so tests can use a fake egress: `EgressTransport` (`ReqwestTransport`: https only, no redirects, no proxy, pinned to the checked addresses, size cap, errors without the URL) and `SmtpTransport` (`LettreSmtp`: connects only to the checked addresses; implicit TLS on 465, STARTTLS required on any other port). `WireRequest`'s `Debug` prints the host only. |
| `src/smtp.rs` | **Kernel-mediated SMTP** (`ctx.smtp()`), needed for the email channel. The host must be a name, not an IP. It must either come from a public field of the plugin's own adopted row (the owner typed it) or be granted by `net:`. It must resolve to public addresses only. The password is a `SecretRef` loaded by the kernel. A username given as a ref must be a public field, so a secret cannot be used as an address. Errors are scrubbed. Each send is audited as `smtp:<host>`. |
| `src/webpush.rs` | Web Push payload encryption (RFC 8291) and VAPID signing, done in the kernel, so the private key never leaves it. The plugin passes the subscription (a secret ref) and the VAPID ref. |
| `tests/secret_egress.rs` | Every placement; a secret URL checked against `net` and never quoted in errors; echoes scrubbed; SMTP using the row's server, TLS and private-IP refusal; adopted row filtering. |

## Changed files

| file | change |
|---|---|
| `src/egress.rs` | `SecretPlacement` gains `Url` (the secret is the whole URL), `PathSegment` (replaces the one `{secret}` in the path, percent-encoded), `JsonField(name)` and `WebPush { vapid, contact }`. `SECRET_PLACEHOLDER`. `send` places the secret first and runs the existing host/IP checks on the final URL. Plugin headers keep the forbidden-header check, and secret headers are inserted after it. The request goes through `Kernel::transport`. The response body, headers and errors are scrubbed of the secret. Audit labels are unchanged (`net:<host>` plus the secret's label). |
| `src/vault.rs` | `SecretBackend::store` (default method: `Unavailable`), `VaultHandle::hold`, `VaultHandle::webpush_public_key` (load, or create on first use and store). |
| `src/manifest.rs` | Merge resolution: an `adopt` entry that is a catalog table is validated with `adopt::check_claim`; others keep the merged `valid_adopted_table` check. |
| `src/kernel.rs` | `KernelConfig`/`Kernel` gain `transport` and `smtp` (default: real network). `claim_adopted` records `adopt::owner_claims` instead of bare table names, so several plugins can each own their rows of `channels`. `Kernel::notify(n)` lets the app send its own alerts through the same fan-out (not rate-limited; the app is not a plugin). |
| `src/ctx.rs` | `Ctx::adopted(table)`, `Ctx::smtp()`; the SQL `Namespace` gets `adopt::sql_tables(adopt)` (catalog tables are never plugin SQL). |
| `src/notify.rs` | The fan-out body moved into `fan_out(kernel, n)`, shared by `Notifier::send` and `Kernel::notify`. Behaviour unchanged. |
| `src/lib.rs` | `pub mod adopt`, the new private modules, and their re-exports. |
| `src/testing.rs` | `FakeTransport` (records `Sent`, scripted `Reply`s incl. delay/error), `FakeSmtp`, `FakeSealer` (context-bound, like the app's sealer), `TestKernelBuilder::sealed_rows`, `TestKernel::{transport, smtp}`. |
| `Cargo.toml` | `percent-encoding`, `lettre` (same features as `crates/notify`), `web-push-native` (already in the tree via `crates/notify`). |

## Security properties, and where they are tested

- A plugin never receives a channel secret's bytes. `Adopted::rows` has no sealed column, `public_field`
  refuses secret fields, and egress responses and errors are scrubbed.
  Tests: `notify-all/tests/isolation.rs`, `secrets.rs`; `kernel/tests/secret_egress.rs`.
- `notify.<a>` cannot read, list, test or attach the rows of `notify.<b>`. Each plugin sees only its own
  kind's rows. Naming another kind's ref (`adopted/channels/<id>/…`) is denied and audited. A plugin cannot
  claim another kind in its manifest. Catalog tables are not in plugin SQL.
  Tests: `isolation.rs` (all four).
- Secrets never appear in logs, audit or plugin state. A global TRACE subscriber captures every log line
  during sends, failures and lookups, and the test then searches the logs, the audit table, every plugin table
  and every rpc answer for each test secret. Test: `secrets.rs`.
- A secret URL cannot be pointed at another host. `Url` and `PathSegment` are placed before the `net` check, so
  the final host must be on the manifest's list.

## Known limits, and how they were closed (branch plug-harden)

- *Was:* the catalog of adoptable tables listed each kind's public and secret fields in kernel code, so a new
  channel kind needed a kernel change. *Now:* the kernel keeps only the table rules (`channels` by `kind`,
  `push_subscriptions` and the `vapid` row whole). The fields come from the manifest's `[secrets]`
  (`fields`, `public`), which the kernel validates: required with a row-owned adoption and only then, names
  `[a-z][a-z0-9_]{0,63}`, no overlap, and no public name with a secret-like part (token, password, key, url,
  ...). A field in neither list is refused. Only `notify.<kind>` (an official id) may claim `kind='<kind>'`,
  so a plugin can only describe its own rows.
- *Was:* the SQLite authorizer refused the implicit `sqlite_autoindex_*` of `TEXT PRIMARY KEY` / `UNIQUE`.
  *Now:* allowed when the name is exactly `sqlite_autoindex_<table>_<n>` and the table is the plugin's own;
  a plugin cannot create an index by that name itself (SQLite reserves it). `ALTER TABLE` on own tables
  works too (temp schema reads/updates are allowed).
- *Was:* `JsonField` values and the bearer header were not zeroized. *Now:* the body is built in one
  preallocated buffer, the secret string is wiped out of the parsed value, and the body and header are
  `Zeroizing`; reqwest owns the body through `Bytes::from_owner`, so the buffer is wiped when it is freed.
  lettre's credentials are still lettre's own `String`s.
- *Was:* `[provides] services = ["notify"]` let an official plugin provide any `notify:` name. *Now:* it
  allows only `notify:<plugin id>:<name>`.
