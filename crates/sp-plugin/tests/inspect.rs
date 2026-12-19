//! Import allowlist and size cap. The binary checks need the `wasm` feature.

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

#[cfg(feature = "wasm")]
mod binary {
    use super::common;
    use sp_plugin::inspect::inspect;
    use sp_plugin::manifest::parse;

    fn errors(wasm: &[u8]) -> Vec<&'static str> {
        inspect(wasm, None, 1 << 20)
            .diagnostics
            .into_iter()
            .filter(|d| d.is_error())
            .map(|d| d.code)
            .collect()
    }

    #[test]
    fn good_component() {
        let r = inspect(&common::component(), None, 1 << 20);
        assert!(r.component);
        assert_eq!(
            r.imports,
            [
                "sealpilot:plugin/log@0.1.0",
                "sealpilot:plugin/trades@0.1.0"
            ]
        );
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    }

    #[test]
    fn hostile_components() {
        let wasi =
            wat::parse_str(r#"(component (import "wasi:filesystem/types@0.2.0" (instance)))"#)
                .unwrap();
        assert_eq!(errors(&wasi), ["wasm/wasi"]);
        let other = wat::parse_str(r#"(component (import "evil:net/raw" (instance)))"#).unwrap();
        assert_eq!(errors(&other), ["wasm/import"]);
        let core = wat::parse_str(r#"(module (import "env" "system" (func)))"#).unwrap();
        assert!(errors(&core).contains(&"wasm/not-component"));
        let multi = wat::parse_str("(component (core module (memory 1) (memory 1)))").unwrap();
        assert_eq!(errors(&multi), ["wasm/validate"]);
        let m64 = wat::parse_str("(component (core module (memory i64 1)))").unwrap();
        assert_eq!(errors(&m64), ["wasm/validate"]);
        let threads = wat::parse_str("(component (core module (memory 1 1 shared)))").unwrap();
        assert_eq!(errors(&threads), ["wasm/validate"]);
        // Nested component imports are satisfied inside; only the outer ones count.
        let nested = wat::parse_str(
            r#"(component
                (import "sealpilot:plugin/log@0.1.0" (instance $log))
                (component $inner (import "x:y/z" (instance)))
                (instance (instantiate $inner (with "x:y/z" (instance $log))))
            )"#,
        )
        .unwrap();
        let r = inspect(&nested, None, 1 << 20);
        assert_eq!(r.imports, ["sealpilot:plugin/log@0.1.0"]);
        assert!(
            r.diagnostics.iter().all(|d| !d.is_error()),
            "{:?}",
            r.diagnostics
        );
    }

    #[test]
    fn size_cap_and_grants() {
        assert!(errors(&common::component()).is_empty());
        let r = inspect(&common::component(), None, 10);
        assert!(r.diagnostics.iter().any(|d| d.code == "size/wasm"));
        let http =
            wat::parse_str(r#"(component (import "sealpilot:plugin/http@0.1.0" (instance)))"#)
                .unwrap();
        let m = parse(common::MANIFEST).unwrap();
        let r = inspect(&http, Some(&m), 1 << 20);
        assert!(r.diagnostics.iter().any(|d| d.code == "wasm/ungranted"));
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
    }
}
