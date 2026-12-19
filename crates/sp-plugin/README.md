# sp-plugin

Command-line tool for SealPilot plugin authors and the marketplace CI.

| Command | What it does |
|---|---|
| `sp-plugin new <id> --world <w> [--client] [--storage] [--sdk-path <dir>]` | Scaffold a WASM plugin (optionally with a sandboxed UI); `--sdk-path` takes the guest SDK from a local SealPilot checkout instead of GitHub, for development |
| `sp-plugin build` | Build the component (and the UI bundle) reproducibly; creates `client/package-lock.json` with `npm install` on the first build |
| `sp-plugin lint` | Validate `plugin.toml` with the same rules the kernel uses |
| `sp-plugin inspect <file.wasm or .spx>` | List the component's imports and check them against the allowlist |
| `sp-plugin test <file.spx>` | Run the hostile-plugin suite and the privacy probe |
| `sp-plugin pack` | Make a canonical `.spx` package with `MANIFEST.sha256` |
| `sp-plugin keygen` / `sign` / `verify` | minisign-compatible ed25519 keys and signatures |
| `sp-plugin diff-perms <old> <new>` | Show what a new version asks for beyond the old one |
| `sp-plugin index` / `revoke` | Build the marketplace `index.json` / `revoked.json` |

See `sp-plugin --help`, [docs/plugins/getting-started.md](../../docs/plugins/getting-started.md) and the plugin RFC
[docs/rfc/0001-plugins.md](../../docs/rfc/0001-plugins.md).
