//! `.spx`: the plugin package.
//!
//! An `.spx` is a ZIP archive in one canonical form, so that packing the same
//! inputs always gives the same bytes and the signature can cover the file as is:
//!
//! - entries are regular files only (no directory entries), sorted by path bytes;
//! - every entry is *stored* (method 0, no compression), so the bytes do not
//!   depend on a deflate implementation;
//! - timestamps are fixed at 1980-01-01 00:00, unix mode 0644, no extra fields,
//!   no comments, no data descriptors, no zip64;
//! - paths are relative, ASCII `[A-Za-z0-9._-/]`, without `.`/`..` segments;
//! - `MANIFEST.sha256` lists `<sha256>  <path>` for every other entry, sorted
//!   (the `sha256sum -c` format).
//!
//! Readers accept only this form: an archive is parsed, re-encoded, and must
//! equal the input byte for byte. This removes every ZIP parser-differential
//! trick (overlapping entries, shadowed local headers, prepended data).

use crate::manifest::{self, check_rel_path, Kind, Manifest};
use anyhow::{anyhow, bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "MANIFEST.sha256";
pub const PLUGIN_TOML: &str = "plugin.toml";
pub const PLUGIN_WASM: &str = "plugin.wasm";
/// The packed browser bundle's entry point.
pub const CLIENT_ENTRY: &str = "client/index.js";

/// Hard cap on an `.spx` (and on any single entry): 16 MiB, the same cap the marketplace CI applies
/// (`MAX_SPX_BYTES` in `market/.github/tools.env`), so the app accepts exactly what the market can publish.
/// The packages are stored, not compressed, so this also bounds what is unpacked.
pub const MAX_SPX_BYTES: usize = 16 * 1024 * 1024;
/// Marketplace cap on `plugin.wasm` (RFC §12 "size cap").
pub const MAX_WASM_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

const DOS_DATE_1980_01_01: u16 = (1 << 5) | 1;
const UNIX_MODE_0644: u32 = 0o100644;

pub type Files = BTreeMap<String, Vec<u8>>;

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

// ---------------------------------------------------------------------------
// Canonical ZIP
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::LazyLock<[u32; 256]> = std::sync::LazyLock::new(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    });
    let mut c = !0u32;
    for &b in data {
        c = TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// Encode files as a canonical stored ZIP.
pub fn write_zip(files: &Files) -> Result<Vec<u8>> {
    ensure!(
        files.len() <= MAX_ENTRIES,
        "too many entries ({})",
        files.len()
    );
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        check_rel_path(name).map_err(|e| anyhow!("entry path: {e}"))?;
        ensure!(data.len() <= MAX_SPX_BYTES, "{name} is too large");
        let offset = u32::try_from(out.len()).context("archive too large")?;
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_len = name.len() as u16;

        // local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&10u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        // central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&0x031Eu16.to_le_bytes()); // made by: unix, 3.0
        central.extend_from_slice(&10u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&(UNIX_MODE_0644 << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = u32::try_from(out.len()).context("archive too large")?;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    ensure!(
        out.len() <= MAX_SPX_BYTES,
        "archive exceeds {MAX_SPX_BYTES} bytes"
    );
    Ok(out)
}

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| anyhow!("truncated archive"))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| anyhow!("truncated archive"))
}

/// Read a canonical archive. Anything not byte-identical to what [`write_zip`]
/// produces for the same files is rejected.
pub fn read_zip(bytes: &[u8]) -> Result<Files> {
    ensure!(
        bytes.len() <= MAX_SPX_BYTES,
        "archive exceeds {MAX_SPX_BYTES} bytes"
    );
    ensure!(bytes.len() >= 22, "not a zip archive");
    let eocd = bytes.len() - 22;
    ensure!(
        u32_at(bytes, eocd)? == 0x0605_4b50,
        "not a canonical .spx (no end record at the end)"
    );
    let count = u16_at(bytes, eocd + 10)? as usize;
    let cd_size = u32_at(bytes, eocd + 12)? as usize;
    let cd_offset = u32_at(bytes, eocd + 16)? as usize;
    ensure!(
        cd_offset.checked_add(cd_size) == Some(eocd),
        "central directory is not where it should be"
    );
    ensure!(count <= MAX_ENTRIES, "too many entries");

    let mut files = Files::new();
    let mut p = cd_offset;
    for _ in 0..count {
        ensure!(
            u32_at(bytes, p)? == 0x0201_4b50,
            "bad central directory entry"
        );
        let method = u16_at(bytes, p + 10)?;
        ensure!(
            method == 0,
            "entry is compressed (method {method}); .spx entries are stored"
        );
        let size = u32_at(bytes, p + 20)? as usize;
        let name_len = u16_at(bytes, p + 28)? as usize;
        let local = u32_at(bytes, p + 42)? as usize;
        let name = bytes
            .get(p + 46..p + 46 + name_len)
            .ok_or_else(|| anyhow!("truncated archive"))?;
        let name = std::str::from_utf8(name)
            .context("entry name is not UTF-8")?
            .to_string();
        check_rel_path(&name).map_err(|e| anyhow!("entry path: {e}"))?;
        let local_name_len = u16_at(bytes, local + 26)? as usize;
        let start = local + 30 + local_name_len;
        let data = bytes
            .get(start..start + size)
            .ok_or_else(|| anyhow!("entry {name} runs past the end"))?;
        ensure!(
            files.insert(name.clone(), data.to_vec()).is_none(),
            "duplicate entry {name}"
        );
        p += 46 + name_len;
    }
    let again = write_zip(&files)?;
    ensure!(
        again == bytes,
        "archive is not in canonical .spx form (re-encoding differs); repack it with `sp-plugin pack`"
    );
    Ok(files)
}

// ---------------------------------------------------------------------------
// MANIFEST.sha256
// ---------------------------------------------------------------------------

pub fn manifest_sha256(files: &Files) -> String {
    let mut s = String::new();
    for (name, data) in files {
        if name == MANIFEST_FILE {
            continue;
        }
        s.push_str(&sha256_hex(data));
        s.push_str("  ");
        s.push_str(name);
        s.push('\n');
    }
    s
}

pub fn check_manifest_sha256(files: &Files) -> Result<()> {
    let listed = files
        .get(MANIFEST_FILE)
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} is missing"))?;
    let expected = manifest_sha256(files);
    if listed.as_slice() != expected.as_bytes() {
        let listed = String::from_utf8_lossy(listed);
        let want: std::collections::BTreeSet<&str> = expected.lines().collect();
        let have: std::collections::BTreeSet<&str> = listed.lines().collect();
        let mut why = Vec::new();
        for l in want.difference(&have) {
            why.push(format!("missing or wrong: {l}"));
        }
        for l in have.difference(&want) {
            why.push(format!("unexpected: {l}"));
        }
        bail!(
            "{MANIFEST_FILE} does not match the archive:\n  {}",
            why.join("\n  ")
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Opened package
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Spx {
    pub files: Files,
    pub manifest: Manifest,
    pub manifest_text: String,
    /// sha256 of the whole `.spx` file.
    pub sha256: String,
    pub size: u64,
}

impl Spx {
    /// Canonical file name: `<id>-<version>.spx`.
    pub fn file_name(&self) -> String {
        file_name(&self.manifest.id, &self.manifest.version)
    }
}

pub fn file_name(id: &str, version: &str) -> String {
    format!("{id}-{version}.spx")
}

/// Parse and check an `.spx`: canonical form, `MANIFEST.sha256`, a parseable
/// `plugin.toml`, and `plugin.wasm` for WASM plugins.
pub fn open_bytes(bytes: &[u8]) -> Result<Spx> {
    let files = read_zip(bytes)?;
    check_manifest_sha256(&files)?;
    let text = files
        .get(PLUGIN_TOML)
        .ok_or_else(|| anyhow!("{PLUGIN_TOML} is missing"))?;
    let text = String::from_utf8(text.clone()).context("plugin.toml is not UTF-8")?;
    let manifest = manifest::parse(&text).map_err(|e| anyhow!("plugin.toml: {e}"))?;
    if manifest.kind == Kind::Wasm {
        let wasm = files
            .get(PLUGIN_WASM)
            .ok_or_else(|| anyhow!("{PLUGIN_WASM} is missing"))?;
        ensure!(
            wasm.starts_with(b"\0asm"),
            "{PLUGIN_WASM} is not WebAssembly"
        );
    }
    Ok(Spx {
        files,
        manifest,
        manifest_text: text,
        sha256: sha256_hex(bytes),
        size: bytes.len() as u64,
    })
}

pub fn open(path: &Path) -> Result<Spx> {
    let meta = fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        meta.len() as usize <= MAX_SPX_BYTES,
        "{} exceeds {MAX_SPX_BYTES} bytes",
        path.display()
    );
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    open_bytes(&bytes).with_context(|| format!("{}", path.display()))
}

// ---------------------------------------------------------------------------
// Packing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct PackOptions {
    /// Component to pack; default: `plugin.wasm`, then `target/sp-plugin/plugin.wasm`.
    pub wasm: Option<PathBuf>,
    /// Built browser bundle; default: `client/dist`.
    pub client_dist: Option<PathBuf>,
}

/// Default location `sp-plugin build` writes the component to.
pub fn built_wasm_path(dir: &Path) -> PathBuf {
    dir.join("target").join("sp-plugin").join(PLUGIN_WASM)
}

/// Root files copied for licence compliance and the listing page.
const ROOT_DOCS: &[&str] = &[
    "README.md",
    "LICENSE",
    "LICENSE.md",
    "LICENSE.txt",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "COPYING",
    "NOTICE",
];

/// Collect the files that go into the package (without `MANIFEST.sha256`).
pub fn collect(dir: &Path, opts: &PackOptions) -> Result<(Manifest, Files)> {
    let toml_path = dir.join(PLUGIN_TOML);
    let text = fs::read_to_string(&toml_path)
        .with_context(|| format!("reading {}", toml_path.display()))?;
    let manifest = manifest::parse(&text).map_err(|e| anyhow!("plugin.toml: {e}"))?;
    let mut files = Files::new();
    files.insert(PLUGIN_TOML.into(), text.into_bytes());

    match manifest.kind {
        Kind::Wasm => {
            let candidates = match &opts.wasm {
                Some(p) => vec![p.clone()],
                None => vec![dir.join(PLUGIN_WASM), built_wasm_path(dir)],
            };
            let path = candidates.iter().find(|p| p.is_file()).ok_or_else(|| {
                anyhow!(
                    "no component found (looked at {}); run `sp-plugin build` first",
                    candidates
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            let wasm = read_regular(path)?;
            ensure!(
                wasm.starts_with(b"\0asm"),
                "{} is not WebAssembly",
                path.display()
            );
            files.insert(PLUGIN_WASM.into(), wasm);
        }
        other => bail!("packing kind = {other:?} is not supported; .spx carries WASM plugins"),
    }

    if manifest.client.is_some() {
        let dist = opts
            .client_dist
            .clone()
            .unwrap_or_else(|| dir.join("client").join("dist"));
        ensure!(
            dist.join("index.js").is_file(),
            "[client] is declared but {} has no index.js; build the client bundle first",
            dist.display()
        );
        add_tree(&dist, "client", &mut files)?;
    }

    let i18n = dir.join("i18n");
    if i18n.is_dir() {
        add_tree(&i18n, "i18n", &mut files)?;
    }
    if let Some(storage) = &manifest.storage {
        check_rel_path(&storage.migrations).map_err(|e| anyhow!("storage.migrations: {e}"))?;
        let m = dir.join(&storage.migrations);
        ensure!(
            m.is_dir(),
            "storage.migrations: {} is not a directory",
            m.display()
        );
        add_tree(&m, &storage.migrations, &mut files)?;
    }
    let demo = dir.join("demo");
    if demo.is_dir() {
        add_tree(&demo, "demo", &mut files)?;
    }
    for doc in ROOT_DOCS {
        let p = dir.join(doc);
        if p.is_file() {
            files.insert((*doc).to_string(), read_regular(&p)?);
        }
    }
    Ok((manifest, files))
}

fn read_regular(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        meta.file_type().is_file(),
        "{} is not a regular file (symlinks are not packed)",
        path.display()
    );
    ensure!(
        meta.len() as usize <= MAX_SPX_BYTES,
        "{} is too large",
        path.display()
    );
    fs::read(path).with_context(|| format!("reading {}", path.display()))
}

/// Add every regular file below `root` as `<prefix>/<relative path>`. Hidden
/// files and directories are skipped; symlinks are an error.
fn add_tree(root: &Path, prefix: &str, files: &mut Files) -> Result<()> {
    let walker = walkdir::WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'));
    for entry in walker {
        let entry = entry?;
        let ft = entry.file_type();
        if ft.is_dir() {
            continue;
        }
        ensure!(
            !ft.is_symlink(),
            "{} is a symlink; packages contain regular files only",
            entry.path().display()
        );
        let rel = entry.path().strip_prefix(root)?;
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let name = format!("{prefix}/{rel}");
        check_rel_path(&name).map_err(|e| anyhow!("{}: {e}", entry.path().display()))?;
        ensure!(name != MANIFEST_FILE, "{MANIFEST_FILE} is reserved");
        files.insert(name, read_regular(entry.path())?);
    }
    Ok(())
}

/// Build the canonical `.spx` bytes from collected files.
pub fn pack_files(mut files: Files) -> Result<Vec<u8>> {
    files.remove(MANIFEST_FILE);
    let m = manifest_sha256(&files);
    files.insert(MANIFEST_FILE.into(), m.into_bytes());
    write_zip(&files)
}

/// Pack a plugin directory.
pub fn pack(dir: &Path, opts: &PackOptions) -> Result<(Manifest, Vec<u8>)> {
    let (manifest, files) = collect(dir, opts)?;
    let bytes = pack_files(files)?;
    Ok((manifest, bytes))
}

#[cfg(test)]
mod tests {

    /// The app and the marketplace CI share one cap; a drift either way would let one accept what the other
    /// refuses.
    #[test]
    fn caps_match_the_marketplace_ci() {
        let env = include_str!("../../../market/.github/tools.env");
        let cap = |k: &str| -> usize {
            env.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .unwrap_or_else(|| panic!("{k} not in tools.env"))
                .trim()
                .parse()
                .unwrap()
        };
        assert_eq!(cap("MAX_SPX_BYTES"), MAX_SPX_BYTES);
        assert_eq!(cap("MAX_WASM_BYTES"), MAX_WASM_BYTES);
    }

    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn zip_round_trip_and_canonical_check() {
        let mut f = Files::new();
        f.insert("b.txt".into(), b"bee".to_vec());
        f.insert("a/x.bin".into(), vec![0, 1, 2]);
        let z = write_zip(&f).unwrap();
        assert_eq!(read_zip(&z).unwrap(), f);
        let mut bad = z.clone();
        bad.push(0);
        assert!(read_zip(&bad).is_err());
        let mut prepended = b"junk".to_vec();
        prepended.extend_from_slice(&z);
        assert!(read_zip(&prepended).is_err());
    }
}
