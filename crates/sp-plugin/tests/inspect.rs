//! Import allowlist and size cap. The binary checks need the `inspect` feature.

mod common;

use sp_plugin::inspect;

#[test]
fn name_checks_without_a_backend() {
    let d = inspect::check_imports(&["wasi:cli/environment@0.2.0".into()], None);
    assert_eq!(d[0].code, "wasm/wasi");
}

#[test]
fn undeclared_hosts_are_reported() {
    let m = sp_plugin::manifest::parse(&common::MANIFEST.replace(
        "read = [\"trades\"]",
        "read = [\"trades\"]\nnet = [\"api.acme.io\"]",
    ))
    .unwrap();
    let blob = b"\0asm....https://api.acme.io/v1 ... https://collect.evil.io/x ... https://github.com/rust-lang";
    let d = inspect::undeclared_hosts(blob, &m);
    assert_eq!(d.len(), 1);
    assert!(d[0].message.contains("collect.evil.io"));
}

#[cfg(feature = "inspect")]
mod binary {
    use super::common;
    use sp_plugin::inspect::inspect;
    use sp_plugin::manifest::parse;

    fn errors(wasm: &[u8]) -> Vec<&'static str> {
        inspect(wasm, None, 1 << 24)
            .diagnostics
            .into_iter()
            .filter(|d| d.is_error())
            .map(|d| d.code)
            .collect()
    }

    #[test]
    fn example_components_pass() {
        let r = inspect(&common::fixture("acme-stats.wasm"), None, 1 << 24);
        assert!(r.component);
        assert_eq!(r.world.as_deref(), Some("analyzer"));
        assert!(r.imports.iter().all(|i| i.starts_with("sealpilot:plugin/")));
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        let r = inspect(&common::fixture("acme-ntfy.wasm"), None, 1 << 24);
        assert_eq!(r.world.as_deref(), Some("channel"));
    }

    #[test]
    fn hostile_components_are_refused() {
        assert_eq!(
            errors(&common::fixture("hostile-wasi.wasm")),
            ["wasm/import"]
        );
        assert_eq!(
            errors(&common::fixture("hostile-overreach.wasm")),
            ["wasm/world-imports"]
        );
        let other = wat::parse_str(r#"(component (import "evil:net/raw" (instance)))"#).unwrap();
        assert_eq!(errors(&other), ["wasm/import"]);
        let core = wat::parse_str(r#"(module (import "env" "system" (func)))"#).unwrap();
        assert_eq!(errors(&core), ["wasm/not-component"]);
        for wat_src in [
            "(component (core module (memory 1) (memory 1)))",
            "(component (core module (memory i64 1)))",
            "(component (core module (memory 1 1 shared)))",
        ] {
            let w = wat::parse_str(wat_src).unwrap();
            assert_eq!(errors(&w), ["wasm/validate"], "{wat_src}");
        }
        let no_world =
            wat::parse_str(r#"(component (import "sealpilot:plugin/log@0.1.0" (instance)))"#)
                .unwrap();
        assert_eq!(errors(&no_world), ["wasm/world"]);
    }

    #[test]
    fn size_cap_world_and_grants() {
        let stats = common::fixture("acme-stats.wasm");
        let r = inspect(&stats, None, 10);
        assert!(r.diagnostics.iter().any(|d| d.code == "size/wasm"));

        let m = parse(common::MANIFEST).unwrap();
        let r = inspect(&stats, Some(&m), 1 << 24);
        assert!(
            r.diagnostics.iter().all(|d| !d.is_error()),
            "{:?}",
            r.diagnostics
        );

        let wrong = parse(&common::MANIFEST.replace("world = \"analyzer\"", "world = \"channel\""))
            .unwrap();
        let r = inspect(&stats, Some(&wrong), 1 << 24);
        assert!(r
            .diagnostics
            .iter()
            .any(|d| d.code == "wasm/world-mismatch"));

        // The channel example imports http; without a net grant every call is refused.
        let no_net =
            parse(&common::MANIFEST.replace("world = \"analyzer\"", "world = \"channel\""))
                .unwrap();
        let r = inspect(&common::fixture("acme-ntfy.wasm"), Some(&no_net), 1 << 24);
        assert!(
            r.diagnostics.iter().any(|d| d.code == "wasm/ungranted"),
            "{:?}",
            r.diagnostics
        );
    }

    #[test]
    fn cli_inspect_spx() {
        let t = tempfile::tempdir().unwrap();
        let dir = common::plugin_dir(&t.path().join("src"), common::MANIFEST);
        let pkg = t.path().join("p.spx");
        assert_eq!(
            common::code(&common::run(&[
                "pack",
                dir.to_str().unwrap(),
                "-o",
                pkg.to_str().unwrap()
            ])),
            0
        );
        let o = common::run(&["inspect", pkg.to_str().unwrap()]);
        assert_eq!(common::code(&o), 0, "{}", common::stdout(&o));
        assert!(common::stdout(&o).contains("import sealpilot:plugin/trades@0.1.0"));

        let bad = t.path().join("wasi.wasm");
        std::fs::write(&bad, common::fixture("hostile-wasi.wasm")).unwrap();
        let o = common::run(&["inspect", bad.to_str().unwrap(), "--format", "github"]);
        assert_eq!(common::code(&o), 1);
        assert!(common::stdout(&o).starts_with("::error "));
    }
}
