use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::TimeZone;

use crate::golden::clock;

const TOKEN: &str = "github_pat_11TESTONLY0000secretvalue9999";
const MARKER: &str = "plain-text-marker-that-must-not-appear";

/// A key pair made in the test: (public key, identity file).
#[allow(deprecated)]
fn age_key(dir: &Path, name: &str) -> (String, PathBuf) {
    use age::secrecy::ExposeSecret;
    let id = age::x25519::Identity::generate();
    let public = id.to_public().to_string();
    let path = dir.join(name);
    std::fs::write(
        &path,
        format!(
            "# created: test\n# public key: {public}\n{}\n",
            id.to_string().expose_secret()
        ),
    )
    .unwrap();
    (public, path)
}

/// A database with a few rows, including a sealed secret.
async fn seeded(dir: &Path) -> (SqlitePool, Sealer) {
    let db = crate::open_db(&dir.join("live.db")).await.unwrap();
    let sealer = Sealer::new(&[9; 32]);
    let sealed = sealer
        .seal("account:1", br#"{"key":"k","secret":"s"}"#)
        .unwrap();
    sqlx::query("INSERT INTO accounts (id, exchange, label, account_kind, secret, created_at) VALUES (1, 'okx', 'main', 'swap', ?, 1)")
        .bind(&sealed)
        .execute(&db)
        .await
        .unwrap();
    for i in 0..25 {
        sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?)")
            .bind(format!("k{i}"))
            .bind(format!("{MARKER}-{i}"))
            .execute(&db)
            .await
            .unwrap();
    }
    (db, sealer)
}

fn settings_with(recipients: Vec<String>) -> Settings {
    Settings {
        recipients,
        ..Settings::default()
    }
}

async fn backup(db: &SqlitePool, sealer: &Sealer, dir: &Path, s: &Settings) -> Report {
    let job = Job {
        db,
        sealer,
        dir,
        transport: Arc::new(FakeGithub::default()),
        settings: s,
        skip_github: false,
    };
    run_once(&job).await.map_err(|f| f.error).unwrap()
}

async fn counts(path: &Path) -> BTreeMap<String, i64> {
    archive::facts(path).await.unwrap().tables
}

#[tokio::test]
async fn round_trip_backup_then_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, sealer) = seeded(tmp.path()).await;
    let (public, identity) = age_key(tmp.path(), "key.txt");
    let out = tmp.path().join("backups");
    let rep = backup(&db, &sealer, &out, &settings_with(vec![public])).await;
    assert!(rep.file.exists());
    assert!(archive::sidecar_path(&rep.file).exists());
    assert_eq!(rep.destinations, ["local"]);

    // Encrypted: none of the database's text is in the file.
    let bytes = std::fs::read(&rep.file).unwrap();
    assert!(bytes.starts_with(b"age-encryption.org/v1"));
    assert!(!bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()));
    let side: archive::Sidecar =
        serde_json::from_slice(&std::fs::read(archive::sidecar_path(&rep.file)).unwrap()).unwrap();
    assert_eq!(side.sha256, rep.sha256);
    assert_eq!(side.size, bytes.len() as u64);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&rep.file).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "backup readable by others");
    }

    // Verify only: checks pass, nothing written.
    let target = tmp.path().join("restored/sealpilot.db");
    let v = restore::restore(&rep.file, &identity, &target, false, true)
        .await
        .unwrap();
    assert!(v.sidecar_checked);
    assert!(v.target.is_none());
    assert!(!target.exists());
    assert!(!v.manifest.master_key_included);
    assert_eq!(v.manifest.tables["settings"], 25);

    // Restore into an empty place.
    let r = restore::restore(&rep.file, &identity, &target, false, false)
        .await
        .unwrap();
    assert_eq!(r.target.as_deref(), Some(target.as_path()));
    assert!(r.schema_after.unwrap() >= r.manifest.schema);
    let restored = crate::open_db(&target).await.unwrap();
    let (sealed,): (String,) = sqlx::query_as("SELECT secret FROM accounts WHERE id = 1")
        .fetch_one(&restored)
        .await
        .unwrap();
    // The same master key opens the restored secrets.
    assert_eq!(
        sealer.open("account:1", &sealed).unwrap(),
        br#"{"key":"k","secret":"s"}"#
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settings WHERE value LIKE ?")
        .bind(format!("{MARKER}%"))
        .fetch_one(&restored)
        .await
        .unwrap();
    assert_eq!(n, 25);
    restored.close().await;

    // A live database is not overwritten without --force; with it, the old one is kept beside.
    let e = restore::restore(&rep.file, &identity, &target, false, false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("--force"), "{e}");
    let r = restore::restore(&rep.file, &identity, &target, true, false)
        .await
        .unwrap();
    let kept = r.kept.unwrap();
    assert!(kept.exists() && target.exists());
    assert_eq!(counts(&kept).await["settings"], 25);
}

#[tokio::test]
async fn tampered_or_foreign_file_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, sealer) = seeded(tmp.path()).await;
    let (public, identity) = age_key(tmp.path(), "key.txt");
    let (_, other) = age_key(tmp.path(), "other.txt");
    let out = tmp.path().join("backups");
    let rep = backup(&db, &sealer, &out, &settings_with(vec![public])).await;
    let target = tmp.path().join("r/sealpilot.db");

    // Someone else's key cannot open it.
    let e = restore::restore(&rep.file, &other, &target, false, true)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("none of the keys"), "{e:#}");

    // One flipped byte: the sidecar's sha256 refuses it before decrypting.
    let mut bytes = std::fs::read(&rep.file).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x01;
    std::fs::write(&rep.file, &bytes).unwrap();
    let e = restore::restore(&rep.file, &identity, &target, false, false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("sha256"), "{e:#}");
    assert!(!target.exists());

    // Without the sidecar, age's authentication refuses it.
    std::fs::remove_file(archive::sidecar_path(&rep.file)).unwrap();
    let e = restore::restore(&rep.file, &identity, &target, false, false)
        .await
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("damaged or tampered") || format!("{e:#}").contains("decrypt"),
        "{e:#}"
    );
    assert!(!target.exists());

    // A sidecar that does not match (a swapped file) is refused too.
    let rep2 = backup(
        &db,
        &sealer,
        &tmp.path().join("b2"),
        &rep_settings(&identity),
    )
    .await;
    std::fs::copy(
        archive::sidecar_path(&rep2.file),
        archive::sidecar_path(&rep.file),
    )
    .unwrap();
    let e = restore::restore(&rep.file, &identity, &target, false, true)
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("bytes") || e.to_string().contains("sha256"),
        "{e:#}"
    );
}

/// Settings whose recipient is the public key in an identity file.
fn rep_settings(identity: &Path) -> Settings {
    let text = std::fs::read_to_string(identity).unwrap();
    let public = text
        .lines()
        .find_map(|l| l.strip_prefix("# public key: "))
        .unwrap()
        .to_string();
    settings_with(vec![public])
}

#[test]
fn recipients_are_checked_and_private_keys_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (public, identity) = age_key(tmp.path(), "k.txt");
    assert_eq!(
        archive::parse_recipients(std::slice::from_ref(&public))
            .unwrap()
            .len(),
        1
    );
    let secret = std::fs::read_to_string(identity)
        .unwrap()
        .lines()
        .find(|l| l.starts_with("AGE-SECRET-KEY-"))
        .unwrap()
        .to_string();
    let e = archive::parse_recipients(std::slice::from_ref(&secret))
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("private key"));
    assert!(!e.contains(&secret[16..]), "the private key is echoed");
    assert!(archive::parse_recipients(&["age1nope".into()]).is_err());
    let pq = age::pq::Identity::generate().to_public().to_string();
    assert!(archive::parse_recipients(std::slice::from_ref(&pq)).is_ok());
    assert!(
        archive::parse_recipients(&[pq, public]).is_err(),
        "mixed kinds"
    );
}

fn at(y: i32, m: u32, d: u32, h: u32) -> chrono::DateTime<chrono::Utc> {
    chrono::Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

#[test]
fn retention_keeps_7_daily_4_weekly_6_monthly() {
    // Two backups a day for a year, ending Sunday 2026-12-20.
    let end = at(2026, 12, 20, 15);
    let mut items = Vec::new();
    for day in 0..365 {
        for h in [3, 15] {
            let t = end - chrono::Duration::days(day) - chrono::Duration::hours(15 - h);
            items.push((archive::file_name(t.timestamp_millis()), t));
        }
    }
    let gone: std::collections::HashSet<String> = retention::to_delete(&items, retention::POLICY)
        .into_iter()
        .collect();
    let kept: Vec<_> = items
        .iter()
        .filter(|(n, _)| !gone.contains(n))
        .map(|(_, t)| *t)
        .collect();
    // 7 days (Dec 14-20), the newest of weeks before (Dec 13, Dec 6, Nov 29: the week of Dec 14 is already
    // kept), and the newest of the months before (Nov 30, Oct 31, Sep 30, Aug 31, Jul 31): Nov 29 is in the
    // weekly set, Nov 30 is the month's newest.
    let mut want: Vec<_> = (14..=20).map(|d| at(2026, 12, d, 15)).collect();
    want.extend([
        at(2026, 12, 13, 15),
        at(2026, 12, 6, 15),
        at(2026, 11, 29, 15),
    ]);
    want.extend([
        at(2026, 11, 30, 15),
        at(2026, 10, 31, 15),
        at(2026, 9, 30, 15),
        at(2026, 8, 31, 15),
        at(2026, 7, 31, 15),
    ]);
    let mut kept_sorted = kept.clone();
    kept_sorted.sort();
    want.sort();
    assert_eq!(kept_sorted, want);

    // A single backup is always kept; nothing to do on an empty list.
    assert!(retention::to_delete(&items[..1], retention::POLICY).is_empty());
    assert!(retention::to_delete(&[], retention::POLICY).is_empty());
}

#[test]
fn local_prune_removes_only_backups_and_their_sidecars() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for day in 1..=20 {
        let name = archive::file_name(at(2026, 12, day, 3).timestamp_millis());
        std::fs::write(d.join(&name), b"x").unwrap();
        std::fs::write(d.join(format!("{name}.json")), b"{}").unwrap();
    }
    std::fs::write(d.join("notes.txt"), b"keep me").unwrap();
    std::fs::write(
        d.join("sealpilot-garbage.sp-backup.age"),
        b"not ours by name",
    )
    .unwrap();
    let n = prune_local(d).unwrap();
    // Kept: Dec 14-20 (daily), Dec 13 and Dec 6 (weekly; Nov is empty), and Dec 20 is the month.
    assert_eq!(n, 20 - 9);
    let names: Vec<String> = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names
            .iter()
            .filter(|n| n.ends_with(".sp-backup.age"))
            .count(),
        10
    );
    assert_eq!(
        names
            .iter()
            .filter(|n| n.ends_with(".sp-backup.age.json"))
            .count(),
        9
    );
    assert!(names.contains(&"notes.txt".to_string()));
}

#[test]
fn next_run_is_the_next_hour_in_the_owner_zone() {
    let s = Settings {
        enabled: true,
        hour: 3,
        enabled_at: Some(at(2026, 12, 20, 10).timestamp_millis()),
        ..Settings::default()
    };
    let st = Status::default();
    // UTC: tomorrow 03:00.
    assert_eq!(
        next_run(&s, &st, 0, at(2026, 12, 20, 11).timestamp_millis()),
        Some(at(2026, 12, 21, 3).timestamp_millis())
    );
    // UTC+8: 03:00 local is 19:00 UTC the day before; enabled at 18:00 local (10:00 UTC), so 19:00 UTC Dec 20.
    assert_eq!(
        next_run(&s, &st, 480, 0),
        Some(at(2026, 12, 20, 19).timestamp_millis())
    );
    // After a run, the next day.
    let ran = Status {
        last_attempt_at: Some(at(2026, 12, 21, 3).timestamp_millis() + 5_000),
        ..Status::default()
    };
    assert_eq!(
        next_run(&s, &ran, 0, 0),
        Some(at(2026, 12, 22, 3).timestamp_millis())
    );
    // A server down over the hour runs as soon as it is back (the due time is in the past).
    assert!(next_run(&s, &st, 0, 0).unwrap() < at(2026, 12, 23, 0).timestamp_millis());
    assert_eq!(next_run(&Settings::default(), &st, 0, 0), None);
}

// ---- a fake GitHub -------------------------------------------------------------------------------------------

#[derive(Default)]
struct Gh {
    releases: Vec<(u64, String)>,
    assets: Vec<(u64, u64, String, usize)>,
    next: u64,
    /// method, url, authorized with the right token
    log: Vec<(String, String, bool)>,
    /// Answer everything with this status (and echo the token in the message, as a broken proxy might).
    fail_with: Option<u16>,
}

#[derive(Default, Clone)]
struct FakeGithub(Arc<Mutex<Gh>>);

fn resp(status: u16, v: Value) -> github::Response {
    github::Response {
        status,
        body: serde_json::to_vec(&v).unwrap(),
    }
}

#[async_trait]
impl github::Transport for FakeGithub {
    async fn send(&self, req: github::Request) -> Result<github::Response> {
        let mut g = self.0.lock().unwrap();
        let auth = req
            .headers
            .iter()
            .find(|(k, _)| *k == "Authorization")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let authed = auth == format!("Bearer {TOKEN}");
        g.log
            .push((req.method.to_string(), req.url.clone(), authed));
        if let Some(code) = g.fail_with {
            return Ok(resp(
                code,
                json!({"message": format!("Bad credentials for {auth}")}),
            ));
        }
        if !authed {
            return Ok(resp(401, json!({"message": "Bad credentials"})));
        }
        let api = format!("{}/repos/me/vault", github::API);
        let up = format!("{}/repos/me/vault", github::UPLOADS);
        let url = req.url.clone();
        if let Some(tag) = url.strip_prefix(&format!("{api}/releases/tags/")) {
            return Ok(match g.releases.iter().find(|(_, t)| t == tag) {
                Some((id, _)) => resp(200, json!({"id": id})),
                None => resp(404, json!({"message": "Not Found"})),
            });
        }
        if req.method == "POST" && url == format!("{api}/releases") {
            let b: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
            g.next += 1;
            let id = g.next;
            g.releases
                .push((id, b["tag_name"].as_str().unwrap().to_string()));
            return Ok(resp(201, json!({"id": id})));
        }
        if req.method == "POST" && url.starts_with(&format!("{up}/releases/")) {
            let (path, query) = url.split_once('?').unwrap();
            let rel: u64 = path.rsplit('/').nth(1).unwrap().parse().unwrap();
            let name = query.strip_prefix("name=").unwrap().to_string();
            g.next += 1;
            let id = g.next;
            g.assets
                .push((id, rel, name, req.body.map(|b| b.len()).unwrap_or(0)));
            return Ok(resp(201, json!({"id": id})));
        }
        if req.method == "GET" && url.contains("/assets?") {
            let rel: u64 = url
                .split("/releases/")
                .nth(1)
                .unwrap()
                .split('/')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let page: usize = url.rsplit("page=").next().unwrap().parse().unwrap();
            let list: Vec<Value> = g
                .assets
                .iter()
                .filter(|a| a.1 == rel)
                .skip((page - 1) * 100)
                .take(100)
                .map(|a| json!({"id": a.0, "name": a.2}))
                .collect();
            return Ok(resp(200, json!(list)));
        }
        if req.method == "DELETE" {
            let id: u64 = url.rsplit('/').next().unwrap().parse().unwrap();
            g.assets.retain(|a| a.0 != id);
            return Ok(github::Response {
                status: 204,
                body: vec![],
            });
        }
        Ok(resp(404, json!({"message": "Not Found"})))
    }
}

impl FakeGithub {
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .0
            .lock()
            .unwrap()
            .assets
            .iter()
            .map(|a| a.2.clone())
            .collect();
        v.sort();
        v
    }
}

#[tokio::test]
async fn github_destination_uploads_and_prunes() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, sealer) = seeded(tmp.path()).await;
    let (public, _) = age_key(tmp.path(), "key.txt");
    store_token(&db, &sealer, TOKEN).await.unwrap();
    let fake = FakeGithub::default();
    let settings = Settings {
        recipients: vec![public],
        github_repo: Some("me/vault".into()),
        ..Settings::default()
    };
    let out = tmp.path().join("backups");
    // Twenty daily runs on a fixed clock.
    for day in 1..=20 {
        clock::set(at(2026, 12, day, 3).timestamp_millis());
        let job = Job {
            db: &db,
            sealer: &sealer,
            dir: &out,
            transport: Arc::new(fake.clone()),
            settings: &settings,
            skip_github: false,
        };
        let rep = run_once(&job).await.map_err(|f| f.error).unwrap();
        assert_eq!(rep.destinations, ["local", "github"]);
    }
    clock::clear();
    {
        let g = fake.0.lock().unwrap();
        assert_eq!(g.releases.len(), 1, "one release, created once");
        assert_eq!(g.releases[0].1, github::DEFAULT_TAG);
        assert!(g.log.iter().all(|(_, _, authed)| *authed));
        assert!(g.log.iter().all(|(_, url, _)| !url.contains(TOKEN)));
    }
    // The same retention as the local folder: 9 backups, each with its sidecar.
    let names = fake.names();
    assert_eq!(names.len(), 18, "{names:?}");
    let local: Vec<String> = {
        let mut v: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(archive::PREFIX))
            .collect();
        v.sort();
        v
    };
    assert_eq!(names, local);
    assert!(names.contains(&archive::file_name(at(2026, 12, 6, 3).timestamp_millis())));
    assert!(!names.contains(&archive::file_name(at(2026, 12, 7, 3).timestamp_millis())));

    // Skipped on request (CLI --no-github).
    let n = fake.0.lock().unwrap().log.len();
    let job = Job {
        db: &db,
        sealer: &sealer,
        dir: &tmp.path().join("other"),
        transport: Arc::new(fake.clone()),
        settings: &settings,
        skip_github: true,
    };
    run_once(&job).await.map_err(|f| f.error).unwrap();
    assert_eq!(fake.0.lock().unwrap().log.len(), n);
}

/// Captures what the app logs.
#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn test_state(dir: &Path) -> Arc<AppState> {
    let db = crate::open_db(&dir.join("t.db")).await.unwrap();
    let state = crate::build_state(db, Sealer::new(&[3; 32]), false, None, dir.to_path_buf())
        .await
        .unwrap();
    crate::plug::ready(&state).await;
    state
}

#[tokio::test]
async fn token_never_reaches_logs_audit_status_or_the_api() {
    let logs = LogBuf::default();
    let w = logs.clone();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || w.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let tmp = tempfile::tempdir().unwrap();
    let state = test_state(tmp.path()).await;
    let fake = FakeGithub::default();
    state.backup.set_transport(Arc::new(fake.clone()));
    let (public, _) = age_key(tmp.path(), "key.txt");

    // Saved through the API handler: sealed at rest, never returned.
    let body = PutBody {
        enabled: true,
        hour: 4,
        recipients: vec![public],
        github_repo: Some("me/vault".into()),
        github_tag: None,
        github_token: Some(TOKEN.into()),
        clear_github_token: false,
    };
    let Json(v) = put_settings(Authed, State(state.clone()), Json(body))
        .await
        .unwrap();
    assert_eq!(v["github_token_set"], true);
    assert_eq!(v["enabled"], true);
    assert!(v["next_run_at"].is_i64());
    assert!(!v.to_string().contains(TOKEN));
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM settings")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert!(
        rows.iter().all(|(_, v)| !v.contains(TOKEN)),
        "token stored in the clear"
    );

    // A good run, then GitHub failing with the token echoed in its message.
    let Json(v) = run_now(Authed, State(state.clone())).await.unwrap();
    assert_eq!(v["status"]["last_destinations"], json!(["local", "github"]));
    assert!(v["status"]["last_size"].as_u64().unwrap() > 0);
    fake.0.lock().unwrap().fail_with = Some(401);
    let e = run_now(Authed, State(state.clone())).await.unwrap_err();
    let failed = format!("{e:?}");
    assert!(failed.contains("401"), "{failed}");
    assert!(failed.contains("[redacted]"), "{failed}");
    assert!(!failed.contains(TOKEN));
    // A second failure does not alert again.
    let _ = run_now(Authed, State(state.clone())).await.unwrap_err();
    let st = load_status(&state.db).await.unwrap();
    assert!(st.alerted);
    assert!(st.last_ok_at.is_some());
    let err = st.last_error.clone().unwrap();
    assert!(err.contains("token is wrong"), "{err}");
    assert!(!err.contains(TOKEN));

    state.kernel.flush_audit().await;
    let audit: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT plugin, permission, ok FROM kernel_audit WHERE plugin = ?")
            .bind(AUDIT_ID)
            .fetch_all(&state.db)
            .await
            .unwrap();
    assert!(audit.contains(&(AUDIT_ID.into(), "backup:manual".into(), 1)));
    assert!(audit.contains(&(AUDIT_ID.into(), "backup:github".into(), 0)));
    let all: Vec<(String, String)> = sqlx::query_as("SELECT plugin, permission FROM kernel_audit")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert!(all
        .iter()
        .all(|(p, x)| !p.contains(TOKEN) && !x.contains(TOKEN)));
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM settings")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert!(rows.iter().all(|(_, v)| !v.contains(TOKEN)));
    let Json(v) = get(Authed, State(state.clone())).await.unwrap();
    assert!(!v.to_string().contains(TOKEN));

    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("backup failed"), "logs captured: {text}");
    assert!(!text.contains(TOKEN), "token in the logs");
    assert!(
        !text.contains("11TESTONLY"),
        "part of the token in the logs"
    );
}

#[tokio::test]
async fn settings_are_validated() {
    let tmp = tempfile::tempdir().unwrap();
    let state = test_state(tmp.path()).await;
    let (public, identity) = age_key(tmp.path(), "key.txt");
    let secret = std::fs::read_to_string(identity)
        .unwrap()
        .lines()
        .find(|l| l.starts_with("AGE-SECRET-KEY-"))
        .unwrap()
        .to_string();
    let put = |b: PutBody| put_settings(Authed, State(state.clone()), Json(b));
    let base = || PutBody {
        enabled: false,
        hour: 3,
        recipients: vec![],
        github_repo: None,
        github_tag: None,
        github_token: None,
        clear_github_token: false,
    };
    // Off by default.
    let Json(v) = get(Authed, State(state.clone())).await.unwrap();
    assert_eq!(v["enabled"], false);
    assert_eq!(v["next_run_at"], Value::Null);
    // On needs a key; a private key is refused and not echoed.
    assert!(put(PutBody {
        enabled: true,
        ..base()
    })
    .await
    .is_err());
    let e = put(PutBody {
        recipients: vec![secret.clone()],
        ..base()
    })
    .await
    .unwrap_err();
    assert!(!format!("{e:?}").contains(&secret[16..]));
    assert!(load_settings(&state.db)
        .await
        .unwrap()
        .recipients
        .is_empty());
    // A repository needs a token; bad names are refused.
    assert!(put(PutBody {
        recipients: vec![public.clone()],
        github_repo: Some("me/vault".into()),
        ..base()
    })
    .await
    .is_err());
    assert!(put(PutBody {
        github_repo: Some("no-slash".into()),
        github_token: Some(TOKEN.into()),
        ..base()
    })
    .await
    .is_err());
    assert!(put(PutBody { hour: 24, ..base() }).await.is_err());
    let Json(v) = put(PutBody {
        enabled: true,
        recipients: vec![public],
        ..base()
    })
    .await
    .unwrap();
    assert_eq!(v["github"], Value::Null);
    assert!(v["next_run_at"].is_i64());
}

#[test]
fn alert_text_in_both_languages() {
    let t = at(2026, 12, 19, 19).timestamp_millis();
    let zh = alert_text("zh", "GitHub: HTTP 401", Some(t), 480);
    assert!(
        zh.contains("备份失败") && zh.contains("2026-12-20 03:00"),
        "{zh}"
    );
    let en = alert_text("en", "disk full", None, 0);
    assert!(en.contains("backup failed") && en.contains("never"), "{en}");
}
