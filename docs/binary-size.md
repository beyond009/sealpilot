# Release binary size

The release binary went from 20.4 MB to 66 MB (x86_64, stripped) when the plugin work
added wasmtime, sigstore verification, the in-process package lint (sqlparser) and the
kernel's JSON Schema checks. This page records what the bytes are and what the release
profile does about them.

## Where the bytes are (before, stripped)

Measured on the aarch64 dev box from `b31e584` (61.9 MB stripped, 89.1 MB unstripped).
The x86_64 binary is about 7% larger; the proportions are the same.

| Part | Size | Notes |
|---|---:|---|
| `.symtab` + `.strtab` | 25.9 MB | symbol names; `release.yml` already stripped them, the profile now does too |
| `.text` | 39.7 MB | machine code |
| `.eh_frame` + `.gcc_except_table` | 8.0 MB | unwind tables; needed, `panic` stays `unwind` |
| `.rodata` | 5.2 MB | includes the embedded web UI (~2 MB) |
| `.rela.dyn` + `.data.rel.ro` | 5.4 MB | PIE relocations, vtables |

Code by crate (text symbols, before LTO; generic code instantiated in our crates is
counted under `core`/`alloc`):

| Crate(s) | Size |
|---|---:|
| `core` + `alloc` + `hashbrown` generics (serde, iterators, futures) | ~11 MB |
| wasmtime + cranelift + regalloc2 + wasmparser + pulley + gimli | ~5.9 MB |
| C and assembly (SQLite, aws-lc, ring, zstd) | 3.6 MB |
| sqlparser (+ stacker) | 3.9 MB |
| serde_json | 2.1 MB |
| sealpilot, sealpilot-kernel, plugins | ~3 MB |
| jsonschema + referencing + fancy-regex | 1.3 MB |
| tokio, axum, hyper, rustls, sqlx | ~2.5 MB |

So wasmtime is the largest single dependency but not the bulk: most of the growth is
generic code across many new crates, which is what LTO and one codegen unit remove.

## What the release profile does

`[profile.release]` in the workspace `Cargo.toml`:

- `strip = "symbols"`: the file `cargo build --release` writes is the file we ship.
- `lto = "fat"`, `codegen-units = 1`: cross-crate inlining and dead-code removal.
- `panic` stays `unwind`. The authorizer and plugin isolation rely on `catch_unwind`.
- `opt-level` stays 3.

wasmtime features (`crates/wasm-host`): `std`, `runtime`, `async`, `cranelift`,
`component-model`, `parallel-compilation`. Off for the app:

- `cache`: the app compiles with `CompileCache::Disabled`. It is a `sealpilot-wasm-host`
  feature now; without it `HostConfig::default()` uses `Disabled` and `System`/`Dir` are
  refused when the host starts.
- `backtrace` (and the wasmprinter it pulls in), `demangle`: guest backtraces are a
  developer aid. `sp-plugin` turns `backtrace` on for `sp-plugin test`; traps map to the
  same `HostError`s either way.
- Already off before: winch, pooling allocator, profiling, coredump, GC, threads,
  `wat`, `debug-builtins`, `addr2line`.

`sigstore-verify` is used with `default-features = false, features = ["aws-lc-rs"]`. Its
default `rustls` feature only exists to fetch a TUF root, which the app never does; turning
it off drops reqwest 0.13, rustls-platform-verifier and sigstore-tuf from the lockfile and
the aws-lc provider from rustls (reqwest keeps using ring). aws-lc itself stays: it is
sigstore-crypto's only built-in provider.

Already lean, unchanged: reqwest (`rustls-tls` only), sqlx (`sqlite` only), jsonschema
(no HTTP/file resolvers), lettre (ring).

## Before and after

aarch64 dev box, `cargo build --release --locked -p sealpilot -j 3` from an empty
`target/release` (dependencies downloaded), load average about 6 from other builds.

| Build | Stripped size | Build time |
|---|---:|---:|
| before (`b31e584`, no profile) | 61.9 MB | 6m 03s |
| features only, old profile | 60.7 MB | 5m 37s |
| features + `lto = "thin"`, 1 CGU | 48.8 MB | 7m 00s |
| **features + `lto = "fat"`, 1 CGU (shipped)** | **45.2 MB** | 7m 38s |

Fat LTO costs about 40 s more than thin for another 3.6 MB, so the profile uses fat.
On x86_64 expect about 48 MB instead of 66 MB.

## Container builds

The Dockerfile (docker-compose, the Railway template, the GHCR image) builds with
`[profile.release-docker]` instead: `lto = false` (each crate is still optimised on its
own) and 16 codegen units, same `strip` and `panic = "unwind"`. Fat LTO with one codegen
unit does its last step on one core and needed over 10 GB of memory, which hosted
builders may not have.

Measured in Docker Desktop (8 CPUs, aarch64 Linux VM) on a Mac shared with other builds
(load 8-20, so ±30%). "Last step" is `cargo build` once the dependencies are a cached
layer; peak memory is the largest rustc process (GNU time).

| Profile | Last step | After a one-line change | Peak memory | Stripped size |
|---|---:|---:|---:|---:|
| `release` (fat LTO, 1 CGU) | 8m 53s | about the same | 10.4 GB | 53.3 MB |
| thin LTO, 16 CGUs | 2m 26s | 2m 21s | 2.0 GB | 75.8 MB |
| **`release-docker`: no LTO, 16 CGUs** | 1m 44s | 1m 34s | 1.9 GB | 73.4 MB |

Thin LTO is no smaller here (more inlining) and slower, so the container profile has no
cross-crate LTO. The size only matters for the image (180 MB instead of 160 MB). For the
smallest image, `docker build --build-arg CARGO_PROFILE=release .`.

Whole image, same machine:

| Dockerfile | Cold build | Rebuild after a one-line change in `crates/sealpilot` |
|---|---:|---:|
| before (every dependency in the same layer as the code, `release` profile) | 8m 15s | 8m 28s |
| after (cargo-chef dependency layer, `release-docker`) | 6m 46s | 1m 38s |

The cold build includes about a minute to install cargo-chef. A rebuild recompiles only
the workspace crates; the npm install, the UI build (unless `web/` or a plugin's
`client/` changed) and every dependency are cached layers.

## Not done

- Dropping aws-lc (about 1-2 MB of C) needs a ring-backed `sigstore_crypto::CryptoProvider`
  installed at start-up: a code change, not a feature flag.
- `opt-level = "s"` would shrink `.text` further but slows cranelift's compile of plugins
  and the request path; not worth it without benchmarks.
- sqlparser's `recursive-protection` guards the lint against deeply nested SQL; kept.
