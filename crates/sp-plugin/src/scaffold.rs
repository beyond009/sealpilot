//! `sp-plugin new`: scaffold a WASM plugin project.
//!
//! The Rust stub uses the `sealpilot-plugin` guest SDK (crates/plugin-guest):
//! a `Plugin` impl plus the world's trait, exported with `export_<world>!`, as
//! in plugins-examples/.

use crate::manifest::{self, Profile, WORLDS};
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};

/// Toolchain pinned in new projects.
pub const PINNED_TOOLCHAIN: &str = "1.100.1";
/// Guest SDK version requirement, written next to [`SDK_GIT`]: the marketplace's cargo-deny
/// (`wildcards = "deny"`) refuses a dependency without one, git dependencies included.
pub const SDK_VERSION: &str = "0.1";
/// Where new projects take the guest SDK from (a git dependency; `Cargo.lock` pins the commit).
pub const SDK_GIT: &str = "https://github.com/beyond009/sealpilot";
/// esbuild version pinned in the client scaffold.
pub const ESBUILD_VERSION: &str = "0.25.0";

#[derive(Debug, Clone)]
pub struct NewOptions {
    pub id: String,
    pub world: String,
    pub dir: Option<PathBuf>,
    pub client: bool,
    pub storage: bool,
    pub license: String,
    pub repository: Option<String>,
    pub official: bool,
    /// Take the guest SDK from a local checkout instead of [`SDK_GIT`]: the SealPilot repository root or its
    /// `crates/plugin-guest`. For developing against unreleased SDK changes; not for published plugins.
    pub sdk_path: Option<PathBuf>,
}

/// The guest SDK crate directory under `p`: `p` itself or `p/crates/plugin-guest`, as an absolute path.
pub fn resolve_sdk_path(p: &Path) -> Result<PathBuf> {
    let is_sdk = |d: &Path| {
        std::fs::read_to_string(d.join("Cargo.toml"))
            .ok()
            .and_then(|t| t.parse::<toml::Table>().ok())
            .and_then(|t| {
                t.get("package")?
                    .get("name")?
                    .as_str()
                    .map(|n| n == "sealpilot-plugin")
            })
            .unwrap_or(false)
    };
    for d in [p.to_path_buf(), p.join("crates").join("plugin-guest")] {
        if is_sdk(&d) {
            return d.canonicalize().with_context(|| d.display().to_string());
        }
    }
    bail!(
        "{} is not the guest SDK: expected the SealPilot repository or its crates/plugin-guest \
         (a Cargo.toml with name = \"sealpilot-plugin\")",
        p.display()
    )
}

struct WorldTemplate {
    permissions: &'static str,
    provides: &'static str,
    events: &'static str,
    /// `impl <Trait> for Plugin { … }` against the guest SDK.
    body: &'static str,
    export: &'static str,
}

fn world_template(world: &str) -> WorldTemplate {
    match world {
        "analyzer" => WorldTemplate {
            permissions: "read = [\"trades\"]\n",
            provides: "",
            events: "listen = [\"trade.closed@1\"]\n",
            body: r##"impl Analyzer for {{type}} {
    /// Runs an analysis on a JSON input; returns JSON.
    fn analyze(&mut self, input: &str) -> Result<String> {
        let _ = input;
        let trades = trades::query(&TradeFilter::all())?;
        json::to_string(&trades.len())
    }

    /// Requests to /api/p/{{id}}/… (needs routes = ["api"]). 404 by default.
    fn handle(&mut self, route: RouteKind, request: Request) -> Result<Response> {
        let _ = (route, request);
        Ok(Response::not_found())
    }
}"##,
            export: "export_analyzer",
        },
        "channel" => WorldTemplate {
            permissions: "# net = [\"api.your-service.com\"]   # every host you call, https only\n",
            provides: "services = [\"notify:{{short}}\"]\n",
            events: "",
            body: r##"impl Channel for {{type}} {
    /// Delivers one notification; reach your service with `http`.
    fn deliver(&mut self, notification: Notification) -> Result<()> {
        log::info(&notification.title);
        Ok(())
    }
}"##,
            export: "export_channel",
        },
        "exchange-adapter" => WorldTemplate {
            permissions: "secrets = [\"sign:exchange\"]\n# net = [\"api.your-exchange.com\"]\n",
            provides: "services = [\"exchange:{{short}}\"]\n",
            events: "",
            body: r##"// Requests are signed by the kernel (`vault`); the plugin never sees the key.
// There is no order API.
impl ExchangeAdapter for {{type}} {
    fn fetch_fills(&mut self, account: &str, since_ms: i64, limit: u32) -> Result<Vec<Fill>> {
        let _ = (account, since_ms, limit);
        Ok(Vec::new())
    }

    fn fetch_positions(&mut self, account: &str) -> Result<Vec<Position>> {
        let _ = account;
        Ok(Vec::new())
    }

    fn fetch_balances(&mut self, account: &str) -> Result<Vec<Balance>> {
        let _ = account;
        Ok(Vec::new())
    }
}"##,
            export: "export_exchange_adapter",
        },
        "rule-engine" => WorldTemplate {
            permissions: "read = [\"trades\", \"rules\"]\n",
            provides: "services = [\"rules:{{short}}\"]\n",
            events: "listen = [\"trade.opened@1\", \"trade.closed@1\"]\n",
            body: r##"impl RuleEngine for {{type}} {
    /// JSON Schema of accepted rule sets.
    fn schema(&self) -> String {
        String::from(r#"{"type":"object"}"#)
    }

    /// Returns the broken rules.
    fn evaluate(&mut self, input: Evaluation) -> Result<Vec<Violation>> {
        let _ = input;
        Ok(Vec::new())
    }
}"##,
            export: "export_rule_engine",
        },
        "ai-tool" => WorldTemplate {
            permissions: "read = [\"trades\"]\nllm = { use = true, purpose = { zh = \"总结近期交易\", en = \"Summarise recent trades\" } }\n",
            provides: "",
            events: "",
            body: r##"impl AiTool for {{type}} {
    fn describe(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: String::from("{{snake}}"),
            description: String::from("Describe what this tool does, for the model."),
            input_schema: String::from(r#"{"type":"object","properties":{}}"#),
        }]
    }

    /// Model requests go through the kernel's gateway; the privacy filter is always on.
    fn invoke(&mut self, name: &str, arguments: &str) -> Result<String> {
        let _ = (name, arguments);
        Ok(String::from("{}"))
    }
}"##,
            export: "export_ai_tool",
        },
        _ => unreachable!(),
    }
}

fn type_name(short: &str) -> String {
    let mut out = String::new();
    for part in short.split('-') {
        let mut c = part.chars();
        if let Some(f) = c.next() {
            out.extend(f.to_uppercase());
            out.push_str(c.as_str());
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'P');
    }
    out
}

fn render(t: &str, id: &str, short: &str, crate_name: &str) -> String {
    t.replace("{{id}}", id)
        .replace("{{type}}", &type_name(short))
        .replace("{{snake}}", &short.replace('-', "_"))
        .replace("{{short}}", short)
        .replace("{{crate}}", crate_name)
        .replace("{{prefix}}", &manifest::table_prefix(id))
        .replace("{{toolchain}}", PINNED_TOOLCHAIN)
        .replace("{{sdk}}", SDK_VERSION)
}

/// The client build script: one ES module in `dist/index.js`. React, `@sealpilot/ui` and
/// `@sealpilot/plugin-client` are not bundled; they are read from the modules the sandbox runtime
/// provides (`globalThis.__sealpilot.modules`), the same way `bundlePlugin` in
/// `@sealpilot/plugin-client/vite` does it. A plain `--external` would leave bare imports that a
/// sandboxed frame cannot resolve.
const CLIENT_BUILD_MJS: &str = r#"// Builds dist/index.js for SealPilot's plugin sandbox. Run with `npm run build`
// (sp-plugin build does it for you).
import { build } from "esbuild";

// Provided by the sandbox runtime; never bundled.
const SHARED = [
  "react",
  "react/jsx-runtime",
  "react/jsx-dev-runtime",
  "react-dom",
  "react-dom/client",
  "@sealpilot/ui",
  "@sealpilot/plugin-client",
];
const escape = (s) => s.replace(/[.*+?^${}()|[\]\\/]/g, "\\$&");

const shared = {
  name: "sealpilot-shared",
  setup(b) {
    const filter = new RegExp(`^(${SHARED.map(escape).join("|")})$`);
    b.onResolve({ filter }, (a) => ({ path: a.path, namespace: "sp-shared" }));
    b.onLoad({ filter: /.*/, namespace: "sp-shared" }, (a) => ({
      contents:
        `var m = globalThis.__sealpilot && globalThis.__sealpilot.modules[${JSON.stringify(a.path)}];\n` +
        `if (!m) throw new Error(${JSON.stringify("the sandbox runtime does not provide " + a.path)});\n` +
        `module.exports = m;`,
      loader: "js",
    }));
  },
};

await build({
  entryPoints: ["index.tsx"],
  outfile: "dist/index.js",
  bundle: true,
  format: "esm",
  platform: "browser",
  target: "es2022",
  jsx: "automatic",
  minify: true,
  legalComments: "none",
  define: { "process.env.NODE_ENV": '"production"' },
  plugins: [shared],
  logLevel: "warning",
});
"#;

/// Create the project; returns its directory.
pub fn create(opts: &NewOptions) -> Result<PathBuf> {
    let profile = Profile {
        official: opts.official,
    };
    let d = manifest::check_id(&opts.id, profile);
    if let Some(e) = d.iter().find(|x| x.is_error()) {
        bail!("{}", e.message);
    }
    ensure!(
        WORLDS.contains(&opts.world.as_str()),
        "unknown world `{}` (one of {})",
        opts.world,
        WORLDS.join(", ")
    );
    crate::license::check_expression(&opts.license).map_err(anyhow::Error::msg)?;
    let id = opts.id.as_str();
    let short = id.rsplit('.').next().unwrap_or(id).to_string();
    let crate_name = id.replace('.', "-");
    let dir = opts
        .dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(&crate_name));
    ensure!(
        !dir.exists() || dir.read_dir()?.next().is_none(),
        "{} exists and is not empty",
        dir.display()
    );
    let sdk_dep = match &opts.sdk_path {
        None => format!(
            "# The guest SDK. Cargo.lock pins the exact commit; CI builds with --locked. The version\n\
             # requirement keeps the marketplace's cargo-deny from treating it as a wildcard.\n\
             sealpilot-plugin = {{ git = \"{SDK_GIT}\", version = \"{SDK_VERSION}\" }}\n"
        ),
        Some(p) => {
            let sdk = resolve_sdk_path(p)?;
            let path = sdk.to_str().context("the SDK path is not UTF-8")?;
            format!(
                "# The guest SDK from a local checkout (sp-plugin new --sdk-path), for development only.\n\
                 # The marketplace rebuilds from your repository alone: before publishing, switch to\n\
                 #   sealpilot-plugin = {{ git = \"{SDK_GIT}\", version = \"{SDK_VERSION}\" }}\n\
                 # and run `cargo update -p sealpilot-plugin`.\n\
                 sealpilot-plugin = {{ path = {} }}\n",
                toml::Value::String(path.to_string())
            )
        }
    };
    let w = world_template(&opts.world);
    let r = |t: &str| render(t, id, &short, &crate_name);

    let repository = opts
        .repository
        .clone()
        .unwrap_or_else(|| format!("https://github.com/YOUR-NAME/{crate_name}"));
    let mut ui = String::new();
    let mut client = String::new();
    if opts.client {
        ui.push_str("ui = [\"dashboard.card\"]\n");
        client.push_str("\n[client]\nentry = \"client/index.tsx\"\n");
    }
    let mut storage = String::new();
    if opts.storage {
        storage.push_str("\n[storage]\nmigrations = \"migrations\"\n");
    }

    let plugin_toml = format!(
        r#"# SealPilot plugin manifest. Reference: RFC 0001 §4 (manifest) and §5 (permissions).
id = "{id}"
name = {{ zh = "{short}", en = "{short}" }}
description = {{ zh = "一句话说明这个插件做什么。", en = "One sentence on what this plugin does." }}
version = "0.1.0"
api = "1"
kind = "wasm"
world = "{world}"
default = "off"
license = "{license}"
repository = "{repository}"

[inject]
required = []
optional = []

# Ask for the least you need: every entry is shown to the owner at install,
# and widening a permission later needs a full review and re-consent.
[permissions]
{perms}{ui}
[events]
{events}
[provides]
{provides}{storage}{client}"#,
        license = opts.license,
        perms = r(w.permissions),
        provides = r(w.provides),
        events = w.events,
        world = opts.world,
    );

    let cargo_toml = r(r#"[package]
name = "{{crate}}"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
{{sdk_dep}}serde = { version = "1", features = ["derive"] }

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
debug = false
"#)
    .replace("{{sdk_dep}}", &sdk_dep);

    let toolchain = r(r#"[toolchain]
# Pinned for reproducible builds: the marketplace rebuilds with exactly this.
channel = "{{toolchain}}"
targets = ["wasm32-unknown-unknown"]
profile = "minimal"
"#);

    let lib_rs = format!(
        r#"//! {id}: a SealPilot WASM plugin (world `{world}`).
//!
//! The host builds the plugin for each call (`Plugin::new` with the parsed
//! configuration), then calls one export. Nothing survives a call; keep state
//! in `kv`. Every host call is checked against plugin.toml.

use sealpilot_plugin::prelude::*;
use serde::Deserialize;

/// Settings, parsed from the plugin's JSON configuration.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {{}}

pub struct {ty} {{
    #[allow(dead_code)]
    config: Config,
}}

impl Plugin for {ty} {{
    type Config = Config;

    fn new(config: Config) -> Result<Self> {{
        Ok({ty} {{ config }})
    }}

    /// Events listed under [events].listen.
    fn on_event(&mut self, event: Event) -> Result<()> {{
        log::debug(&event.name);
        Ok(())
    }}
}}

{body}

sealpilot_plugin::{export}!({ty});
"#,
        world = opts.world,
        ty = type_name(&short),
        body = r(w.body),
        export = w.export,
    );

    let readme = format!(
        r#"# {id}

A SealPilot plugin (WASM, world `{world}`).

## Build

```sh
cargo generate-lockfile        # once; commit Cargo.lock
sp-plugin build .              # pinned toolchain, reproducible flags → target/sp-plugin/plugin.wasm
sp-plugin lint .               # manifest, permissions, licence, migrations, client bundle
sp-plugin inspect target/sp-plugin/plugin.wasm --manifest plugin.toml
sp-plugin pack . -o {id}-0.1.0.spx
sp-plugin test {id}-0.1.0.spx  # hostile-behaviour suite and privacy probe (needs the `wasm` feature)
```

`sp-plugin build` needs `rustup`{client_note}; without the `wasm` feature it also needs `wasm-tools`.
{client_lock}
The guest SDK (`sealpilot-plugin` in Cargo.toml) {sdk_note}

## Publish

Open a pull request on the marketplace repository adding `plugins/{id}.toml`:

```toml
repo = "{repository}"
commit = "<full commit SHA>"
version = "0.1.0"
category = "analytics"
```

CI rebuilds from that commit and must get the same bytes; see the marketplace
README for every check.
"#,
        world = opts.world,
        client_note = if opts.client {
            " (and `npm` for client/)"
        } else {
            ""
        },
        client_lock = if opts.client {
            "\nThe first build runs `npm install` in client/ and creates `client/package-lock.json`. Commit it:\n\
             later builds, and the marketplace, use `npm ci` with exactly those versions.\n"
        } else {
            ""
        },
        sdk_note = if opts.sdk_path.is_some() {
            "comes from a local checkout. That is for development only: the\n\
             marketplace rebuilds from your repository alone, so switch Cargo.toml back to the git\n\
             dependency shown there and run `cargo update -p sealpilot-plugin` before publishing."
        } else {
            "comes from the SealPilot repository on GitHub, pinned by\n\
             Cargo.lock. To develop against a local checkout, create the project with\n\
             `sp-plugin new … --sdk-path <sealpilot checkout>`, or replace the dependency with\n\
             `sealpilot-plugin = { path = \"<sealpilot checkout>/crates/plugin-guest\" }`."
        },
    );

    let mut files: Vec<(PathBuf, String)> = vec![
        ("plugin.toml".into(), plugin_toml),
        ("Cargo.toml".into(), cargo_toml),
        ("rust-toolchain.toml".into(), toolchain),
        ("src/lib.rs".into(), lib_rs),
        ("README.md".into(), readme),
        (
            ".gitignore".into(),
            "/target\n/client/node_modules\n/client/dist\n*.spx\n".into(),
        ),
        (
            "i18n/zh.json".into(),
            format!("{{\n  \"title\": \"{short}\"\n}}\n"),
        ),
        (
            "i18n/en.json".into(),
            format!("{{\n  \"title\": \"{short}\"\n}}\n"),
        ),
    ];
    if opts.storage {
        files.push((
            "migrations/0001_init.sql".into(),
            r("-- Tables must be named {{prefix}}*; the kernel refuses anything else.\nCREATE TABLE {{prefix}}state (\n    key TEXT PRIMARY KEY,\n    value TEXT NOT NULL\n);\n"),
        ));
    }
    if opts.client {
        files.push((
            "client/package.json".into(),
            r(r#"{
  "name": "{{crate}}-client",
  "private": true,
  "type": "module",
  "scripts": {
    "build": "node build.mjs"
  },
  "devDependencies": {
    "esbuild": "{{esbuild}}"
  }
}
"#)
            .replace("{{esbuild}}", ESBUILD_VERSION),
        ));
        files.push(("client/build.mjs".into(), CLIENT_BUILD_MJS.to_string()));
        files.push((
            "client/index.tsx".into(),
            r(r#"import { definePlugin } from "@sealpilot/plugin-client";

// Third-party UI runs in a sandboxed iframe: no network, no cookies, no eval.
// Talk to your plugin's backend with ctx.remote.call / useRemote.
function Card() {
  return <div>{{short}}</div>;
}

export default definePlugin({
  id: "{{id}}",
  inject: [],
  apply(ctx) {
    ctx.slots.register({ name: "dashboard.card", key: "{{short}}", order: 50 }, Card);
  },
});
"#),
        ));
    }

    for (rel, content) in files {
        let p = dir.join(&rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&p, content).with_context(|| p.display().to_string())?;
    }
    Ok(dir)
}
