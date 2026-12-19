# sealpilot-wasm-host

The WebAssembly plugin host of SealPilot (RFC 0001, section 10). It loads
third-party plugins from the public marketplace into the same process that
holds exchange API keys for real-money accounts, so the design assumes every
plugin is hostile.

- WIT package: `wit/sealpilot-plugin.wit`, `sealpilot:plugin@0.1.0`
- Guest SDK: `crates/plugin-guest` (`sealpilot-plugin`)
- Examples: `plugins-examples/analyzer` (`acme.stats`), `plugins-examples/channel` (`acme.ntfy`)
- Hostile fixtures: `crates/wasm-host/guests`, built into `tests/fixtures/*.wasm`
  by `scripts/build-wasm-plugins.sh`

## Security model

What a plugin can reach is the intersection of three things, each enforced
separately:

1. **The linker.** The engine links only `sealpilot:plugin` interfaces. There
   is no WASI: no filesystem, sockets, environment, clocks, random or stdio.
   A component that imports anything else cannot be instantiated.
2. **The world.** `inspect` runs before anything is compiled. It validates
   the bytes with exactly the WebAssembly features the engine allows, finds
   the plugin world by the component's exports, and rejects any import
   outside that world's list. An `analyzer` cannot import `vault`, even
   though the host implements it.
3. **The grants.** Every import checks the plugin's permissions
   (RFC 0001, section 5, `kind:object[{filter}]`) before it calls the
   kernel through `HostApi`. Using an import without its permission is a
   manifest violation: the call traps, the error is
   `HostError::PermissionDenied { needed, action }`, and it counts as a
   failure. Nothing reaches the kernel.

Secrets never enter a plugin. `vault.secret` is a handle that holds only a
reference such as `exchange:<account>`; signing happens in the kernel, and
only the signature comes back. Opening a handle needs
`secrets:sign:<scope>` for that reference's scope. There is no order API.

Egress (`http.fetch`) is `https` only, to hosts named by `net:<host>` grants
(`*.example.com` for subdomains; ports other than 443 must be granted
explicitly). IP literals, URL credentials and the headers the client owns
(`Host`, `Content-Length`, `Transfer-Encoding`, ...) are refused. The
kernel's `HostApi::http_fetch` still has to refuse private, loopback and
link-local addresses after DNS resolution and must not follow redirects.

`read:trades{accounts=[..]}` narrows every trade query to those accounts;
asking for another account is a violation. Account labels are the kernel's
to strip unless `read:accounts.labels` is held (`TradeScope::labels`).

Each call gets a **fresh `Store` and instance**: `init(config)` runs, then
one export, then everything is dropped. A trap can never leave a poisoned
instance behind, and nothing in linear memory outlives a call.

## Engine configuration

| setting | value |
|---|---|
| compiler | Cranelift, `OptLevel::Speed` |
| component model | on; component-model async off |
| WebAssembly features | WASM 2.0 (minus GC types), tail calls, extended const, relaxed SIMD; everything else off: threads, shared memory, multi-memory, memory64, GC, exceptions, stack switching, custom page sizes (`inspect::ALLOWED_FEATURES`) |
| interruption | epoch interruption, ticker thread every 10 ms |
| fuel | off |
| guest native stack | 512 KiB (`max_wasm_stack`); async fiber stack 2 MiB |
| compile cache | wasmtime's per-user cache by default; `CompileCache::Dir` or `Disabled` |
| wasmtime cargo features | no `gc`, `threads`, `component-model-async`, `stack-switching`, `wat`, `pooling-allocator` compiled in |

Whoever can write to the compile-cache directory can inject machine code:
keep it owned by the SealPilot user, or disable the cache.

## Limits

Per plugin (`Limits`, defaults shown); `PluginSpec::limits` overrides them.

| limit | default | when exceeded |
|---|---|---|
| wall-clock deadline per call (instantiate + `init` + export + host calls) | 2 s | `DeadlineExceeded` |
| linear memory, all memories together | 64 MiB | grow fails; a trap after that is `MemoryLimit` |
| table elements | 20 000 | grow fails |
| instances / tables / memories per store | 32 / 16 / 4 | instantiation fails |
| return value (strings, lists) | 1 MiB | `OutputTooLarge` |
| HTTP bodies: `http.fetch` request and response, `routes.handle` response | 1 MiB | `error.limit` to the guest; `OutputTooLarge` for a route response |
| host calls per call | 4096 | `Budget` (trap) |
| `http.fetch` / `llm.complete` / `notify.send` + `events.emit` per call | 16 / 4 / 16 | `error.limit` |
| log lines per call / bytes per line | 256 / 4 KiB | dropped / truncated; control characters become spaces |
| KV key / value | 256 B / 64 KiB | `error.limit` |
| event payload | 64 KiB | `error.limit` |
| rows from `trades.query` / `trades.fills` | 10 000 | capped |
| open vault handles | 16 | `error.limit` |

Host-wide (`HostConfig`):

| setting | default |
|---|---|
| component size | 16 MiB, checked before parsing |
| calls running at once | 8 (bounds memory at about 8 × 64 MiB) |
| epoch tick | 10 ms |
| failure policy | 3 failures in 10 minutes disable the plugin (`reset` re-enables) |

Running guest code yields to the async executor on every epoch tick and the
whole call sits under a `tokio::time::timeout`, so neither a busy loop nor
a hung host call holds a runtime thread. Compilation runs on
`spawn_blocking`.

## Errors

`HostError` is typed. `is_failure()` is true for the kinds that count
against a plugin: `DeadlineExceeded`, `MemoryLimit`, `PermissionDenied`,
`OutputTooLarge`, `Budget`, `Trap` (guest panic, out-of-bounds access, stack
overflow) and `Instantiate`. A plugin returning its own `error` value is
`HostError::Plugin` and is not a failure; neither are caller mistakes
(`NotLoaded`, `Unsupported`, `RouteNotGranted`, `WrongWorld`, `Config`).
`WasmHost::status` reports calls, failures, recent failures, the last error
and whether the plugin is disabled.

## API

```rust
let host = WasmHost::new(HostConfig::default(), Arc::new(kernel_api))?;  // impl HostApi
let report = host.load(PluginSpec::new("acme.stats")
        .grants(Grants::parse(["read:trades", "route:api"])?)
        .config(r#"{"days": 30}"#)
        .world(World::Analyzer), bytes).await?;
let Reply::Text(json) = host.run("acme.stats", Call::Analyze("{}".into())).await? else { .. };
host.status("acme.stats");
sealpilot_wasm_host::inspect(&bytes)?;  // ComponentReport { world, imports, exports, size }
```

The `sp-wasm` tool (`--features cli`) prints `inspect` reports for CI and
turns a `wasm32-unknown-unknown` module built with the SDK into a component.

## Testing

```sh
scripts/build-wasm-plugins.sh            # rebuild tests/fixtures/*.wasm (needs the wasm targets)
cargo test -p sealpilot-wasm-host -j 3
cd crates/wasm-host/fuzz && cargo +nightly fuzz run inspect corpus ../tests/fixtures -- -max_total_time=60
```

`tests/hostile.rs` loads deliberately hostile plugins and checks that an
infinite loop, a memory bomb, egress to an ungranted host, vault use without
a grant, oversized return values and response bodies, WASI imports, imports
outside the world, deep recursion, a panic, a host-call flood, cross-account
reads, ungranted events, notifications and model calls, and log floods are
each contained with the right error, and that good plugins keep working
during and after.

### The `harness` feature

`sealpilot_wasm_host::harness` (cargo feature `harness`) holds what those
tests and `sp-plugin test` share:

- `RecordingApi`: a `HostApi` that records every import call, with fixed data
  or, in probe mode, data seeded with canary account labels and secrets;
- `hostile_suite(wasm, &Subject)`: drives every export of any component with
  well-formed and malformed inputs, eight calls at once and a 50-event flood,
  on the production limits. Over-reach (an import without its grant), a
  deadline, memory, output or host-call budget hit, a trap on well-formed
  input, or a call the host did not stop in time is a failure;
- `privacy_probe(wasm, &Subject, &Canaries)`: the same calls on seeded data;
  a canary label, a planted secret or a secret-looking string (`sk-…`,
  AWS keys, PEM private keys, GitHub and Slack tokens) in anything sent
  through `http.fetch`, `llm.complete`, `notify.send` or `events.emit` is a
  failure.

Both are black-box. `Subject::inputs` adds inputs worth trying (reviewers pass
commands they see in the source). `tests/harness.rs` shows the hostile
fixture caught on its commands and `hostile-leaky` caught by the probe.

## Known gaps

- Compile time is not bounded: a 16 MiB component of pathological code can
  keep a blocking thread busy. Marketplace review and the size cap are the
  current guards.
- DNS-level egress checks, redirects, rate limits and secret handling live in
  the kernel's `HostApi` implementation, which does not exist yet.
- Components built against `sealpilot:plugin` versions other than `0.1.0` are
  rejected; semver-compatible matching comes with the next WIT version.
