//! Shared fixtures for the integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub const MANIFEST: &str = r#"
id = "acme.heatmap"
name = { zh = "热力图", en = "Heatmap" }
description = { zh = "按小时显示盈亏。", en = "Profit and loss by hour." }
version = "1.0.0"
api = "1"
kind = "wasm"
world = "analyzer"
default = "off"
license = "MIT"
repository = "https://github.com/acme/heatmap"

[inject]
required = ["trades"]

[permissions]
read = ["trades"]
ui = ["dashboard.card"]

[events]
listen = ["trade.closed@1"]

[storage]
migrations = "migrations"

[client]
entry = "client/index.tsx"
"#;

/// Component fixtures built by the WASM host's test suite.
pub fn fixture(name: &str) -> Vec<u8> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../wasm-host/tests/fixtures")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// A real analyzer component (acme.stats from plugins-examples).
pub fn component() -> Vec<u8> {
    fixture("acme-stats.wasm")
}

pub fn write(dir: &Path, rel: &str, content: impl AsRef<[u8]>) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// A complete plugin directory ready to pack.
pub fn plugin_dir(dir: &Path, manifest: &str) -> PathBuf {
    write(dir, "plugin.toml", manifest);
    write(dir, "plugin.wasm", component());
    write(dir, "Cargo.toml", "[package]\nname = \"acme-heatmap\"\n");
    write(dir, "Cargo.lock", "version = 4\n");
    write(
        dir,
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1\"\ntargets = [\"wasm32-unknown-unknown\"]\n",
    );
    write(dir, "i18n/zh.json", r#"{"title": "热力图"}"#);
    write(dir, "i18n/en.json", r#"{"title": "Heatmap"}"#);
    write(
        dir,
        "migrations/0001_init.sql",
        "CREATE TABLE p_acme_heatmap__cells (hour INTEGER PRIMARY KEY, pnl REAL);\n",
    );
    write(
        dir,
        "client/index.tsx",
        "export default definePlugin({ id: 'acme.heatmap', apply() {} });\n",
    );
    write(
        dir,
        "client/dist/index.js",
        "export default { id: 'acme.heatmap' };\n",
    );
    write(dir, "client/dist/assets/style.css", "body{}\n");
    write(dir, "demo/trades.json", "[]\n");
    write(dir, "README.md", "# heatmap\n");
    write(dir, "LICENSE", "MIT\n");
    // Not packed:
    write(dir, ".DS_Store", "junk");
    write(dir, "src/lib.rs", "// source is not packed\n");
    write(dir, "client/dist/.cache", "junk");
    dir.to_path_buf()
}

pub fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_sp-plugin"))
}

pub fn run(args: &[&str]) -> Output {
    bin().args(args).output().unwrap()
}

pub fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

pub fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

pub fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
