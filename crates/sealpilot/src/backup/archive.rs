//! One backup file: an online snapshot of the database, with a manifest, in a tar, compressed with zstd and
//! encrypted with age to the owner's X25519 public keys. Beside it, `<file>.json` (the sidecar) records the
//! encrypted file's size and sha256, so a damaged or swapped file is refused before anything is decrypted.
//!
//! Nothing here can decrypt a backup the server made: the server holds public keys only. Restoring needs the
//! owner's age identity (`age-keygen` output), kept off the server.
//!
//! Inside (after `age -d | zstd -d | tar x`): `manifest.json` then `sealpilot.db`. The master key is never in it.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection, SqlitePool};

/// The layout version of the file (manifest and tar entries). Restore refuses a newer one.
pub const FORMAT: u32 = 1;
/// Backup files are `sealpilot-<UTC yyyymmddThhmmssZ>.sp-backup.age`.
pub const PREFIX: &str = "sealpilot-";
pub const EXT: &str = ".sp-backup.age";
/// The sidecar beside each backup: `<file>.json`.
pub const SIDECAR_EXT: &str = ".json";
const TS_FORMAT: &str = "%Y%m%dT%H%M%SZ";
const MANIFEST_NAME: &str = "manifest.json";
pub const DB_NAME: &str = "sealpilot.db";
const ZSTD_LEVEL: i32 = 9;

/// The manifest inside the encrypted file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub app_version: String,
    /// The newest app migration applied to the snapshot.
    pub schema: i64,
    /// The newest kernel migration (`kernel_schema_migrations`), if the kernel ever ran on this database.
    pub kernel_schema: Option<i64>,
    /// Unix ms.
    pub created_at: i64,
    /// The same moment, RFC 3339 UTC, for people.
    pub created: String,
    pub db_file: String,
    pub db_size: u64,
    pub db_sha256: String,
    /// Rows per table at the snapshot; restore checks them again.
    pub tables: BTreeMap<String, i64>,
    /// Always false: the master key is backed up by the owner, separately.
    pub master_key_included: bool,
}

/// The sidecar beside the encrypted file. No secrets and no row counts: only what checks the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    pub format: u32,
    pub app_version: String,
    pub schema: i64,
    pub created_at: i64,
    pub created: String,
    pub file: String,
    pub size: u64,
    /// sha256 of the encrypted file.
    pub sha256: String,
    pub recipients: usize,
}

/// The file name of a backup made at `at_ms`.
pub fn file_name(at_ms: i64) -> String {
    let t = chrono::DateTime::from_timestamp_millis(at_ms).unwrap_or_default();
    format!("{PREFIX}{}{EXT}", t.format(TS_FORMAT))
}

/// When a backup file was made, from its name; None for any other file.
pub fn parse_name(name: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let ts = name.strip_prefix(PREFIX)?.strip_suffix(EXT)?;
    chrono::NaiveDateTime::parse_from_str(ts, TS_FORMAT)
        .ok()
        .map(|n| n.and_utc())
}

/// The keys a backup is encrypted to.
pub type Recipients = Vec<Box<dyn age::Recipient + Send>>;

/// Public keys: `age1…` (X25519, what `age-keygen` makes) or `age1pq1…` (post-quantum, `age-keygen -pq`); one
/// kind per list, as age requires. A pasted private key is refused without being repeated.
pub fn parse_recipients(list: &[String]) -> Result<Recipients> {
    let mut out: Recipients = Vec::new();
    let (mut classic, mut pq) = (false, false);
    for (i, r) in list.iter().enumerate() {
        let r = r.trim();
        if r.to_ascii_uppercase().starts_with("AGE-SECRET-KEY-") {
            bail!("key {} is a private key (AGE-SECRET-KEY-…): paste only the public key, age1…, and keep the private key off the server", i + 1);
        }
        if let Ok(k) = r.parse::<age::pq::Recipient>() {
            pq = true;
            out.push(Box::new(k));
            continue;
        }
        // Classic keys are what age-keygen still makes by default; age 0.13 marks them deprecated in favour of
        // post-quantum ones, which are accepted above.
        #[allow(deprecated)]
        let classic_key = r.parse::<age::x25519::Recipient>();
        match classic_key {
            Ok(k) => {
                classic = true;
                out.push(Box::new(k));
            }
            Err(_) => bail!(
                "key {} is not an age public key (age1…, from age-keygen)",
                i + 1
            ),
        }
    }
    if classic && pq {
        bail!("use only classic (age1…) or only post-quantum (age1pq1…) keys: age cannot mix them in one file");
    }
    Ok(out)
}

/// The identities in an age key file (what `age-keygen -o key.txt` wrote).
pub fn load_identities(path: &Path) -> Result<Vec<Box<dyn age::Identity + Send + Sync>>> {
    let f = age::IdentityFile::from_file(path.display().to_string())
        .with_context(|| format!("read the age key file {}", path.display()))?;
    let ids = f
        .into_identities()
        .map_err(|e| anyhow!("the age key file has an identity that cannot be used: {e}"))?;
    if ids.is_empty() {
        bail!(
            "{} holds no age identity (AGE-SECRET-KEY-…)",
            path.display()
        );
    }
    Ok(ids)
}

/// sha256 of a file, hex.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = BufReader::new(File::open(path)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// An online, consistent copy of the live database at `dest` (which must not exist): `VACUUM INTO`, safe while
/// the server writes.
pub async fn snapshot(db: &SqlitePool, dest: &Path) -> Result<()> {
    let p = dest
        .to_str()
        .ok_or_else(|| anyhow!("the backup folder's path is not UTF-8"))?;
    sqlx::query("VACUUM INTO ?")
        .bind(p)
        .execute(db)
        .await
        .context("snapshot (VACUUM INTO)")?;
    Ok(())
}

async fn open_read_only(db: &Path) -> Result<sqlx::SqliteConnection> {
    Ok(SqliteConnectOptions::new()
        .filename(db)
        .read_only(true)
        .connect()
        .await?)
}

/// What a database file holds: schema versions and rows per table.
pub struct Facts {
    pub schema: i64,
    pub kernel_schema: Option<i64>,
    pub tables: BTreeMap<String, i64>,
}

pub async fn facts(db: &Path) -> Result<Facts> {
    let mut c = open_read_only(db).await?;
    let schema: Option<i64> = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
        .fetch_one(&mut c)
        .await
        .unwrap_or(None);
    let kernel_schema: Option<i64> =
        sqlx::query_scalar("SELECT MAX(version) FROM kernel_schema_migrations")
            .fetch_one(&mut c)
            .await
            .unwrap_or(None);
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&mut c)
    .await?;
    let mut tables = BTreeMap::new();
    for n in names {
        let q = format!("SELECT COUNT(*) FROM \"{}\"", n.replace('"', "\"\""));
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(q))
            .fetch_one(&mut c)
            .await?;
        tables.insert(n, count);
    }
    c.close().await.ok();
    Ok(Facts {
        schema: schema.unwrap_or(0),
        kernel_schema,
        tables,
    })
}

/// `PRAGMA integrity_check`, then the row counts against the manifest. Err with what differs.
pub async fn verify_db(db: &Path, m: &Manifest) -> Result<()> {
    let mut c = open_read_only(db).await?;
    let rows: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(&mut c)
        .await
        .context("integrity check")?;
    c.close().await.ok();
    if rows != ["ok"] {
        bail!(
            "integrity check failed: {}",
            rows.into_iter().take(5).collect::<Vec<_>>().join("; ")
        );
    }
    let f = facts(db).await?;
    if f.tables != m.tables {
        let mut diff = Vec::new();
        for (t, n) in &m.tables {
            match f.tables.get(t) {
                Some(got) if got == n => {}
                Some(got) => diff.push(format!("{t}: {got} rows, manifest says {n}")),
                None => diff.push(format!("{t}: missing")),
            }
        }
        for t in f.tables.keys().filter(|t| !m.tables.contains_key(*t)) {
            diff.push(format!("{t}: not in the manifest"));
        }
        bail!("row counts differ from the manifest: {}", diff.join("; "));
    }
    if f.schema != m.schema {
        bail!(
            "schema {} differs from the manifest's {}",
            f.schema,
            m.schema
        );
    }
    Ok(())
}

/// The manifest of the snapshot at `db`.
pub async fn manifest_for(db: &Path, created_at: i64) -> Result<Manifest> {
    let f = facts(db).await?;
    let db_size = std::fs::metadata(db)?.len();
    let db_sha256 = sha256_file(db)?;
    Ok(Manifest {
        format: FORMAT,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        schema: f.schema,
        kernel_schema: f.kernel_schema,
        created_at,
        created: chrono::DateTime::from_timestamp_millis(created_at)
            .unwrap_or_default()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        db_file: DB_NAME.to_string(),
        db_size,
        db_sha256,
        tables: f.tables,
        master_key_included: false,
    })
}

/// Counts and hashes what passes through.
struct HashWriter<W: Write> {
    inner: W,
    hash: Sha256,
    n: u64,
}

impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hash.update(&buf[..n]);
        self.n += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Writes a private file whole (mode 600 on Unix), replacing nothing.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = create_private(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Packs `db` with its manifest into `out` (encrypted to `recipients`), then writes the sidecar. Blocking.
/// Written to `<out>.partial` and renamed, so a crash leaves no half file under a backup's name.
pub fn pack(
    db: &Path,
    m: &Manifest,
    recipients: &[Box<dyn age::Recipient + Send>],
    out: &Path,
) -> Result<Sidecar> {
    if out.exists() {
        bail!("{} already exists", out.display());
    }
    let partial = PathBuf::from(format!("{}.partial", out.display()));
    let _ = std::fs::remove_file(&partial);
    let r = (|| -> Result<(u64, String)> {
        let file = create_private(&partial)?;
        let hw = HashWriter {
            inner: BufWriter::new(file),
            hash: Sha256::new(),
            n: 0,
        };
        let enc = age::Encryptor::with_recipients(
            recipients.iter().map(|r| r.as_ref() as &dyn age::Recipient),
        )
        .map_err(|e| anyhow!("encrypt: {e}"))?;
        let aw = enc.wrap_output(hw)?;
        let zw = zstd::stream::write::Encoder::new(aw, ZSTD_LEVEL)?;
        let mut tar = tar::Builder::new(zw);
        let mjson = serde_json::to_vec_pretty(m)?;
        append(
            &mut tar,
            MANIFEST_NAME,
            mjson.len() as u64,
            &mjson[..],
            m.created_at,
        )?;
        let size = std::fs::metadata(db)?.len();
        append(&mut tar, DB_NAME, size, File::open(db)?, m.created_at)?;
        let zw = tar.into_inner()?;
        let aw = zw.finish()?;
        let mut hw = aw.finish()?;
        hw.flush()?;
        let (n, hash) = (hw.n, hex::encode(hw.hash.finalize()));
        let file = hw.inner.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        Ok((n, hash))
    })();
    let (size, sha256) = match r {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
    };
    std::fs::rename(&partial, out)?;
    let side = Sidecar {
        format: FORMAT,
        app_version: m.app_version.clone(),
        schema: m.schema,
        created_at: m.created_at,
        created: m.created.clone(),
        file: out
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        size,
        sha256,
        recipients: recipients.len(),
    };
    let side_path = sidecar_path(out);
    let _ = std::fs::remove_file(&side_path);
    write_private(&side_path, &serde_json::to_vec_pretty(&side)?)?;
    Ok(side)
}

pub fn sidecar_path(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}{SIDECAR_EXT}", file.display()))
}

fn append<W: Write, R: Read>(
    tar: &mut tar::Builder<W>,
    name: &str,
    size: u64,
    data: R,
    at_ms: i64,
) -> io::Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_size(size);
    h.set_mode(0o600);
    h.set_mtime((at_ms / 1000).max(0) as u64);
    h.set_entry_type(tar::EntryType::Regular);
    h.set_cksum();
    tar.append_data(&mut h, name, data)
}

/// Checks the file against its sidecar, if there is one. Returns whether a sidecar was found.
pub fn check_sidecar(file: &Path) -> Result<bool> {
    let side_path = sidecar_path(file);
    let Ok(text) = std::fs::read(&side_path) else {
        return Ok(false);
    };
    let side: Sidecar = serde_json::from_slice(&text)
        .with_context(|| format!("{} is not a backup manifest", side_path.display()))?;
    let size = std::fs::metadata(file)?.len();
    if size != side.size {
        bail!(
            "the file is {size} bytes, its manifest says {}: damaged or incomplete",
            side.size
        );
    }
    let sha = sha256_file(file)?;
    if sha != side.sha256 {
        bail!("sha256 mismatch: the file is not the one its manifest describes (damaged or tampered with)");
    }
    Ok(true)
}

/// Decrypts and unpacks `file` into `dir`: returns the manifest, with `dir/sealpilot.db` checked against the
/// manifest's sha256. Any other entry, or a damaged or tampered file, is refused. Blocking.
pub fn unpack(
    file: &Path,
    identities: &[Box<dyn age::Identity + Send + Sync>],
    dir: &Path,
) -> Result<Manifest> {
    let input = BufReader::new(File::open(file)?);
    let dec = age::Decryptor::new_buffered(input).map_err(|e| anyhow!("not an age file: {e}"))?;
    let plain = dec
        .decrypt(identities.iter().map(|i| i.as_ref() as &dyn age::Identity))
        .map_err(|e| match e {
            age::DecryptError::NoMatchingKeys => {
                anyhow!("none of the keys in the identity file can open this backup")
            }
            e => anyhow!("cannot decrypt: {e}"),
        })?;
    let z = zstd::stream::read::Decoder::new(plain)?;
    let mut ar = tar::Archive::new(z);
    let mut manifest: Option<Manifest> = None;
    let mut db_hash: Option<(String, u64)> = None;
    for entry in ar
        .entries()
        .context("read the backup (damaged or tampered with)")?
    {
        let mut e = entry.context("read the backup (damaged or tampered with)")?;
        let name = e.path()?.to_string_lossy().into_owned();
        if e.header().entry_type() != tar::EntryType::Regular {
            bail!("unexpected entry {name:?} in the backup");
        }
        match name.as_str() {
            MANIFEST_NAME if manifest.is_none() => {
                let mut buf = Vec::new();
                e.by_ref().take(1 << 20).read_to_end(&mut buf)?;
                manifest = Some(serde_json::from_slice(&buf).context("manifest.json")?);
            }
            DB_NAME if db_hash.is_none() => {
                let out = create_private(&dir.join(DB_NAME))?;
                let mut hw = HashWriter {
                    inner: BufWriter::new(out),
                    hash: Sha256::new(),
                    n: 0,
                };
                io::copy(&mut e, &mut hw).context("read the backup (damaged or tampered with)")?;
                hw.flush()?;
                let n = hw.n;
                let f = hw.inner.into_inner().map_err(|e| e.into_error())?;
                f.sync_all()?;
                db_hash = Some((hex::encode(hw.hash.finalize()), n));
            }
            _ => bail!("unexpected entry {name:?} in the backup"),
        }
    }
    // To the end of the age stream, so its last tag is checked too.
    io::copy(&mut ar.into_inner(), &mut io::sink())
        .context("read the backup (damaged or tampered with)")?;
    let m = manifest.ok_or_else(|| anyhow!("the backup has no manifest"))?;
    if m.format > FORMAT {
        bail!(
            "the backup's format {} is newer than this SealPilot reads ({FORMAT}); restore with a newer version",
            m.format
        );
    }
    let (sha, n) = db_hash.ok_or_else(|| anyhow!("the backup has no database"))?;
    if sha != m.db_sha256 || n != m.db_size {
        bail!("sha256 mismatch: the database in the backup is not the one its manifest describes");
    }
    Ok(m)
}
