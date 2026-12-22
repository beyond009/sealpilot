//! Static checks on component bytes, before anything is compiled.
//!
//! [`inspect`] is what the host runs before it compiles a plugin, and what the
//! marketplace CI runs on every submission (RFC 0001, section 12). It parses
//! and validates the bytes with the same WebAssembly feature set the engine
//! uses, then checks the component's top-level imports and exports:
//!
//! - every import must be a `sealpilot:plugin` interface of the supported
//!   version; WASI and anything else is rejected;
//! - the exports must match exactly one plugin world;
//! - the imports must be a subset of that world's imports.
//!
//! It never compiles or runs code, so it is cheap and safe on arbitrary bytes
//! (see the `inspect` fuzz target).

use std::collections::BTreeSet;
use std::fmt;

use serde::Serialize;
use wasmparser::{
    ComponentExternalKind, ComponentTypeRef, Encoding, Parser, Payload, Validator, WasmFeatures,
};

/// The WIT package every plugin targets.
pub const PACKAGE: &str = "sealpilot:plugin";
/// The WIT package version this host implements.
pub const PACKAGE_VERSION: &str = "0.1.0";

/// Default cap on component size, checked before parsing.
pub const DEFAULT_MAX_COMPONENT_BYTES: usize = 16 << 20;

macro_rules! allowed_features {
    ($wf:ident) => {
        $wf::WASM2
            .difference($wf::GC_TYPES)
            .union($wf::TAIL_CALL)
            .union($wf::EXTENDED_CONST)
            .union($wf::RELAXED_SIMD)
            .union($wf::CALL_INDIRECT_OVERLONG)
            .union($wf::BULK_MEMORY_OPT)
            .union($wf::COMPONENT_MODEL)
    };
}
pub(crate) use allowed_features;

/// The WebAssembly features a plugin may use. The engine is configured with
/// exactly this set, so a component that passes [`inspect`] also passes the
/// engine's own validation, and the reverse.
///
/// Notably absent: threads and shared memory, multi-memory, memory64, GC
/// (including the GC type system), exceptions, stack switching, custom page
/// sizes and the component-model async proposals.
pub const ALLOWED_FEATURES: WasmFeatures = allowed_features!(WasmFeatures);

/// A plugin world of `sealpilot:plugin` (RFC 0001, section 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum World {
    Analyzer,
    Channel,
    ExchangeAdapter,
    RuleEngine,
    AiTool,
}

impl World {
    /// Every plugin world.
    pub const ALL: [World; 5] = [
        World::Analyzer,
        World::Channel,
        World::ExchangeAdapter,
        World::RuleEngine,
        World::AiTool,
    ];

    /// The world's WIT name.
    pub fn name(self) -> &'static str {
        match self {
            World::Analyzer => "analyzer",
            World::Channel => "channel",
            World::ExchangeAdapter => "exchange-adapter",
            World::RuleEngine => "rule-engine",
            World::AiTool => "ai-tool",
        }
    }

    /// Parses a WIT world name.
    pub fn from_name(name: &str) -> Option<World> {
        World::ALL.into_iter().find(|w| w.name() == name)
    }

    /// Interfaces the world may import (short names, without package and
    /// version). `types` is imported implicitly by every world.
    pub fn imports(self) -> &'static [&'static str] {
        match self {
            World::Analyzer => &[
                "types", "log", "clock", "kv", "trades", "http", "llm", "notify", "events",
            ],
            World::Channel => &["types", "log", "clock", "kv", "http"],
            World::ExchangeAdapter => &["types", "log", "clock", "kv", "http", "vault", "events"],
            World::RuleEngine => &["types", "log", "clock", "kv", "trades", "events"],
            World::AiTool => &[
                "types", "log", "clock", "kv", "trades", "http", "llm", "events",
            ],
        }
    }

    /// Interfaces the world exports (short names).
    pub fn exports(self) -> &'static [&'static str] {
        match self {
            World::Analyzer => &["lifecycle", "routes", "analysis"],
            World::Channel => &["lifecycle", "delivery"],
            World::ExchangeAdapter => &["lifecycle", "exchange"],
            World::RuleEngine => &["lifecycle", "rules"],
            World::AiTool => &["lifecycle", "routes", "tool"],
        }
    }

    /// Whether the world exports `routes`.
    pub fn has_routes(self) -> bool {
        self.exports().contains(&"routes")
    }
}

impl fmt::Display for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Every interface a plugin may import, in any world.
pub const IMPORT_ALLOWLIST: [&str; 10] = [
    "types", "log", "clock", "kv", "trades", "http", "vault", "llm", "notify", "events",
];

/// The full component-model name of a `sealpilot:plugin` interface, for
/// example `sealpilot:plugin/log@0.1.0`.
pub fn qualified(interface: &str) -> String {
    format!("{PACKAGE}/{interface}@{PACKAGE_VERSION}")
}

/// Splits `sealpilot:plugin/<iface>@<version>` into `<iface>` when the
/// package and version are the supported ones.
fn short_name(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(PACKAGE)?.strip_prefix('/')?;
    let (iface, version) = rest.split_once('@')?;
    (version == PACKAGE_VERSION).then_some(iface)
}

/// What [`inspect`] found in a component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentReport {
    /// The plugin world the exports match.
    pub world: World,
    /// Top-level import names, sorted.
    pub imports: Vec<String>,
    /// Top-level export names, sorted.
    pub exports: Vec<String>,
    /// Size of the component in bytes.
    pub size: usize,
}

/// Why [`inspect`] rejected a component.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InspectError {
    #[error("component is {size} bytes; the limit is {limit}")]
    TooLarge { size: usize, limit: usize },
    #[error("not a WebAssembly component (a core module or other bytes); build with the sealpilot-plugin SDK and componentize it")]
    NotAComponent,
    #[error("invalid component: {0}")]
    Invalid(String),
    #[error(
        "disallowed imports: {}; only `{PACKAGE}/*@{PACKAGE_VERSION}` interfaces may be imported and no WASI is linked",
        .0.join(", ")
    )]
    DisallowedImports(Vec<String>),
    #[error("disallowed exports: {}", .0.join(", "))]
    DisallowedExports(Vec<String>),
    #[error("the exports [{}] match no plugin world (analyzer, channel, exchange-adapter, rule-engine, ai-tool)", .0.join(", "))]
    UnknownWorld(Vec<String>),
    #[error("world `{world}` may not import: {}", .imports.join(", "))]
    ImportsOutsideWorld { world: World, imports: Vec<String> },
}

/// Inspects component bytes with the default size cap.
///
/// Returns the report when the component is acceptable, or the first class
/// of problem found. Never panics on any input.
pub fn inspect(bytes: &[u8]) -> Result<ComponentReport, InspectError> {
    inspect_with_limit(bytes, DEFAULT_MAX_COMPONENT_BYTES)
}

/// Inspects component bytes with an explicit size cap.
pub fn inspect_with_limit(bytes: &[u8], max_bytes: usize) -> Result<ComponentReport, InspectError> {
    if bytes.len() > max_bytes {
        return Err(InspectError::TooLarge {
            size: bytes.len(),
            limit: max_bytes,
        });
    }
    if !Parser::is_component(bytes) {
        return Err(InspectError::NotAComponent);
    }
    Validator::new_with_features(ALLOWED_FEATURES)
        .validate_all(bytes)
        .map_err(|e| InspectError::Invalid(e.to_string()))?;

    let (imports, exports) = top_level_names(bytes)?;

    let disallowed: Vec<String> = imports
        .iter()
        .filter(|(name, ok)| {
            !ok || !short_name(name).is_some_and(|s| IMPORT_ALLOWLIST.contains(&s))
        })
        .map(|(name, _)| name.clone())
        .collect();
    if !disallowed.is_empty() {
        return Err(InspectError::DisallowedImports(disallowed));
    }
    let bad_exports: Vec<String> = exports
        .iter()
        .filter(|(name, ok)| !ok || short_name(name).is_none())
        .map(|(name, _)| name.clone())
        .collect();
    if !bad_exports.is_empty() {
        return Err(InspectError::DisallowedExports(bad_exports));
    }

    let export_set: BTreeSet<&str> = exports.iter().filter_map(|(n, _)| short_name(n)).collect();
    let world = World::ALL
        .into_iter()
        .find(|w| w.exports().iter().copied().collect::<BTreeSet<_>>() == export_set)
        .ok_or_else(|| {
            InspectError::UnknownWorld(exports.iter().map(|(n, _)| n.clone()).collect())
        })?;

    let outside: Vec<String> = imports
        .iter()
        .filter(|(n, _)| !short_name(n).is_some_and(|s| world.imports().contains(&s)))
        .map(|(n, _)| n.clone())
        .collect();
    if !outside.is_empty() {
        return Err(InspectError::ImportsOutsideWorld {
            world,
            imports: outside,
        });
    }

    Ok(ComponentReport {
        world,
        imports: imports.into_iter().map(|(n, _)| n).collect(),
        exports: exports.into_iter().map(|(n, _)| n).collect(),
        size: bytes.len(),
    })
}

/// Names imported and exported by the outermost component, each with a flag
/// that is false when the item is of a kind plugins may not use at the top
/// level (anything but an instance, or an annotated name).
type Names = Vec<(String, bool)>;

fn top_level_names(bytes: &[u8]) -> Result<(Names, Names), InspectError> {
    let mut imports = BTreeSet::new();
    let mut exports = BTreeSet::new();
    let mut depth = 0usize;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| InspectError::Invalid(e.to_string()))?;
        match payload {
            Payload::Version { encoding, .. } => {
                if depth == 0 && encoding != Encoding::Component {
                    return Err(InspectError::NotAComponent);
                }
                depth += 1;
            }
            Payload::End(_) => depth = depth.saturating_sub(1),
            Payload::ComponentImportSection(reader) if depth == 1 => {
                for import in reader {
                    let import = import.map_err(|e| InspectError::Invalid(e.to_string()))?;
                    let plain =
                        import.name.implements.is_none() && import.name.external_id.is_none();
                    let ok = plain && matches!(import.ty, ComponentTypeRef::Instance(_));
                    imports.insert((import.name.full_name().into_owned(), ok));
                }
            }
            Payload::ComponentExportSection(reader) if depth == 1 => {
                for export in reader {
                    let export = export.map_err(|e| InspectError::Invalid(e.to_string()))?;
                    let plain =
                        export.name.implements.is_none() && export.name.external_id.is_none();
                    let ok = plain && export.kind == ComponentExternalKind::Instance;
                    exports.insert((export.name.full_name().into_owned(), ok));
                }
            }
            _ => {}
        }
    }
    Ok((imports.into_iter().collect(), exports.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names() {
        assert_eq!(short_name("sealpilot:plugin/log@0.1.0"), Some("log"));
        assert_eq!(short_name("sealpilot:plugin/log@0.2.0"), None);
        assert_eq!(short_name("sealpilot:plugin/log"), None);
        assert_eq!(short_name("wasi:filesystem/types@0.2.0"), None);
        assert_eq!(short_name("sealpilot:pluginx/log@0.1.0"), None);
    }

    #[test]
    fn world_export_sets_are_distinct() {
        for a in World::ALL {
            for b in World::ALL {
                if a != b {
                    assert_ne!(a.exports(), b.exports(), "{a} and {b}");
                }
            }
            assert_eq!(World::from_name(a.name()), Some(a));
            for i in a.imports() {
                assert!(IMPORT_ALLOWLIST.contains(i));
            }
        }
    }

    #[test]
    fn garbage_is_rejected() {
        assert_eq!(inspect(b""), Err(InspectError::NotAComponent));
        assert_eq!(
            inspect(b"\0asm\x01\0\0\0"),
            Err(InspectError::NotAComponent)
        );
        assert!(matches!(
            inspect_with_limit(&[0; 32], 16),
            Err(InspectError::TooLarge {
                size: 32,
                limit: 16
            })
        ));
    }
}
