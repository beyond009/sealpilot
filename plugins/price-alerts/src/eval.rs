//! Pure types, validation, trigger evaluation, and notification formatting for `sealpilot.price-alerts`.

use serde::{Deserialize, Serialize};

pub const MIN_COOLDOWN_MIN: i64 = 1;
pub const MAX_COOLDOWN_MIN: i64 = 10_080; // 7 days
pub const MAX_NOTE_CHARS: usize = 240;
pub const MAX_EXCHANGE_LEN: usize = 32;
pub const MAX_INST_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Above,
    Below,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Above => "above",
            Direction::Below => "below",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "above" => Some(Direction::Above),
            "below" => Some(Direction::Below),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    Once,
    Repeat,
}

impl RepeatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RepeatMode::Once => "once",
            RepeatMode::Repeat => "repeat",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "once" => Some(RepeatMode::Once),
            "repeat" => Some(RepeatMode::Repeat),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceAlert {
    pub id: i64,
    pub exchange: String,
    pub inst: String,
    pub direction: Direction,
    pub target_px: f64,
    pub mode: RepeatMode,
    pub cooldown_min: i64,
    pub note: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub trigger_count: i64,
    pub last_triggered_at: Option<i64>,
    pub last_triggered_px: Option<f64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriggerRecord {
    pub id: i64,
    pub alert_id: Option<i64>,
    pub exchange: String,
    pub inst: String,
    pub direction: Direction,
    pub target_px: f64,
    pub triggered_px: f64,
    pub note: String,
    pub triggered_at: i64,
    pub delivered: i64,
    pub failed: i64,
    pub delivery_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PriceTick {
    pub exchange: String,
    pub inst: String,
    pub mark: f64,
    pub ts: i64,
}

/// Normalize an exchange name to lowercase ASCII `[a-z0-9_-]`.
pub fn normalize_exchange(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > MAX_EXCHANGE_LEN {
        return Err("exchange must be 1 to 32 characters".into());
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err("exchange contains invalid characters".into());
    }
    Ok(s)
}

/// Trim an instrument identifier while preserving original casing (e.g. Hyperliquid `kPEPE`, `kBONK`).
pub fn normalize_inst(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > MAX_INST_LEN {
        return Err("instrument must be 1 to 64 characters".into());
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("instrument cannot contain spaces or control characters".into());
    }
    Ok(s.to_string())
}

pub fn canonical_inst(exchange: &str, raw: &str) -> Result<String, String> {
    let mut inst = normalize_inst(raw)?;
    if !exchange.eq_ignore_ascii_case("hyperliquid") {
        inst.make_ascii_uppercase();
    }
    Ok(inst)
}

pub fn validate_target_px(px: f64) -> Result<f64, String> {
    if !px.is_finite() || px <= 0.0 {
        return Err("target_px must be a positive finite number".into());
    }
    Ok(px)
}

pub fn validate_cooldown_min(min: i64) -> Result<i64, String> {
    if !(MIN_COOLDOWN_MIN..=MAX_COOLDOWN_MIN).contains(&min) {
        return Err(format!(
            "cooldown_min must be between {MIN_COOLDOWN_MIN} and {MAX_COOLDOWN_MIN}"
        ));
    }
    Ok(min)
}

pub fn normalize_note(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.chars().count() > MAX_NOTE_CHARS {
        return Err(format!("note must be at most {MAX_NOTE_CHARS} characters"));
    }
    Ok(s.to_string())
}

/// Returns true if `mark` triggers `alert` at `now_ms`.
pub fn should_trigger(alert: &PriceAlert, mark: f64, now_ms: i64) -> bool {
    if !alert.enabled || !mark.is_finite() || mark <= 0.0 {
        return false;
    }
    let hit = match alert.direction {
        Direction::Above => mark >= alert.target_px,
        Direction::Below => mark <= alert.target_px,
    };
    if !hit {
        return false;
    }
    match alert.mode {
        RepeatMode::Once => true,
        RepeatMode::Repeat => {
            let cooldown_ms = alert
                .cooldown_min
                .max(MIN_COOLDOWN_MIN)
                .saturating_mul(60_000);
            alert
                .last_triggered_at
                .is_none_or(|t| now_ms.saturating_sub(t) >= cooldown_ms)
        }
    }
}

/// Format a price for human-readable notifications.
pub fn format_price(px: f64) -> String {
    if !px.is_finite() {
        return "—".into();
    }
    let abs = px.abs();
    let s = if abs >= 1000.0 {
        let raw = format!("{px:.2}");
        trim_zeros(&raw)
    } else if abs >= 1.0 {
        let raw = format!("{px:.4}");
        trim_zeros(&raw)
    } else if abs >= 0.01 {
        let raw = format!("{px:.6}");
        trim_zeros(&raw)
    } else {
        let raw = format!("{px:.8}");
        trim_zeros(&raw)
    };
    if abs >= 1000.0 {
        add_thousands(&s)
    } else {
        s
    }
}

fn trim_zeros(s: &str) -> String {
    if let Some((int, frac)) = s.split_once('.') {
        let frac = frac.trim_end_matches('0');
        if frac.is_empty() {
            int.to_string()
        } else {
            format!("{int}.{frac}")
        }
    } else {
        s.to_string()
    }
}

fn add_thousands(s: &str) -> String {
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        ("-", r)
    } else {
        ("", s)
    };
    let (int, frac) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let bytes = int.as_bytes();
    let mut out = String::with_capacity(s.len() + bytes.len() / 3);
    out.push_str(sign);
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(*b as char);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(f);
    }
    out
}

/// Format `(title, body)` for `ctx.notify()`.
pub fn format_notification(alert: &PriceAlert, mark: f64, lang: &str) -> (String, String) {
    let target = format_price(alert.target_px);
    let now = format_price(mark);
    let ex = alert.exchange.to_ascii_uppercase();
    let zh = lang.eq_ignore_ascii_case("zh");
    if zh {
        let verb = match alert.direction {
            Direction::Above => "涨破",
            Direction::Below => "跌破",
        };
        let mut body = format!(
            "🔔 {} ({}) {} {}（当前 {}）",
            alert.inst, ex, verb, target, now
        );
        if !alert.note.is_empty() {
            body.push_str(&format!("\n备注：{}", alert.note));
        }
        ("SealPilot · 价格报警".into(), body)
    } else {
        let verb = match alert.direction {
            Direction::Above => "crossed above",
            Direction::Below => "crossed below",
        };
        let mut body = format!(
            "🔔 {} ({}) {} {} (now {})",
            alert.inst, ex, verb, target, now
        );
        if !alert.note.is_empty() {
            body.push_str(&format!("\nNote: {}", alert.note));
        }
        ("SealPilot · Price alert".into(), body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(direction: Direction, target_px: f64, mode: RepeatMode) -> PriceAlert {
        PriceAlert {
            id: 1,
            exchange: "okx".into(),
            inst: "BTC-USDT-SWAP".into(),
            direction,
            target_px,
            mode,
            cooldown_min: 10,
            note: String::new(),
            enabled: true,
            disabled_reason: None,
            trigger_count: 0,
            last_triggered_at: None,
            last_triggered_px: None,
            created_at: 1000,
            updated_at: 1000,
        }
    }

    #[test]
    fn trigger_boundaries_and_invalid_marks() {
        let above = sample(Direction::Above, 100_000.0, RepeatMode::Once);
        assert!(!should_trigger(&above, 99_999.99, 1000));
        assert!(should_trigger(&above, 100_000.0, 1000));
        assert!(should_trigger(&above, 101_000.0, 1000));
        assert!(!should_trigger(&above, f64::NAN, 1000));
        assert!(!should_trigger(&above, 0.0, 1000));
        assert!(!should_trigger(&above, -10.0, 1000));

        let below = sample(Direction::Below, 90_000.0, RepeatMode::Once);
        assert!(!should_trigger(&below, 90_000.01, 1000));
        assert!(should_trigger(&below, 90_000.0, 1000));
        assert!(should_trigger(&below, 88_000.0, 1000));

        let mut disabled = above.clone();
        disabled.enabled = false;
        assert!(!should_trigger(&disabled, 105_000.0, 1000));
    }

    #[test]
    fn repeat_cooldown_is_enforced() {
        let mut a = sample(Direction::Below, 90_000.0, RepeatMode::Repeat);
        a.cooldown_min = 5;
        let t0 = 1_000_000;
        assert!(should_trigger(&a, 89_000.0, t0));
        a.last_triggered_at = Some(t0);
        assert!(!should_trigger(&a, 89_000.0, t0 + 4 * 60_000));
        assert!(!should_trigger(&a, 89_000.0, t0 + 5 * 60_000 - 1));
        assert!(should_trigger(&a, 89_000.0, t0 + 5 * 60_000));
    }

    #[test]
    fn canonical_instrument_keys() {
        assert_eq!(canonical_inst("binance", " btcusdt ").unwrap(), "BTCUSDT");
        assert_eq!(
            canonical_inst("okx", "btc-usdt-swap").unwrap(),
            "BTC-USDT-SWAP"
        );
        assert_eq!(canonical_inst("hyperliquid", "kPEPE").unwrap(), "kPEPE");
    }

    #[test]
    fn validation_preserves_inst_case() {
        assert_eq!(normalize_exchange(" OKX ").unwrap(), "okx");
        assert!(normalize_exchange("bad venue").is_err());
        assert_eq!(normalize_inst(" kPEPE ").unwrap(), "kPEPE");
        assert!(normalize_inst("BTC USDT").is_err());
        assert!(normalize_inst("").is_err());
        assert!(validate_target_px(0.0).is_err());
        assert!(validate_target_px(f64::INFINITY).is_err());
        assert_eq!(validate_target_px(12.5).unwrap(), 12.5);
        assert!(validate_cooldown_min(0).is_err());
        assert!(validate_cooldown_min(10_081).is_err());
        assert_eq!(validate_cooldown_min(15).unwrap(), 15);
        assert!(normalize_note(&"a".repeat(241)).is_err());
        assert_eq!(normalize_note("  take profit  ").unwrap(), "take profit");
    }

    #[test]
    fn formats_prices_and_notifications() {
        assert_eq!(format_price(100_000.0), "100,000");
        assert_eq!(format_price(98_420.5), "98,420.5");
        assert_eq!(format_price(12.345), "12.345");
        assert_eq!(format_price(0.00456), "0.00456");

        let mut a = sample(Direction::Above, 100_000.0, RepeatMode::Once);
        let (tz, bz) = format_notification(&a, 100_250.5, "zh");
        assert_eq!(tz, "SealPilot · 价格报警");
        assert_eq!(bz, "🔔 BTC-USDT-SWAP (OKX) 涨破 100,000（当前 100,250.5）");

        a.direction = Direction::Below;
        a.note = "check stop".into();
        let (te, be) = format_notification(&a, 99_500.0, "en");
        assert_eq!(te, "SealPilot · Price alert");
        assert_eq!(
            be,
            "🔔 BTC-USDT-SWAP (OKX) crossed below 100,000 (now 99,500)\nNote: check stop"
        );
    }
}
