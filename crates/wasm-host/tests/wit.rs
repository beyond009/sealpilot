//! The host's world tables match `wit/sealpilot-plugin.wit`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use sealpilot_wasm_host::inspect::{PACKAGE, PACKAGE_VERSION};
use sealpilot_wasm_host::World;
use wit_parser::{Resolve, WorldItem, WorldKey};

fn names(resolve: &Resolve, items: &wit_parser::IndexMap<WorldKey, WorldItem>) -> BTreeSet<String> {
    items
        .iter()
        .map(|(key, item)| match (key, item) {
            (WorldKey::Interface(id), WorldItem::Interface { .. }) => {
                resolve.interfaces[*id].name.clone().unwrap()
            }
            other => panic!("plugin worlds only use interfaces, found {other:?}"),
        })
        .collect()
}

#[test]
fn world_tables_match_the_wit() {
    let wit = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../wit");
    let mut resolve = Resolve::default();
    let (pkg, _) = resolve.push_path(&wit).unwrap();
    let package = &resolve.packages[pkg];
    assert_eq!(
        format!("{}:{}", package.name.namespace, package.name.name),
        PACKAGE
    );
    assert_eq!(
        package.name.version.as_ref().unwrap().to_string(),
        PACKAGE_VERSION
    );

    let mut seen = BTreeSet::new();
    for world in World::ALL {
        let id = package.worlds[world.name()];
        let w = &resolve.worlds[id];
        let imports = names(&resolve, &w.imports);
        let exports = names(&resolve, &w.exports);
        let want_imports: BTreeSet<String> =
            world.imports().iter().map(|s| s.to_string()).collect();
        let want_exports: BTreeSet<String> =
            world.exports().iter().map(|s| s.to_string()).collect();
        assert_eq!(imports, want_imports, "{world} imports");
        assert_eq!(exports, want_exports, "{world} exports");
        seen.insert(world.name().to_string());
    }
    // The only other worlds are the SDK and host helpers.
    let all: BTreeSet<String> = package.worlds.keys().cloned().collect();
    let helpers: BTreeSet<String> = all.difference(&seen).cloned().collect();
    assert_eq!(helpers, ["host", "imports"].map(String::from).into());
}

#[test]
fn every_function_is_documented() {
    let wit = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../wit");
    let mut resolve = Resolve::default();
    let (pkg, _) = resolve.push_path(&wit).unwrap();
    for (_, id) in &resolve.packages[pkg].interfaces {
        let iface = &resolve.interfaces[*id];
        assert!(iface.docs.contents.is_some(), "interface {:?}", iface.name);
        for (name, f) in &iface.functions {
            assert!(
                f.docs.contents.is_some(),
                "{:?}.{name} has no docs",
                iface.name
            );
        }
    }
    for (name, id) in &resolve.packages[pkg].worlds {
        assert!(resolve.worlds[*id].docs.contents.is_some(), "world {name}");
    }
}
