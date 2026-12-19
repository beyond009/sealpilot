//! `sp-plugin new`: scaffold a WASM plugin project.
//!
//! The Rust stub is written against the `sealpilot-plugin` guest SDK as RFC §10
//! describes it (exports `init`, `on-event`, `handle` plus the world's own
//! functions; host imports under `sealpilot_plugin::host`). The SDK is built in
//! another branch; when its final names differ, only the templates here change.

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
    imports: &'static str,
    body: &'static str,
}

fn world_template(world: &str) -> WorldTemplate {
    match world {
        "analyzer" => WorldTemplate {
            permissions: "read = [\"trades\"]\n",
            provides: "",
            events: "listen = [\"trade.closed@1\"]\n",
            imports: "use sealpilot_plugin::analyzer::{self, Input, Report};",
            body: r#"impl analyzer::Guest for Plugin {
    /// Called by the host with the trades this plugin may read.
    fn analyze(input: Input) -> Result<Report, Error> {
        let n = input.trips.len();
        Ok(Report::text(format!("{n} closed trips")))
    }
}"#,
        },
        "channel" => WorldTemplate {
            permissions: "# net = [\"api.your-service.com\"]   # every host you call, https only\n",
            provides: "services = [\"notify:{{short}}\"]\n",
            events: "",
            imports: "use sealpilot_plugin::channel::{self, Message};",
            body: r#"impl channel::Guest for Plugin {
    /// Deliver one notification. Use host::http::fetch to reach your service.
    fn send(message: Message) -> Result<(), Error> {
        host::log::info(&format!("would send: {}", message.title));
        Ok(())
    }
}"#,
        },
        "exchange-adapter" => WorldTemplate {
            permissions: "secrets = [\"sign:exchange\"]\n# net = [\"api.your-exchange.com\"]\n",
            provides: "services = [\"exchange:{{short}}\"]\n",
            events: "",
            imports: "use sealpilot_plugin::exchange_adapter::{self, Fill, HistoryRequest};",
            body: r#"impl exchange_adapter::Guest for Plugin {
    /// Fetch fills. Requests are signed by the kernel (host::vault::sign);
    /// the plugin never sees the key.
    fn history(req: HistoryRequest) -> Result<Vec<Fill>, Error> {
        let _ = req;
        Ok(Vec::new())
    }
}"#,
        },
        "rule-engine" => WorldTemplate {
            permissions: "read = [\"trades\", \"rules\"]\n",
            provides: "services = [\"rules:{{short}}\"]\n",
            events: "listen = [\"trade.opened@1\", \"trade.closed@1\"]\n",
            imports: "use sealpilot_plugin::rule_engine::{self, Evaluation, Verdict};",
            body: r#"impl rule_engine::Guest for Plugin {
    /// Evaluate the rule set against one trade; return broken rules.
    fn evaluate(input: Evaluation) -> Result<Vec<Verdict>, Error> {
        let _ = input;
        Ok(Vec::new())
    }
}"#,
        },
        "ai-tool" => WorldTemplate {
            permissions: "read = [\"trades\"]\nllm = { use = true, purpose = { zh = \"总结近期交易\", en = \"Summarise recent trades\" } }\n",
            provides: "",
            events: "",
            imports: "use sealpilot_plugin::ai_tool::{self, ToolSpec};",
            body: r#"impl ai_tool::Guest for Plugin {
    fn describe() -> ToolSpec {
        ToolSpec::new("{{short}}", "Describe what this tool does")
    }

    /// Requests go through the kernel's gateway; the privacy filter is always on.
    fn call(args: String) -> Result<String, Error> {
        let _ = args;
        Ok(String::from("{}"))
    }
}"#,
        },
        _ => unreachable!(),
    }
}

fn render(t: &str, id: &str, short: &str, crate_name: &str) -> String {
    t.replace("{{id}}", id)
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
    );

    let cargo_toml = r(r#"[package]
name = "{{crate}}"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
crate-type = ["cdylib"]

[dependencies]
sealpilot-plugin = "{{sdk}}"

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = "debuginfo"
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
//! The host calls the exports below; everything the plugin can do goes through
//! `sealpilot_plugin::host`, and each call is checked against plugin.toml.

use sealpilot_plugin::{{export, host, Config, Error, Event, Request, Response}};
{imports}

struct Plugin;

impl sealpilot_plugin::Guest for Plugin {{
    /// Called when the plugin is enabled or its settings change.
    fn init(config: Config) -> Result<(), Error> {{
        let _ = config;
        host::log::info("{id} ready");
        Ok(())
    }}

    /// Called for every event listed under [events].listen.
    fn on_event(event: Event) -> Result<(), Error> {{
        host::log::debug(&format!("event {{}}", event.name));
        Ok(())
    }}

    /// Called for requests to /api/p/{id}/… (needs routes = ["api"]).
    fn handle(route: String, request: Request) -> Result<Response, Error> {{
        let _ = (route, request);
        Ok(Response::not_found())
    }}
}}

{body}

export!(Plugin);
"#,
        world = opts.world,
        imports = w.imports,
        body = r(w.body),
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

`sp-plugin build` needs `rustup` and `wasm-tools`{client_note}.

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
