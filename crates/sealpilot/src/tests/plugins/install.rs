//! Signed packages, the marketplace and process plugins, end to end through the app router (RFC 0001, P7/P8):
//! install → run → upgrade → rollback → uninstall with data, every refusal, the market index and revocation,
//! and the process plugin token and permission checks.

use super::*;
use crate::plug::install::{Fetcher, DEFAULT_INDEX_URL};
use sp_plugin::index::{self, BuildOptions, Index, Revocation, Revoked};
use sp_plugin::sign::{self, SecretKey};
use sp_plugin::spx::{self, PackOptions};
use sp_plugin::verify::TrustedKey;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const HEATMAP: &str = r#"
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

fn write(dir: &Path, rel: &str, content: impl AsRef<[u8]>) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// A canonical `.spx` of the heatmap example, with this manifest and component.
fn pack(manifest: &str, wasm: &str) -> Vec<u8> {
    pack_with(manifest, wasm, &[])
}

/// [`pack`] with extra files (more migrations).
fn pack_with(manifest: &str, wasm: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    for (rel, text) in extra {
        write(d, rel, text);
    }
    write(d, "plugin.toml", manifest);
    write(d, "plugin.wasm", std::fs::read(fixture(wasm)).unwrap());
    write(d, "Cargo.toml", "[package]\nname = \"acme-heatmap\"\n");
    write(d, "Cargo.lock", "version = 4\n");
    write(
        d,
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1\"\ntargets = [\"wasm32-unknown-unknown\"]\n",
    );
    write(d, "i18n/zh.json", r#"{"title": "热力图"}"#);
    write(d, "i18n/en.json", r#"{"title": "Heatmap"}"#);
    let id = manifest
        .lines()
        .find_map(|l| l.strip_prefix("id = \""))
        .and_then(|l| l.strip_suffix('"'))
        .unwrap();
    write(
        d,
        "migrations/0001_init.sql",
        format!(
            "CREATE TABLE {} (hour INTEGER PRIMARY KEY, pnl REAL);\n",
            sp_plugin::manifest::table_prefix(id) + "cells"
        ),
    );
    write(d, "client/index.tsx", "export default {};\n");
    write(
        d,
        "client/dist/index.js",
        "export default { id: 'acme.heatmap' };\n",
    );
    write(d, "README.md", "# heatmap\n");
    write(d, "LICENSE", "MIT\n");
    spx::pack(d, &PackOptions::default()).unwrap().1
}

fn version(manifest: &str, v: &str) -> String {
    manifest.replace("version = \"1.0.0\"", &format!("version = \"{v}\""))
}

fn sign_file(sk: &SecretKey, bytes: &[u8], extra: &[(&str, &str)]) -> String {
    let sha = spx::sha256_hex(bytes);
    let mut fields = vec![("timestamp", "0"), ("sha256", sha.as_str())];
    fields.extend_from_slice(extra);
    let tc = sign::trusted_comment(&fields).unwrap();
    sk.sign(bytes, &tc, "test").unwrap().to_minisign()
}

fn sign_pkg(sk: &SecretKey, bytes: &[u8]) -> String {
    let p = spx::open_bytes(bytes).unwrap();
    let file = p.file_name();
    sign_file(
        sk,
        bytes,
        &[
            ("file", &file),
            ("id", &p.manifest.id),
            ("version", &p.manifest.version),
        ],
    )
}

fn trust(state: &AppState, sk: &SecretKey) {
    trust_key(state, sk.public());
}

fn trust_key(state: &AppState, key: sign::PublicKey) {
    *state.plug.install.official.write().unwrap() = vec![TrustedKey {
        name: "test marketplace".into(),
        key,
        official: true,
    }];
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let st = res.status();
    let b = axum::body::to_bytes(res.into_body(), 8 << 20)
        .await
        .unwrap();
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn upload(app: &Router, c: &str, pkg: &[u8], sig: &str) -> (StatusCode, Value) {
    let b = "sp-test-boundary-7f3a";
    let mut body = Vec::new();
    for (name, file, data) in [
        ("package", "p.spx", pkg),
        ("signature", "p.spx.minisig", sig.as_bytes()),
    ] {
        body.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    send(
        app,
        Request::post("/api/kernel/install/upload")
            .header("cookie", c)
            .header("content-type", format!("multipart/form-data; boundary={b}"))
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}

async fn get(app: &Router, c: &str, uri: &str) -> (StatusCode, Value) {
    let (st, v, _) = call(app, "GET", uri, json!({}), Some(c)).await;
    (st, v)
}

async fn post(app: &Router, c: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let (st, v, _) = call(app, "POST", uri, body, Some(c)).await;
    (st, v)
}

async fn confirm(app: &Router, c: &str, staged: &Value, consent: Value) -> (StatusCode, Value) {
    post(
        app,
        c,
        "/api/kernel/install/confirm",
        json!({"token": staged["token"], "consent": consent, "enable": true}),
    )
    .await
}

async fn tables(state: &AppState, prefix: &str) -> Vec<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE ?",
    )
    .bind(format!("{prefix}%"))
    .fetch_all(&state.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn install_run_upgrade_rollback_uninstall() {
    let (app, state, dir) = app().await;
    let c = login(&app).await;
    let sk = SecretKey::generate().unwrap();
    trust(&state, &sk);

    // Stage: verified, consent payload, nothing on disk yet.
    let v1 = pack(HEATMAP, "acme-stats.wasm");
    let (st, staged) = upload(&app, &c, &v1, &sign_pkg(&sk, &v1)).await;
    assert_eq!(st, StatusCode::OK, "{staged}");
    assert_eq!(staged["id"], "acme.heatmap");
    assert_eq!(staged["trust"], "reviewed");
    assert_eq!(staged["signer"]["official"], true);
    assert_eq!(staged["sha256"], spx::sha256_hex(&v1));
    assert!(staged["upgrade"].is_null());
    let perms: Vec<&str> = staged["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["permission"].as_str().unwrap())
        .collect();
    assert!(
        perms.contains(&"read:trades") && perms.contains(&"ui:dashboard.card"),
        "{perms:?}"
    );
    assert!(staged["permissions"][0]["risk"].is_string());
    assert_eq!(
        staged["consent_required"].as_array().unwrap().len(),
        perms.len(),
        "a new install needs consent to everything"
    );
    assert!(!dir.path().join("plugins/installed/acme.heatmap").exists());

    // Consent must name every permission.
    let (st, v) = confirm(&app, &c, &staged, json!(["read:trades"])).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["details"]["code"], "consent_required");
    let (st, v) = confirm(&app, &c, &staged, staged["consent_required"].clone()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["installed"]["version"], "1.0.0");
    assert_eq!(v["plugin"]["trust"], "reviewed");
    assert_eq!(v["plugin"]["source"], "package");
    assert_eq!(v["plugin"]["enabled"], true);
    assert_eq!(v["plugin"]["status"]["state"], "active", "{v}");
    // A token is used once.
    let (st, _) = confirm(&app, &c, &staged, staged["consent_required"].clone()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // On disk, in plugins.lock, migrations run under the namespace.
    let vdir = dir.path().join("plugins/installed/acme.heatmap/1.0.0");
    assert!(vdir.join("package.spx").is_file() && vdir.join("package.spx.minisig").is_file());
    assert!(vdir.join("plugin.wasm").is_file());
    let lock: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("plugins/plugins.lock")).unwrap())
            .unwrap();
    let e = &lock["plugins"][0];
    assert_eq!(e["id"], "acme.heatmap");
    assert_eq!(e["sha256"], spx::sha256_hex(&v1));
    assert_eq!(e["signer_key_id"], sign::key_id_hex(&sk.public().key_id));
    assert!(e["installed_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(e["attestation"]["status"], "none");
    assert_eq!(
        tables(&state, "p_acme_heatmap__").await,
        vec!["p_acme_heatmap__cells"]
    );

    // It runs: the analyzer answers through the WASM host.
    let reply = state.plug.wasm.find("acme.heatmap").expect("loaded");
    assert_eq!(reply.trust, sealpilot_kernel::Trust::Reviewed);
    // Only the browser part is served.
    for (file, ok) in [
        ("client/index.js", true),
        ("plugin.wasm", false),
        ("package.spx", false),
        ("plugin.toml", false),
        ("migrations/0001_init.sql", false),
    ] {
        let (st, _) = send(
            &app,
            Request::get(format!("/plugins/acme.heatmap/{file}"))
                .header("cookie", &c)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st == StatusCode::OK, ok, "{file}: {st}");
    }

    // Upgrade with a widened permission: the diff, and re-consent to just that.
    let v2m = version(HEATMAP, "1.1.0").replace(
        "ui = [\"dashboard.card\"]",
        "ui = [\"dashboard.card\"]\nnotify = true",
    );
    let v2 = pack(&v2m, "acme-stats.wasm");
    let (st, staged) = upload(&app, &c, &v2, &sign_pkg(&sk, &v2)).await;
    assert_eq!(st, StatusCode::OK, "{staged}");
    assert_eq!(staged["upgrade"]["from"], "1.0.0");
    assert_eq!(staged["upgrade"]["widened"], true);
    assert_eq!(staged["consent_required"], json!(["notify:send"]));
    let lines = staged["upgrade"]["diff"]["lines"].as_array().unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l["permission"] == "notify:send" && l["change"] == "added"),
        "{lines:?}"
    );
    let (st, v) = confirm(&app, &c, &staged, json!([])).await;
    assert_eq!(st, StatusCode::CONFLICT, "widened without consent: {v}");
    assert_eq!(v["details"]["details"]["missing"], json!(["notify:send"]));
    let (st, v) = confirm(&app, &c, &staged, json!(["notify:send"])).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["installed"]["version"], "1.1.0");
    assert_eq!(v["installed"]["previous"]["version"], "1.0.0");
    assert_eq!(
        v["plugin"]["enabled"], true,
        "a running plugin keeps running"
    );
    assert_eq!(v["plugin"]["version"], "1.1.0");
    assert!(v["plugin"]["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["permission"] == "notify:send"));
    assert_eq!(
        tables(&state, "p_acme_heatmap__").await.len(),
        1,
        "data kept"
    );

    // The same version again is refused; so is the same version from different bytes.
    let (st, v) = upload(&app, &c, &v2, &sign_pkg(&sk, &v2)).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");

    // A narrower upgrade needs no re-consent.
    let v3 = pack(&version(HEATMAP, "1.2.0"), "acme-stats.wasm");
    let (_, staged) = upload(&app, &c, &v3, &sign_pkg(&sk, &v3)).await;
    assert_eq!(staged["consent_required"], json!([]));
    assert_eq!(staged["upgrade"]["widened"], false);
    let (st, v) = confirm(&app, &c, &staged, json!([])).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // Only the current and previous versions are kept.
    let kept: Vec<String> = std::fs::read_dir(dir.path().join("plugins/installed/acme.heatmap"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(!kept.contains(&"1.0.0".to_string()));

    // One click back.
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/rollback",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["installed"]["version"], "1.1.0");
    assert_eq!(v["installed"]["previous"]["version"], "1.2.0");
    assert_eq!(v["plugin"]["version"], "1.1.0");
    assert_eq!(v["plugin"]["enabled"], true);

    // Uninstall with data: tables, KV and files go.
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/uninstall",
        json!({"purge_data": true}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["dropped_tables"], json!(["p_acme_heatmap__cells"]));
    assert_eq!(v["package_removed"], true);
    assert!(tables(&state, "p_acme_heatmap__").await.is_empty());
    assert!(!dir.path().join("plugins/installed/acme.heatmap").exists());
    let (_, v) = get(&app, &c, "/api/kernel/installed").await;
    assert_eq!(v["plugins"], json!([]));
    let (_, v) = get(&app, &c, "/api/kernel/plugins").await;
    assert!(!v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "acme.heatmap"));
}

#[tokio::test]
async fn installed_packages_load_again_at_start_and_tampering_on_disk_is_caught() {
    let dir = tempfile::tempdir().unwrap();
    let sk = SecretKey::generate().unwrap();
    let boot = |dir: std::path::PathBuf, key: sign::PublicKey| async move {
        let db = open_db(&dir.join("t.db")).await.unwrap();
        let state = build_state(
            db,
            crypto::Sealer::new(&[1; 32]),
            false,
            Some("tok".into()),
            dir,
        )
        .await
        .unwrap();
        trust_key(&state, key);
        plug::ready(&state).await;
        (router(state.clone()), state)
    };
    {
        let (app, _state) = boot(dir.path().to_path_buf(), sk.public()).await;
        let c = login(&app).await;
        let v1 = pack(HEATMAP, "acme-stats.wasm");
        let (_, staged) = upload(&app, &c, &v1, &sign_pkg(&sk, &v1)).await;
        let (st, v) = confirm(&app, &c, &staged, staged["consent_required"].clone()).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    {
        let (_app, state) = boot(dir.path().to_path_buf(), sk.public()).await;
        let p = state
            .kernel
            .status()
            .into_iter()
            .find(|p| p.id == "acme.heatmap")
            .expect("loaded again");
        assert!(p.enabled);
    }
    // Someone edits the installed package: it no longer loads, and the page says why.
    let pkg = dir
        .path()
        .join("plugins/installed/acme.heatmap/1.0.0/package.spx");
    let mut b = std::fs::read(&pkg).unwrap();
    let n = b.len();
    b[n / 2] ^= 1;
    std::fs::write(&pkg, b).unwrap();
    let (_app, state) = boot(dir.path().to_path_buf(), sk.public()).await;
    assert!(state.kernel.manifest("acme.heatmap").is_none());
    let problems = state.plug.install.problems();
    assert!(problems["acme.heatmap"].contains("changed"), "{problems:?}");
}

#[tokio::test]
async fn bad_packages_are_refused() {
    let (app, state, dir) = app().await;
    let c = login(&app).await;
    let sk = SecretKey::generate().unwrap();
    trust(&state, &sk);
    let good = pack(HEATMAP, "acme-stats.wasm");
    let sig = sign_pkg(&sk, &good);

    let refused = |v: &Value| {
        v["details"]["refused"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };

    // Tampered zip.
    let mut tampered = good.clone();
    let n = tampered.len();
    tampered[n / 2] ^= 1;
    let (st, v) = upload(&app, &c, &tampered, &sig).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(refused(&v), "bad_signature");

    // A valid zip that is not canonical (re-signed, so only the format check can catch it).
    let mut files = spx::read_zip(&good).unwrap();
    files.insert("extra.txt".into(), b"not in MANIFEST.sha256".to_vec());
    let odd = spx::write_zip(&files).unwrap();
    let (st, v) = upload(
        &app,
        &c,
        &odd,
        &sign_file(&sk, &odd, &[("id", "acme.heatmap"), ("version", "1.0.0")]),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(refused(&v), "format", "{v}");

    // Signed by a key nobody trusts.
    let other = SecretKey::generate().unwrap();
    let (st, v) = upload(&app, &c, &good, &sign_pkg(&other, &good)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused(&v), "untrusted_key");

    // A good signature for another file.
    let v2 = pack(&version(HEATMAP, "2.0.0"), "acme-stats.wasm");
    let (st, v) = upload(&app, &c, &good, &sign_pkg(&sk, &v2)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused(&v), "bad_signature", "{v}");

    // Garbage as the signature.
    let (st, v) = upload(&app, &c, &good, "nope").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused(&v), "bad_signature_file");

    // Imports outside the allowlist (WASI): stopped by `inspect` even when properly signed.
    let wasi = pack(
        &HEATMAP.replace("acme.heatmap", "acme.wasi"),
        "hostile-wasi.wasm",
    );
    let (st, v) = upload(&app, &c, &wasi, &sign_pkg(&sk, &wasi)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(refused(&v), "inspect", "{v}");

    // A reserved id signed by a third-party key: lint refuses it.
    let third = SecretKey::generate().unwrap();
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/install/keys",
        json!({"name": "Acme Labs", "key": third.public().to_base64()}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let ai = pack(
        &HEATMAP.replace("acme.heatmap", "ai.heatmap"),
        "acme-stats.wasm",
    );
    let (st, v) = upload(&app, &c, &ai, &sign_pkg(&third, &ai)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(refused(&v), "lint", "{v}");

    // A third-party key is trusted, at developer tier.
    let (st, v) = upload(&app, &c, &good, &sign_pkg(&third, &good)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["trust"], "developer");
    assert_eq!(v["signer"]["name"], "Acme Labs");

    // Over the size cap: refused before anything else is read.
    let big = vec![0u8; spx::MAX_SPX_BYTES + 1];
    let (st, _) = upload(&app, &c, &big, &sig).await;
    assert!(
        st == StatusCode::UNPROCESSABLE_ENTITY
            || st == StatusCode::PAYLOAD_TOO_LARGE
            || st == StatusCode::BAD_REQUEST,
        "{st}"
    );

    // Nothing was installed by any of this.
    assert!(!dir.path().join("plugins/installed").exists());
    assert!(state.kernel.manifest("acme.wasi").is_none());
}

/// Serves files from memory, and counts requests.
#[derive(Default, Clone)]
struct MockMarket {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    hits: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Fetcher for MockMarket {
    async fn get(&self, url: &str, max: usize) -> anyhow::Result<Vec<u8>> {
        self.hits.lock().unwrap().push(url.to_string());
        let b = self
            .files
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("404 {url}"))?;
        anyhow::ensure!(b.len() <= max, "too large");
        Ok(b)
    }
}

const BASE: &str = "https://market.test/";

impl MockMarket {
    fn put(&self, rel: &str, b: impl Into<Vec<u8>>) {
        self.files
            .lock()
            .unwrap()
            .insert(format!("{BASE}{rel}"), b.into());
    }

    /// Publishes packages (signed) and a signed index and revocation list.
    fn publish(
        &self,
        sk: &SecretKey,
        pkgs: &[&[u8]],
        revoked: &Revoked,
        attestation: Option<&str>,
    ) {
        let opts = BuildOptions {
            base_url: format!("{BASE}dl/"),
            attestation_url: attestation.map(str::to_string),
            published_at: "2026-12-01T00:00:00Z".into(),
            generated_at: "2026-12-01T00:00:00Z".into(),
            ..BuildOptions::default()
        };
        let mut entries = Vec::new();
        for p in pkgs {
            let s = spx::open_bytes(p).unwrap();
            let e = index::entry_for(&s, None, &opts);
            self.put(&format!("dl/{}", s.file_name()), p.to_vec());
            self.put(&format!("dl/{}.minisig", s.file_name()), sign_pkg(sk, p));
            entries.push(e);
        }
        let idx = Index {
            schema: index::INDEX_SCHEMA,
            generated_at: "2026-12-01T00:00:00Z".into(),
            plugins: entries,
        };
        let ij = index::to_json(&idx);
        self.put(
            "index.json.minisig",
            sign_file(sk, ij.as_bytes(), &[("file", "index.json")]),
        );
        self.put("index.json", ij);
        let rj = index::to_json(revoked);
        self.put(
            "revoked.json.minisig",
            sign_file(sk, rj.as_bytes(), &[("file", "revoked.json")]),
        );
        self.put("revoked.json", rj);
    }
}

#[derive(Default)]
struct Inbox(Mutex<Vec<sealpilot_kernel::Notification>>);

#[async_trait::async_trait]
impl sealpilot_kernel::NotifyChannel for Inbox {
    async fn send(&self, n: &sealpilot_kernel::Notification) -> sealpilot_kernel::Result<()> {
        self.0.lock().unwrap().push(n.clone());
        Ok(())
    }
}

#[tokio::test]
async fn market_index_install_update_and_revocation() {
    let (app, state, _dir) = app().await;
    let c = login(&app).await;
    let sk = SecretKey::generate().unwrap();
    trust(&state, &sk);
    let market = MockMarket::default();
    *state.plug.install.fetcher.write().unwrap() = Arc::new(market.clone());
    let inbox = Arc::new(Inbox::default());
    state
        .kernel
        .provide::<dyn sealpilot_kernel::NotifyChannel>("inbox", inbox.clone())
        .unwrap();

    // Never configured: the official marketplace. It is not reachable (here: 404, as while its repository is
    // private), which the Market tab shows as "not public yet", not as a network error.
    let (_, v) = get(&app, &c, "/api/kernel/install/settings").await;
    assert_eq!(v["index_url"], DEFAULT_INDEX_URL);
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(v["details"]["code"], "fetch");
    assert_eq!(v["details"]["details"]["reason"], "not_public");
    assert_eq!(
        *market.hits.lock().unwrap(),
        vec![format!("{DEFAULT_INDEX_URL}index.json")]
    );

    // Turned off (the field cleared): a friendly empty state, nothing fetched, and the default does not come back.
    let (st, v) = call(
        &app,
        "PUT",
        "/api/kernel/install/index-url",
        json!({"url": ""}),
        Some(&c),
    )
    .await
    .into_parts();
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["index_url"].is_null());
    market.hits.lock().unwrap().clear();
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["configured"], false);
    let (_, v) = get(&app, &c, "/api/kernel/install/settings").await;
    assert!(v["index_url"].is_null());
    assert!(market.hits.lock().unwrap().is_empty());

    let (st, v) = call(
        &app,
        "PUT",
        "/api/kernel/install/index-url",
        json!({"url": "http://market.test/"}),
        Some(&c),
    )
    .await
    .into_parts();
    assert_eq!(st, StatusCode::BAD_REQUEST, "plain http is refused: {v}");
    let (st, v) = call(
        &app,
        "PUT",
        "/api/kernel/install/index-url",
        json!({"url": "https://market.test/index.json"}),
        Some(&c),
    )
    .await
    .into_parts();
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["index_url"], BASE);

    let v1 = pack(HEATMAP, "acme-stats.wasm");
    market.publish(&sk, &[&v1], &Revoked::default(), None);
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["configured"], true);
    assert_eq!(v["signer"]["official"], true);
    let p = &v["plugins"][0];
    assert_eq!(p["entry"]["id"], "acme.heatmap");
    assert_eq!(p["tier"], "reviewed");
    assert!(p["installed_version"].is_null());
    assert!(p["entry"]["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["permission"] == "read:trades"));

    // A tampered index, or one signed by a stranger, is refused.
    let good_index = market.files.lock().unwrap()[&format!("{BASE}index.json")].clone();
    market.put(
        "index.json",
        String::from_utf8(good_index.clone())
            .unwrap()
            .replace("1.0.0", "1.0.1"),
    );
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["details"]["refused"], "bad_signature");
    let stranger = SecretKey::generate().unwrap();
    market.put("index.json", good_index.clone());
    market.put("index.json.minisig", sign_file(&stranger, &good_index, &[]));
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["details"]["refused"], "untrusted_key");
    market.publish(&sk, &[&v1], &Revoked::default(), None);

    // Install from the market: downloaded, checked against the index entry, consent, installed.
    let (st, staged) = post(
        &app,
        &c,
        "/api/kernel/install/market",
        json!({"id": "acme.heatmap"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{staged}");
    assert_eq!(staged["source"], "market");
    let (st, v) = confirm(&app, &c, &staged, staged["consent_required"].clone()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["installed"]["source"], "market");

    // A download that does not match the index is refused.
    let v2 = pack(&version(HEATMAP, "1.1.0"), "acme-stats.wasm");
    market.publish(&sk, &[&v2], &Revoked::default(), None);
    let (_, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(v["plugins"][0]["installed_version"], "1.0.0");
    assert_eq!(v["plugins"][0]["update_available"], true);
    market.put("dl/acme.heatmap-1.1.0.spx", v1.clone());
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/install/market",
        json!({"id": "acme.heatmap"}),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["details"]["refused"], "mismatch");

    // An attestation that does not verify stops the install (fail closed).
    market.publish(
        &sk,
        &[&v2],
        &Revoked::default(),
        Some("https://github.com/sealpilot/market/releases/download/{tag}/{file}.sigstore.json"),
    );
    let (_, v) = get(&app, &c, "/api/kernel/market").await;
    let att = v["plugins"][0]["entry"]["attestation_url"]
        .as_str()
        .unwrap()
        .to_string();
    market.files.lock().unwrap().insert(
        att,
        include_bytes!("../../plug/testdata/uv-0.14.0.sigstore.json").to_vec(),
    );
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/install/market",
        json!({"id": "acme.heatmap"}),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["details"]["code"], "attestation");

    // Revocation: the installed version is stopped, marked, blocked, and the owner told once.
    let mut r = Revoked::default();
    r.add(Revocation {
        id: "acme.heatmap".into(),
        versions: vec!["1.0.0".into()],
        sha256: vec![],
        reason: "sends trade data to an undisclosed server".into(),
        revoked_at: "2026-12-18T00:00:00Z".into(),
    })
    .unwrap();
    market.publish(&sk, &[&v1], &r, None);
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["newly_revoked"], json!(["acme.heatmap"]));
    assert_eq!(
        v["plugins"][0]["revoked"]["reason"],
        "sends trade data to an undisclosed server"
    );
    let p = state
        .kernel
        .status()
        .into_iter()
        .find(|p| p.id == "acme.heatmap")
        .unwrap();
    assert!(!p.enabled, "revoked plugins are turned off");
    let sent = inbox.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].plugin, "kernel");
    assert!(sent[0].title.contains("acme.heatmap") && sent[0].body.contains("undisclosed"));
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/enable",
        json!({}),
    )
    .await;
    assert_ne!(
        st,
        StatusCode::OK,
        "a revoked plugin cannot be turned back on: {v}"
    );
    let (_, v) = get(&app, &c, "/api/kernel/installed").await;
    assert!(v["plugins"][0]["revoked"]["reason"].is_string());
    // Checking again does not notify again.
    let (_, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(v["newly_revoked"], json!([]));
    assert_eq!(inbox.0.lock().unwrap().len(), 1);
    // And a revoked version cannot be installed.
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/uninstall",
        json!({"purge_data": false}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = upload(&app, &c, &v1, &sign_pkg(&sk, &v1)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["details"]["refused"], "revoked");

    // Every request went to the configured index: no other host was contacted.
    assert!(market
        .hits
        .lock()
        .unwrap()
        .iter()
        .all(|u| u.starts_with(BASE) || u.starts_with("https://github.com/sealpilot/market/")));
}

/// The index the marketplace's release workflow published (`beyond009/sealpilot-plugins`, root of `main`),
/// downloaded with an authenticated API call before it was public, verifies against the compiled-in
/// marketplace key when served from [`DEFAULT_INDEX_URL`].
#[tokio::test]
async fn official_marketplace_index_verifies() {
    let (app, state, _dir) = app().await;
    let c = login(&app).await;
    let market = MockMarket::default();
    *state.plug.install.fetcher.write().unwrap() = Arc::new(market.clone());
    for (name, bytes) in [
        (
            "index.json",
            &include_bytes!("../../plug/testdata/marketplace/index.json")[..],
        ),
        (
            "index.json.minisig",
            include_bytes!("../../plug/testdata/marketplace/index.json.minisig"),
        ),
        (
            "revoked.json",
            include_bytes!("../../plug/testdata/marketplace/revoked.json"),
        ),
        (
            "revoked.json.minisig",
            include_bytes!("../../plug/testdata/marketplace/revoked.json.minisig"),
        ),
    ] {
        market
            .files
            .lock()
            .unwrap()
            .insert(format!("{DEFAULT_INDEX_URL}{name}"), bytes.to_vec());
    }

    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["configured"], true);
    assert_eq!(v["index_url"], DEFAULT_INDEX_URL);
    assert_eq!(v["signer"]["official"], true);
    assert_eq!(v["signer"]["key_id"], "5E5DD20719F7F641");
    let p = v["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["entry"]["id"] == "example.stats")
        .expect("example.stats is listed");
    assert_eq!(p["tier"], "reviewed");
    assert_eq!(p["entry"]["version"], "0.1.0");
    assert!(p["revoked"].is_null());

    // One byte changed: refused.
    let mut bad = include_bytes!("../../plug/testdata/marketplace/index.json").to_vec();
    let i = bad.iter().position(|b| *b == b'0').unwrap();
    bad[i] = b'1';
    market
        .files
        .lock()
        .unwrap()
        .insert(format!("{DEFAULT_INDEX_URL}index.json"), bad);
    let (st, v) = get(&app, &c, "/api/kernel/market").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["details"]["refused"], "bad_signature");
}

trait IntoParts {
    fn into_parts(self) -> (StatusCode, Value);
}

impl IntoParts for (StatusCode, Value, Option<String>) {
    fn into_parts(self) -> (StatusCode, Value) {
        (self.0, self.1)
    }
}

const PROC: &str = r#"
id = "acme.proc"
name = { zh = "进程插件", en = "Process plugin" }
version = "0.1.0"
api = "1"
kind = "process"
default = "off"

[permissions]
read = ["trades"]

[events]
listen = ["trade.closed@1"]
"#;

/// Signature header and body of each push the webhook received.
type Pushes = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn rpc(app: &Router, id: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut r = Request::post(format!("/api/kernel/process/{id}/rpc"))
        .header("content-type", "application/json");
    if let Some(t) = token {
        r = r.header("authorization", format!("Bearer {t}"));
    }
    send(app, r.body(Body::from(body.to_string())).unwrap()).await
}

fn req(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params})
}

#[tokio::test]
async fn process_plugins_tokens_and_permissions() {
    let (app, state, _dir) = app().await;
    let c = login(&app).await;

    // A webhook on this machine that records what the kernel pushes.
    let seen: Pushes = Arc::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    {
        let seen = seen.clone();
        let hook = Router::new().route(
            "/hook",
            axum::routing::post(move |h: axum::http::HeaderMap, b: axum::body::Bytes| {
                let seen = seen.clone();
                async move {
                    let sig = h
                        .get("x-sealpilot-signature")
                        .map(|v| v.to_str().unwrap().to_string())
                        .unwrap_or_default();
                    seen.lock().unwrap().push((sig, b.to_vec()));
                    Json(json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}}))
                }
            }),
        );
        tokio::spawn(async move { axum::serve(l, hook).await.unwrap() });
    }
    let webhook = format!("http://{addr}/hook");

    // Developer mode only.
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/process",
        json!({"manifest": PROC, "webhook": webhook}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Webhooks stay on this machine.
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/process",
        json!({"manifest": PROC, "webhook": "http://example.com/hook"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/process",
        json!({"manifest": HEATMAP}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "only kind = process: {v}");

    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/process",
        json!({"manifest": PROC, "webhook": webhook}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_string();
    assert!(v["rpc_url"]
        .as_str()
        .unwrap()
        .ends_with("/api/kernel/process/acme.proc/rpc"));
    // Only the hash is stored.
    let stored: String =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'plugins_process'")
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert!(!stored.contains(&token));
    assert!(stored.contains(&crate::plug::process::hash_token(&token)));

    // No token, a wrong token, or not running.
    let (st, _) = rpc(&app, "acme.proc", None, req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = rpc(
        &app,
        "acme.proc",
        Some("spp_wrong"),
        req("clock.now", json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = rpc(&app, "no.such", Some(&token), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = rpc(&app, "acme.proc", Some(&token), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::CONFLICT, "registered but off: {v}");
    let (st, v) = post(&app, &c, "/api/kernel/plugins/acme.proc/enable", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["source"], "process");
    assert_eq!(v["trust"], "developer");

    // Allowed calls.
    let (st, v) = rpc(&app, "acme.proc", Some(&token), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["result"].as_i64().unwrap() > 0, "{v}");
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        req("plugin.info", json!({})),
    )
    .await;
    assert_eq!(v["result"]["id"], "acme.proc");
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        req("kv.set", json!({"key": "k", "value": "v1"})),
    )
    .await;
    assert!(v["error"].is_null(), "{v}");
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        req("kv.get", json!({"key": "k"})),
    )
    .await;
    assert_eq!(v["result"], "v1");
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        req("trades.query", json!({"limit": 5})),
    )
    .await;
    assert!(v["result"].is_array(), "{v}");
    // A batch, with a notification that gets no answer.
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        json!([req("kv.list", json!({})), {"jsonrpc": "2.0", "method": "log", "params": {"message": "hi"}}]),
    )
    .await;
    assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v[0]["result"], json!(["k"]));

    // Denied calls, exactly as for WASM: the same checks, the same messages.
    for (method, params, needed) in [
        ("notify.send", json!({"title": "x"}), "notify:send"),
        (
            "llm.complete",
            json!({"messages": [{"role": "user", "content": "x"}]}),
            "llm:use",
        ),
        (
            "http.fetch",
            json!({"url": "https://example.com/"}),
            "net:example.com",
        ),
        (
            "events.emit",
            json!({"name": "acme.thing", "version": 1, "payload": {}}),
            "[events] emit = [\"acme.thing@1\"]",
        ),
        (
            "vault.sign",
            json!({"reference": "exchange:1", "hmac_sha256": "AA=="}),
            "secrets:sign:exchange",
        ),
        ("trades.query", json!({"accounts": ["1"]}), ""),
    ] {
        let (st, v) = rpc(&app, "acme.proc", Some(&token), req(method, params)).await;
        assert_eq!(st, StatusCode::OK);
        if needed.is_empty() {
            // read:trades covers every account: allowed.
            assert!(v["error"].is_null(), "{method}: {v}");
            continue;
        }
        assert_eq!(v["error"]["code"], -32001, "{method}: {v}");
        assert_eq!(v["error"]["data"]["needed"], needed, "{method}: {v}");
    }
    let (_, v) = rpc(&app, "acme.proc", Some(&token), req("nope", json!({}))).await;
    assert_eq!(v["error"]["code"], -32601);
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        json!({"id": 1, "method": "clock.now"}),
    )
    .await;
    assert_eq!(v["error"]["code"], -32600);
    let (_, v) = rpc(
        &app,
        "acme.proc",
        Some(&token),
        req("kv.set", json!({"key": "", "value": "x"})),
    )
    .await;
    assert_eq!(v["error"]["code"], -32602, "{v}");
    // Denials are audited.
    state.kernel.flush_audit().await;
    let (_, v) = get(&app, &c, "/api/kernel/audit?plugin=acme.proc").await;
    assert!(
        v["entries"].to_string().contains("denied notify.send"),
        "{v}"
    );

    // Events go to the webhook, signed with sha256(token).
    state
        .kernel
        .emit(TradeClosed {
            account: 1,
            key: "k1".into(),
            trip: serde_json::from_value(trip("k1", 5.0, 0)).unwrap(),
            history_key: None,
            reported: None,
            seen: None,
            test: false,
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while seen.lock().unwrap().is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no push");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (sig, body) = seen.lock().unwrap()[0].clone();
    let pushed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pushed["method"], "event");
    assert_eq!(pushed["params"]["name"], "trade.closed");
    use hmac::{KeyInit, Mac};
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(
        crate::plug::process::hash_token(&token).as_bytes(),
    )
    .unwrap();
    mac.update(&body);
    assert_eq!(
        sig,
        format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
    );

    // Rotate: the old token stops working.
    let (st, v) = post(&app, &c, "/api/kernel/process/acme.proc/token", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let new = v["token"].as_str().unwrap().to_string();
    assert_ne!(new, token);
    let (st, _) = rpc(&app, "acme.proc", Some(&token), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = rpc(&app, "acme.proc", Some(&new), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    // Revoke: nothing works.
    let (st, _, _) = call(
        &app,
        "DELETE",
        "/api/kernel/process/acme.proc/token",
        json!({}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = rpc(&app, "acme.proc", Some(&new), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (_, v) = get(&app, &c, "/api/kernel/process").await;
    assert_eq!(v["processes"][0]["token_set"], false);

    // Developer mode off unloads it; uninstall removes the registration.
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": false}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(state.kernel.manifest("acme.proc").is_none());
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        state.kernel.manifest("acme.proc").is_some(),
        "registrations are kept"
    );
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.proc/uninstall",
        json!({"purge_data": true}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, v) = get(&app, &c, "/api/kernel/process").await;
    assert_eq!(v["processes"], json!([]));
    assert_eq!(v["registered"], json!([]));
}

#[tokio::test]
async fn command_process_plugins_get_a_fresh_token_and_a_clean_environment() {
    let (app, state, dir) = app().await;
    let c = login(&app).await;
    let d = dir.path().join("plugins/process/echo");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("plugin.toml"),
        PROC.replace("acme.proc", "acme.echo"),
    )
    .unwrap();
    std::fs::write(
        d.join("process.toml"),
        "command = [\"sh\", \"-c\", \"env > env.txt; sleep 30\"]\n",
    )
    .unwrap();
    // Off: nothing is loaded or started.
    assert!(state.kernel.manifest("acme.echo").is_none());
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = get(&app, &c, "/api/kernel/process").await;
    assert_eq!(v["processes"][0]["origin"], "command");
    let (st, v) = post(&app, &c, "/api/kernel/plugins/acme.echo/enable", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");

    let env_file = d.join("env.txt");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let env = loop {
        if let Ok(t) = std::fs::read_to_string(&env_file) {
            if t.contains("SEALPILOT_TOKEN=") {
                break t;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the command did not start"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let var = |k: &str| {
        env.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(str::to_string)
    };
    assert_eq!(var("SEALPILOT_PLUGIN_ID").as_deref(), Some("acme.echo"));
    assert!(var("SEALPILOT_RPC_URL")
        .unwrap()
        .ends_with("/api/kernel/process/acme.echo/rpc"));
    // Only the variables the kernel sets (and what `sh` adds itself).
    for l in env.lines() {
        let k = l.split('=').next().unwrap();
        assert!(
            k.starts_with("SEALPILOT_")
                || ["PATH", "HOME", "LANG", "PWD", "SHLVL", "_", "OLDPWD"].contains(&k),
            "leaked into the process environment: {k}"
        );
    }
    let token = var("SEALPILOT_TOKEN").unwrap();
    let (st, v) = rpc(
        &app,
        "acme.echo",
        Some(&token),
        req("plugin.info", json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["result"]["id"], "acme.echo");

    // A restart issues a new token; the old one stops working.
    std::fs::remove_file(&env_file).unwrap();
    let (st, v) = post(&app, &c, "/api/kernel/process/acme.echo/token", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["restarted"], true);
    let (st, _) = rpc(&app, "acme.echo", Some(&token), req("clock.now", json!({}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = post(&app, &c, "/api/kernel/plugins/acme.echo/disable", json!({})).await;
    assert_eq!(st, StatusCode::OK);
}

/// The Python example from `plugins-examples/python-stats`, started by the kernel. Skipped without `python3`.
#[tokio::test]
async fn the_python_example_runs() {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("python3 not found; skipped");
        return;
    }
    let (app, state, dir) = app().await;
    let c = login(&app).await;
    // The kernel calls it on the port the app would listen on; point it at a real server running this router.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    *state.plug.process.rpc_base.lock().unwrap() = format!("http://{addr}");
    let serve = app.clone();
    tokio::spawn(async move { axum::serve(l, serve).await.unwrap() });
    let hook = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins-examples/python-stats");
    let d = dir.path().join("plugins/process/python-stats");
    std::fs::create_dir_all(&d).unwrap();
    for f in ["plugin.toml", "stats.py"] {
        std::fs::copy(src.join(f), d.join(f)).unwrap();
    }
    std::fs::write(
        d.join("process.toml"),
        format!("command = [\"python3\", \"stats.py\"]\nwebhook = \"http://127.0.0.1:{hook}/\"\n"),
    )
    .unwrap();
    let (st, _, _) = call(
        &app,
        "PUT",
        "/api/kernel/dev-mode",
        json!({"on": true}),
        Some(&c),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.pystats/enable",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");

    // It wrote its summary through kv.set.
    let read = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM kernel_kv WHERE plugin = 'acme.pystats' AND key = 'summary'",
        )
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while read().await.is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no summary from the Python plugin"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (st, _) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.pystats/disable",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

/// Rolling back undoes the newer version's migrations with their down scripts; when one has none, the dialog's
/// plan says so and the rollback needs the owner's go-ahead, and then nothing is undone.
#[tokio::test]
async fn rollback_undoes_newer_migrations_or_warns() {
    let (app, state, _dir) = app().await;
    let c = login(&app).await;
    let sk = SecretKey::generate().unwrap();
    trust(&state, &sk);
    let install = |pkg: Vec<u8>| {
        let (app, c, sig) = (app.clone(), c.clone(), sign_pkg(&sk, &pkg));
        async move {
            let (st, staged) = upload(&app, &c, &pkg, &sig).await;
            assert_eq!(st, StatusCode::OK, "{staged}");
            let (st, v) = confirm(&app, &c, &staged, staged["consent_required"].clone()).await;
            assert_eq!(st, StatusCode::OK, "{v}");
        }
    };
    install(pack(HEATMAP, "acme-stats.wasm")).await;
    let reversible = [
        (
            "migrations/0002_notes.sql",
            "CREATE TABLE p_acme_heatmap__notes (k TEXT PRIMARY KEY, v TEXT);\nALTER TABLE p_acme_heatmap__cells ADD COLUMN n INTEGER;\n",
        ),
        (
            "migrations/0002_notes.down.sql",
            "ALTER TABLE p_acme_heatmap__cells DROP COLUMN n;\nDROP TABLE p_acme_heatmap__notes;\n",
        ),
    ];
    install(pack_with(
        &version(HEATMAP, "1.1.0"),
        "acme-stats.wasm",
        &reversible,
    ))
    .await;
    assert_eq!(tables(&state, "p_acme_heatmap__").await.len(), 2);

    let (st, plan) = get(&app, &c, "/api/kernel/plugins/acme.heatmap/rollback").await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    assert_eq!(plan["to"], "1.0.0");
    assert_eq!(plan["keep_through"], 1);
    assert_eq!(plan["revert"], json!([{"version": 2, "reversible": true}]));
    assert_eq!(plan["irreversible"], json!([]));
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/rollback",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["plugin"]["version"], "1.0.0");
    assert_eq!(v["plugin"]["status"]["state"], "active", "{v}");
    assert_eq!(
        tables(&state, "p_acme_heatmap__").await,
        vec!["p_acme_heatmap__cells".to_string()]
    );
    let applied: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM kernel_plugin_migrations WHERE plugin = 'acme.heatmap' ORDER BY version",
    )
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert_eq!(applied, vec![1]);

    // 1.2.0 adds a migration without a down script: the plan warns, and going back needs the go-ahead.
    install(pack_with(
        &version(HEATMAP, "1.2.0"),
        "acme-stats.wasm",
        &[(
            "migrations/0002_more.sql",
            "CREATE TABLE p_acme_heatmap__more (v TEXT);\n",
        )],
    ))
    .await;
    let (_, plan) = get(&app, &c, "/api/kernel/plugins/acme.heatmap/rollback").await;
    assert_eq!(plan["to"], "1.0.0");
    assert_eq!(plan["irreversible"], json!([2]), "{plan}");
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/rollback",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["details"]["code"], "irreversible_migrations");
    assert_eq!(v["details"]["details"]["irreversible"], json!([2]));
    let (_, v) = get(&app, &c, "/api/kernel/plugins").await;
    assert!(v.to_string().contains("1.2.0"), "nothing changed");
    let (st, v) = post(
        &app,
        &c,
        "/api/kernel/plugins/acme.heatmap/rollback",
        json!({"keep_newer_tables": true}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["plugin"]["version"], "1.0.0");
    assert_eq!(tables(&state, "p_acme_heatmap__").await.len(), 2, "kept");
}
