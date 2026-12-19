//! Embeds the WIT package in `__sealpilot_generate_world!`, so the export
//! macros can run `wit_bindgen::generate!` inside the plugin crate.

use std::path::PathBuf;

fn main() {
    let manifest =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let wit = manifest.join("wit").join("sealpilot-plugin.wit");
    println!("cargo:rerun-if-changed={}", wit.display());
    let text = std::fs::read_to_string(&wit).expect("read wit/sealpilot-plugin.wit");
    assert!(
        !text.contains("\"####"),
        "WIT text must not contain the raw-string delimiter"
    );
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("generate_world.rs");
    let code = format!(
        r#####"/// Runs `wit_bindgen::generate!` for one plugin world. Not public API.
#[doc(hidden)]
#[macro_export]
macro_rules! __sealpilot_generate_world {{
    ($world:literal, {{ $($with:tt)* }}) => {{
        $crate::__private::wit_bindgen::generate!({{
            inline: r####"{text}"####,
            world: $world,
            with: {{ $($with)* }},
            runtime_path: "::sealpilot_plugin::__private::wit_bindgen::rt",
        }});
    }};
}}
"#####
    );
    std::fs::write(out, code).expect("write generate_world.rs");
}
