//! The React build, embedded in the binary. Unknown paths get index.html (client-side routing).
//!
//! The installable app's files get their own headers: the manifest is compiled in from `web/public` (so it is
//! served, with its content type, even by a binary built without the web app), and the service worker, the
//! version file and the manifest are always revalidated, so a new build reaches installed apps.

use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

#[derive(rust_embed::RustEmbed)]
#[folder = "../../web/dist"]
// Plugin bundles are served by `/plugins/<id>/…`, only while the plugin is on.
#[exclude = "plugins/*"]
struct Assets;

/// The web app manifest (what makes SealPilot installable on a phone's home screen).
pub const MANIFEST: &str = include_str!("../../../web/public/site.webmanifest");
pub const MANIFEST_PATH: &str = "site.webmanifest";
pub const MANIFEST_TYPE: &str = "application/manifest+json";

/// The content type for a served file.
pub fn content_type(name: &str) -> String {
    if name == MANIFEST_PATH || name.ends_with(".webmanifest") {
        return MANIFEST_TYPE.into();
    }
    if name.ends_with(".js") || name.ends_with(".mjs") {
        return "text/javascript".into();
    }
    mime_guess::from_path(name)
        .first_or_octet_stream()
        .as_ref()
        .to_string()
}

/// How long a browser may keep a served file.
pub fn cache_control(name: &str) -> &'static str {
    if name.starts_with("assets/") {
        // Hashed names: cached for good.
        "public, max-age=31536000, immutable"
    } else if name.starts_with("splash/")
        || name.starts_with("icons/")
        || name.starts_with("screenshots/")
    {
        // iOS launch images and manifest pictures: rarely change, fetched on install or launch.
        "public, max-age=604800"
    } else {
        // index.html, sw.js, version.json, the manifest: always revalidated.
        "no-cache"
    }
}

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if path == MANIFEST_PATH {
        return manifest().await;
    }
    let (file, name) = match Assets::get(path) {
        Some(f) if !path.is_empty() => (f, path),
        _ => match Assets::get("index.html") {
            Some(f) => (f, "index.html"),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    let mut res = (
        [
            (header::CONTENT_TYPE, content_type(name)),
            (header::CACHE_CONTROL, cache_control(name).to_string()),
        ],
        file.data,
    )
        .into_response();
    if name == "sw.js" {
        // The worker controls the whole origin.
        res.headers_mut()
            .insert("service-worker-allowed", HeaderValue::from_static("/"));
    }
    res
}

/// `GET /site.webmanifest`.
pub async fn manifest() -> Response {
    (
        [
            (header::CONTENT_TYPE, MANIFEST_TYPE),
            (header::CACHE_CONTROL, cache_control(MANIFEST_PATH)),
        ],
        MANIFEST,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_for_the_installable_app() {
        assert_eq!(
            content_type("site.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(content_type("sw.js"), "text/javascript");
        assert_eq!(content_type("assets/index-abc.js"), "text/javascript");
        assert_eq!(content_type("version.json"), "application/json");
        assert_eq!(content_type("splash/1170x2532-dark.png"), "image/png");
        assert_eq!(content_type("index.html"), "text/html");
    }

    #[test]
    fn worker_and_manifest_are_revalidated_assets_are_not() {
        for f in ["sw.js", "version.json", "site.webmanifest", "index.html"] {
            assert_eq!(cache_control(f), "no-cache", "{f}");
        }
        assert!(cache_control("assets/index-abc.js").contains("immutable"));
        assert!(cache_control("splash/750x1334-light.png").contains("max-age=604800"));
    }

    #[test]
    fn the_manifest_is_valid_and_installable() {
        let m: serde_json::Value =
            serde_json::from_str(MANIFEST).expect("site.webmanifest is JSON");
        assert_eq!(m["name"], "SealPilot");
        assert_eq!(m["display"], "standalone");
        assert_eq!(m["scope"], "/");
        assert!(m["start_url"].as_str().unwrap().starts_with('/'));
        let icons = m["icons"].as_array().unwrap();
        for size in ["192x192", "512x512"] {
            assert!(icons.iter().any(|i| i["sizes"] == size), "{size} icon");
        }
        assert!(icons.iter().any(|i| i["purpose"] == "maskable"));
        let shortcuts: Vec<&str> = m["shortcuts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["url"].as_str().unwrap())
            .collect();
        assert_eq!(shortcuts, ["/#live", "/#trades", "/#ai"]);
    }

    #[tokio::test]
    async fn serves_the_manifest_with_its_content_type() {
        let res = serve("/site.webmanifest".parse().unwrap()).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], MANIFEST_TYPE);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(body, MANIFEST.as_bytes());
    }
}
