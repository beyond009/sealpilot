//! `sp-wasm`: developer and CI tool for SealPilot WASM plugins.
//!
//! ```text
//! sp-wasm inspect <component.wasm>          print the ComponentReport as JSON;
//!                                           exit 1 when the host would reject it
//! sp-wasm componentize <core.wasm> <out>    wrap a wasm32-unknown-unknown module
//!                                           built with the sealpilot-plugin SDK
//!                                           into a component (no WASI adapter)
//! ```
//!
//! The `sp-plugin` CLI of RFC 0001 will absorb these commands.

use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!("usage: sp-wasm inspect <component.wasm>\n       sp-wasm componentize <core.wasm> <out.wasm>");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["inspect", path] => inspect(path),
        ["componentize", input, output] => componentize(input, output),
        _ => usage(),
    }
}

fn inspect(path: &str) -> ExitCode {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{path}: {e}");
            return ExitCode::from(2);
        }
    };
    match sealpilot_wasm_host::inspect(&bytes) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("report serializes")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{path}: rejected: {e}");
            ExitCode::from(1)
        }
    }
}

fn componentize(input: &str, output: &str) -> ExitCode {
    let module = match std::fs::read(input) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{input}: {e}");
            return ExitCode::from(2);
        }
    };
    let encoded = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&module)
        .and_then(|enc| enc.encode());
    let component = match encoded {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{input}: cannot componentize: {e:#}");
            return ExitCode::from(1);
        }
    };
    if let Err(e) = std::fs::write(output, &component) {
        eprintln!("{output}: {e}");
        return ExitCode::from(2);
    }
    match sealpilot_wasm_host::inspect(&component) {
        Ok(r) => {
            eprintln!(
                "{output}: {} bytes, world {}, imports [{}]",
                r.size,
                r.world,
                r.imports.join(", ")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{output}: written, but the host would reject it: {e}");
            ExitCode::from(1)
        }
    }
}
