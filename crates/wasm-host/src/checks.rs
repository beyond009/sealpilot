//! The grant and size checks every host import runs before it calls
//! [`HostApi`](crate::HostApi), as plain functions.
//!
//! The WASM host calls them from its import implementations; the app's
//! process-plugin RPC calls the same functions, so a process plugin is held to
//! exactly the rules a WASM plugin is. Per-call budgets (host calls, HTTP
//! requests, model calls, messages) are not here: they belong to one WASM call
//! and are counted by the host.

use crate::grants::{Grants, TradeScope};
use crate::limits::Limits;
use crate::{HttpRequest, LlmRequest, Notification, PluginError, TradeFilter};

/// Why a check failed.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// A manifest violation: the plugin used something it was not granted.
    /// The WASM host traps the call and counts a failure.
    Denied { needed: String, action: String },
    /// An ordinary error value for the plugin (bad input, over a size limit).
    Refused(PluginError),
}

fn denied(needed: impl Into<String>, action: impl Into<String>) -> Check {
    Check::Denied {
        needed: needed.into(),
        action: action.into(),
    }
}

fn limit(msg: impl Into<String>) -> PluginError {
    PluginError::Limit(msg.into())
}

/// Longest notification title and body accepted from a plugin.
pub const MAX_TITLE_BYTES: usize = 512;
pub const MAX_BODY_BYTES: usize = 16 << 10;
/// Longest vault reference.
pub const MAX_REFERENCE_BYTES: usize = 256;
/// Header limits for `http.fetch`.
pub const MAX_HEADERS: usize = 64;
pub const MAX_HEADER_BYTES: usize = 8 << 10;
/// Headers a plugin may not set: the HTTP client owns them, and letting a
/// plugin set `Host` would let it reach other virtual hosts.
pub const FORBIDDEN_HEADERS: [&str; 10] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "proxy-authorization",
    "proxy-connection",
    "keep-alive",
];

/// A KV key: not empty, within the size limit.
pub fn kv_key(limits: &Limits, key: &str) -> Result<(), PluginError> {
    if key.is_empty() {
        return Err(PluginError::Invalid("empty key".into()));
    }
    if key.len() > limits.max_kv_key_bytes {
        return Err(limit(format!(
            "key is {} bytes; the limit is {}",
            key.len(),
            limits.max_kv_key_bytes
        )));
    }
    Ok(())
}

/// A KV value within the size limit.
pub fn kv_value(limits: &Limits, len: usize) -> Result<(), PluginError> {
    if len > limits.max_kv_value_bytes {
        return Err(limit(format!(
            "value is {len} bytes; the limit is {}",
            limits.max_kv_value_bytes
        )));
    }
    Ok(())
}

/// `read:trades`, and the filter narrowed to the granted accounts with its
/// row limit capped.
pub fn trade_filter(
    grants: &Grants,
    limits: &Limits,
    mut filter: TradeFilter,
    action: &str,
) -> Result<(TradeScope, TradeFilter), Check> {
    let Some(scope) = grants.trade_scope() else {
        return Err(denied("read:trades", action));
    };
    if let Some(allowed) = &scope.accounts {
        if let Some(other) = filter.accounts.iter().find(|a| !allowed.contains(*a)) {
            return Err(denied(
                format!("read:trades{{accounts=[{other}]}}"),
                format!("{action} on another account"),
            ));
        }
    }
    let max = limits.max_rows;
    filter.limit = Some(filter.limit.unwrap_or(max).min(max));
    Ok((scope, filter))
}

/// `http.fetch`: https only, a granted host name (no IP literal), no
/// credentials in the URL, body and header limits, no host-owned headers.
/// Returns the request with the URL normalised (fragment removed).
pub fn http_request(
    grants: &Grants,
    limits: &Limits,
    mut request: HttpRequest,
) -> Result<HttpRequest, Check> {
    let url = url::Url::parse(&request.url)
        .map_err(|e| Check::Refused(PluginError::Invalid(format!("bad url: {e}"))))?;
    let host = url.host_str().unwrap_or_default().to_string();
    if url.scheme() != "https" {
        return Err(denied(
            format!("net:{host} (https only)"),
            format!("http.fetch over {}", url.scheme()),
        ));
    }
    let domain = match url.host() {
        Some(url::Host::Domain(d)) => d.to_string(),
        Some(_) => {
            return Err(denied(
                format!("net:{host}"),
                "http.fetch to an IP address (grants name hosts)",
            ))
        }
        None => {
            return Err(Check::Refused(PluginError::Invalid(
                "url has no host".into(),
            )))
        }
    };
    let port = url.port_or_known_default().unwrap_or(443);
    if !grants.allows_net(&domain, port) {
        let needed = if port == 443 {
            format!("net:{domain}")
        } else {
            format!("net:{domain}:{port}")
        };
        return Err(denied(needed, format!("http.fetch to {domain}")));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Check::Refused(PluginError::Invalid(
            "credentials in URLs are not allowed".into(),
        )));
    }
    let max_body = limits.max_http_body_bytes;
    if request.body.len() > max_body {
        return Err(Check::Refused(limit(format!(
            "request body is {} bytes; the limit is {max_body}",
            request.body.len()
        ))));
    }
    if request.headers.len() > MAX_HEADERS {
        return Err(Check::Refused(limit("too many request headers")));
    }
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        let token = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        if !token
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
            || name.len() + value.len() > MAX_HEADER_BYTES
        {
            return Err(Check::Refused(PluginError::Invalid(format!(
                "bad header `{name}`"
            ))));
        }
        if FORBIDDEN_HEADERS.contains(&lower.as_str()) {
            return Err(Check::Refused(PluginError::Invalid(format!(
                "header `{name}` is set by the host"
            ))));
        }
    }
    let mut url = url;
    url.set_fragment(None);
    request.url = url.into();
    Ok(request)
}

/// `vault.secret.open`: a well-formed reference whose scope is granted.
pub fn secret_reference(grants: &Grants, reference: &str) -> Result<(), Check> {
    if reference.is_empty()
        || reference.len() > MAX_REFERENCE_BYTES
        || !reference.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Check::Refused(PluginError::Invalid(
            "bad secret reference".into(),
        )));
    }
    if !grants.allows_secret(reference) {
        let scope = reference.split_once(':').map_or(reference, |(s, _)| s);
        return Err(denied(format!("secrets:sign:{scope}"), "vault.secret.open"));
    }
    Ok(())
}

/// `llm.complete`: `llm:use`, and the prompt within the output limit.
pub fn llm_request(grants: &Grants, limits: &Limits, request: &LlmRequest) -> Result<(), Check> {
    if !grants.allows_llm() {
        return Err(denied("llm:use", "llm.complete"));
    }
    let size: usize = request.messages.iter().map(|m| m.content.len()).sum();
    if size > limits.max_output_bytes {
        return Err(Check::Refused(limit("prompt is too large")));
    }
    Ok(())
}

/// `notify.send`: `notify:send`, and a title and body within limits.
pub fn notification(grants: &Grants, n: &Notification) -> Result<(), Check> {
    if !grants.allows_notify() {
        return Err(denied("notify:send", "notify.send"));
    }
    if n.title.len() > MAX_TITLE_BYTES || n.body.len() > MAX_BODY_BYTES {
        return Err(Check::Refused(limit("notification is too large")));
    }
    Ok(())
}

/// `events.emit`: the event is in the manifest's emit list, and the payload
/// within the limit.
pub fn emit(
    grants: &Grants,
    limits: &Limits,
    name: &str,
    version: u32,
    payload_len: usize,
) -> Result<(), Check> {
    if !grants.allows_emit(name, version) {
        return Err(denied(
            format!("[events] emit = [\"{name}@{version}\"]"),
            "events.emit",
        ));
    }
    if payload_len > limits.max_event_payload_bytes {
        return Err(Check::Refused(limit(format!(
            "payload is {payload_len} bytes; the limit is {}",
            limits.max_event_payload_bytes
        ))));
    }
    Ok(())
}
