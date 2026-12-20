//! One admin account: first-run setup (guarded by a one-time token printed in the log), login, sessions.

use crate::{now_ms, ApiError, AppState};
use argon2::password_hash::{
    rand_core::OsRng as PhOsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;
use axum::extract::{FromRef, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::Json;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const COOKIE: &str = "sealpilot_session";
const SESSION_DAYS: i64 = 30;
const MIN_PASSWORD: usize = 10;
/// Failed logins allowed per window, across all clients (the server usually sits behind a proxy).
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);

pub fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Constant-time comparison for the setup token.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub async fn user_exists(state: &AppState) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(&state.db)
        .await?
        > 0)
}

#[derive(Deserialize)]
pub struct SetupBody {
    setup_token: String,
    password: String,
}

pub async fn setup(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(b): Json<SetupBody>,
) -> Result<(CookieJar, Json<Value>), ApiError> {
    if user_exists(&state).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "already set up"));
    }
    let expected = state.setup_token.lock().await.clone();
    match expected {
        Some(t) if same(&t, b.setup_token.trim()) => {}
        _ => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "wrong setup token (see the server log)",
            ))
        }
    }
    check_password(&b.password)?;
    let hash = hash_password(&b.password)?;
    // INSERT only when no user exists, so two racing setups cannot both win.
    let r = sqlx::query("INSERT INTO users (password_hash, created_at) SELECT ?, ? WHERE NOT EXISTS (SELECT 1 FROM users)")
        .bind(hash)
        .bind(now_ms())
        .execute(&state.db)
        .await?;
    if r.rows_affected() == 0 {
        return Err(ApiError::new(StatusCode::CONFLICT, "already set up"));
    }
    *state.setup_token.lock().await = None;
    let user_id = r.last_insert_rowid();
    let jar = start_session(&state, jar, user_id).await?;
    Ok((jar, Json(json!({"ok": true}))))
}

#[derive(Deserialize)]
pub struct LoginBody {
    password: String,
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(b): Json<LoginBody>,
) -> Result<(CookieJar, Json<Value>), ApiError> {
    {
        let mut f = state.login_failures.lock().await;
        f.retain(|t| t.elapsed() < FAILURE_WINDOW);
        if f.len() >= MAX_FAILURES {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed logins; wait a minute",
            ));
        }
    }
    let row: Option<(i64, String)> = sqlx::query_as("SELECT id, password_hash FROM users LIMIT 1")
        .fetch_optional(&state.db)
        .await?;
    let ok = match &row {
        Some((_, h)) => PasswordHash::new(h)
            .map(|p| {
                Argon2::default()
                    .verify_password(b.password.as_bytes(), &p)
                    .is_ok()
            })
            .unwrap_or(false),
        None => false,
    };
    if !ok {
        state.login_failures.lock().await.push(Instant::now());
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "wrong password"));
    }
    let jar = start_session(&state, jar, row.expect("checked").0).await?;
    Ok((jar, Json(json!({"ok": true}))))
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
) -> Result<(CookieJar, Json<Value>), ApiError> {
    if let Some(c) = jar.get(COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(token_hash(c.value()))
            .execute(&state.db)
            .await?;
    }
    Ok((
        jar.remove(Cookie::build(COOKIE).path("/")),
        Json(json!({"ok": true})),
    ))
}

/// What the UI needs to pick a screen: setup, login or the app; and where the source is (AGPL-3.0 §13).
pub async fn session_info(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
) -> Result<Json<Value>, ApiError> {
    let setup_needed = !user_exists(&state).await?;
    let logged_in = match jar.get(COOKIE) {
        Some(c) => session_user(&state, c.value()).await?.is_some(),
        None => false,
    };
    Ok(Json(
        json!({"setup_needed": setup_needed, "logged_in": logged_in, "source_url": crate::config::source_url()}),
    ))
}

async fn start_session(
    state: &AppState,
    jar: CookieJar,
    user_id: i64,
) -> Result<CookieJar, ApiError> {
    let token = random_token();
    let now = now_ms();
    sqlx::query("DELETE FROM sessions WHERE expires_at < ?")
        .bind(now)
        .execute(&state.db)
        .await?;
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
    )
    .bind(token_hash(&token))
    .bind(user_id)
    .bind(now)
    .bind(now + SESSION_DAYS * 86_400_000)
    .execute(&state.db)
    .await?;
    let cookie = Cookie::build((COOKIE, token))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Strict)
        .secure(state.secure_cookie)
        .max_age(time_days(SESSION_DAYS))
        .build();
    Ok(jar.add(cookie))
}

fn time_days(d: i64) -> time::Duration {
    time::Duration::days(d)
}

async fn session_user(state: &AppState, token: &str) -> Result<Option<i64>, ApiError> {
    session_user_in(&state.db, token).await
}

async fn session_user_in(db: &sqlx::SqlitePool, token: &str) -> Result<Option<i64>, ApiError> {
    Ok(
        sqlx::query_scalar("SELECT user_id FROM sessions WHERE token_hash = ? AND expires_at > ?")
            .bind(token_hash(token))
            .bind(now_ms())
            .fetch_optional(db)
            .await?,
    )
}

/// The kernel's session check for `/api/p/*`: the same cookie session as every other API route.
pub struct SessionCheck {
    pub db: sqlx::SqlitePool,
}

#[async_trait::async_trait]
impl sealpilot_kernel::AuthCheck for SessionCheck {
    async fn check(&self, parts: &Parts) -> bool {
        let jar = CookieJar::from_headers(&parts.headers);
        match jar.get(COOKIE) {
            Some(c) => matches!(session_user_in(&self.db, c.value()).await, Ok(Some(_))),
            None => false,
        }
    }
}

fn check_password(p: &str) -> Result<(), ApiError> {
    if p.chars().count() < MIN_PASSWORD {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("use at least {MIN_PASSWORD} characters"),
        ));
    }
    Ok(())
}

fn hash_password(p: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut PhOsRng);
    Argon2::default()
        .hash_password(p.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not hash the password",
            )
        })
}

/// Extractor for handlers that need a logged-in user.
pub struct Authed;

impl<S> FromRequestParts<S> for Authed
where
    Arc<AppState>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &S) -> Result<Self, Self::Rejection> {
        let state = Arc::<AppState>::from_ref(s);
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar
            .get(COOKIE)
            .map(|c| c.value().to_string())
            .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "log in first"))?;
        match session_user(&state, &token).await? {
            Some(_) => Ok(Authed),
            None => Err(ApiError::new(StatusCode::UNAUTHORIZED, "log in first")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_verifies() {
        let h = hash_password("correct horse battery").unwrap();
        let p = PasswordHash::new(&h).unwrap();
        assert!(Argon2::default()
            .verify_password(b"correct horse battery", &p)
            .is_ok());
        assert!(Argon2::default().verify_password(b"wrong", &p).is_err());
    }

    #[test]
    fn constant_time_compare() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
    }
}
