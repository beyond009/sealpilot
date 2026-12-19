// The web UI is embedded from web/dist. Make sure the folder exists so a backend-only build works;
// without a UI build the server answers with a short page saying so.
fn main() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(&dist).expect("create web/dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>SealPilot</title><p>The web UI is not built. Run <code>npm run build</code> in <code>web/</code>.",
        )
        .expect("write placeholder");
    }
    // Browser bundles of built-in plugins (`web/dist/plugins/<id>/client.js`), embedded separately.
    std::fs::create_dir_all(dist.join("plugins")).expect("create web/dist/plugins");
    println!("cargo:rerun-if-changed=../../web/dist");
    println!("cargo:rerun-if-changed=migrations");
}
