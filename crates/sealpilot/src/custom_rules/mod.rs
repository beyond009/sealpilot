//! Rules the user writes in JavaScript (docs/custom-rules.md). They belong to `rules.custom`: its routes create,
//! edit and test them (`/api/p/rules.custom/…`), and the app's old `/api/custom-rules` paths forward there.
//! The plugin runs the enabled rules on the monitor's `live.pass@1`.

use crate::auth::Authed;
use crate::journal::forward;
use crate::AppState;
use axum::extract::{Path, Request, State};
use axum::response::Response;
use std::sync::Arc;

pub use sealpilot_plugin_rules_custom::ID as RULES_PLUGIN;

/// `/api/custom-rules` → `rules.custom` `/rules` (404 while the plugin is off).
pub async fn rules_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, RULES_PLUGIN, "/rules", req).await
}

/// `/api/custom-rules/{id}` → `rules.custom` `/rules/{id}`.
pub async fn rule_alias(
    _: Authed,
    State(s): State<Arc<AppState>>,
    Path(id): Path<i64>,
    req: Request,
) -> Response {
    forward(&s, RULES_PLUGIN, &format!("/rules/{id}"), req).await
}

/// `/api/custom-rules/test` → `rules.custom` `/test`.
pub async fn test_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, RULES_PLUGIN, "/test", req).await
}

/// `/api/custom-rules/spec` → `rules.custom` `/spec`.
pub async fn spec_alias(_: Authed, State(s): State<Arc<AppState>>, req: Request) -> Response {
    forward(&s, RULES_PLUGIN, "/spec", req).await
}
