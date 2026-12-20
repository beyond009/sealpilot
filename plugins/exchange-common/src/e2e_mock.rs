//! Test-only: the server end-to-end suite's mock exchange (`web/e2e/server`). Compiled only with the
//! `e2e-mock` cargo feature, which release builds (release.yml, the Dockerfile) never turn on; release.yml checks
//! that the marker below is absent from the binary.
//!
//! With the feature on and `SEALPILOT_E2E_EXCHANGE_URL` set to a loopback `http://127.0.0.1:<port>` address,
//! the Bybit adapter sends its requests there, straight from this process (the kernel's egress guard refuses
//! loopback on purpose), and opens no WebSocket. Keys are still sealed and signed by the vault as usual.

use sealpilot_exchange::{Client, Exchange};

/// The variable naming the mock; also the marker release.yml looks for.
pub const ENV: &str = "SEALPILOT_E2E_EXCHANGE_URL";

/// The mock's address, if this adapter is the mocked one and the address is a loopback http URL.
fn mock_url(exchange: Exchange) -> Option<String> {
    if exchange != Exchange::Bybit {
        return None;
    }
    let url = std::env::var(ENV).ok()?.trim_end_matches('/').to_string();
    let port = url.strip_prefix("http://127.0.0.1:")?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        tracing::error!("{ENV} must be http://127.0.0.1:<port>; ignoring it");
        return None;
    }
    Some(url)
}

/// A client whose Bybit requests go to the mock, when it is set.
pub fn client(exchange: Exchange) -> Option<Client> {
    let url = mock_url(exchange)?;
    tracing::warn!("e2e mock exchange: Bybit requests go to {url} (test build)");
    let mut c = Client::new();
    c.bybit_base = url;
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bybit_and_only_loopback() {
        // One test owns the variable (tests run in threads of one process).
        std::env::set_var(ENV, "http://127.0.0.1:4555/");
        assert_eq!(
            mock_url(Exchange::Bybit).as_deref(),
            Some("http://127.0.0.1:4555")
        );
        assert_eq!(mock_url(Exchange::Okx), None);
        std::env::set_var(ENV, "https://api.bybit.com");
        assert_eq!(mock_url(Exchange::Bybit), None);
        std::env::set_var(ENV, "http://127.0.0.1:80@evil.example");
        assert_eq!(mock_url(Exchange::Bybit), None);
        std::env::remove_var(ENV);
        assert_eq!(mock_url(Exchange::Bybit), None);
    }
}
