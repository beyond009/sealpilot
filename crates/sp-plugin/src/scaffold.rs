//! `sp-plugin new`: scaffold a WASM plugin project.
//!
//! The Rust stub uses the `sealpilot-plugin` guest SDK (crates/plugin-guest):
//! a `Plugin` impl plus the world's trait, exported with `export_<world>!`, as
//! in plugins-examples/.

use crate::manifest::{self, Profile, WORLDS};
use anyhow::{bail, ensure, Context, Result};
use std::path::PathBuf;

/// Toolchain pinned in new projects.
pub const PINNED_TOOLCHAIN: &str = "1.100.1";
pub const SDK_VERSION: &str = "0.1";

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
# The guest SDK. Cargo.lock pins the exact commit; CI builds with --locked.
sealpilot-plugin = { git = "https://github.com/beyond009/sealpilot" }
serde = { version = "1", features = ["derive"] }

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
debug = false
"#);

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
```

`sp-plugin build` needs `rustup`{client_note}; without the `wasm` feature it also needs `wasm-tools`.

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
    "build": "esbuild index.tsx --bundle --format=esm --target=es2022 --outfile=dist/index.js --external:react --external:react/jsx-runtime --external:@sealpilot/ui --external:@sealpilot/plugin-client"
  },
  "devDependencies": {
    "esbuild": "0.25.0"
  }
}
"#),
        ));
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
