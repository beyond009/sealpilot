//! Services for the review plugins (`sealpilot.trial`, `sealpilot.bench`) and their consumers.
//!
//! - [`ReportSection`] (kind `report-section`): a paragraph of the end-of-day report. Any plugin may provide
//!   one (named after itself); the app collects every provider with [`Kernel::services_of`], sorts them by
//!   [`ReportSection::order`] and appends their text. The AI note (`daily-note`) stays last.
//! - [`TradeBench`] (kind `bench`, provided by `sealpilot.bench`): each closed trade against random entries
//!   near it. Consumers ask for trades to be worked out ([`TradeBench::want`]) and read results.
//!
//! [`Kernel::services_of`]: crate::Kernel::services_of

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::services::Service;

/// One paragraph of the daily report (kind `report-section`).
#[async_trait]
pub trait ReportSection: Send + Sync + 'static {
    /// Where the paragraph goes: lower first. The journal line uses 10, the trial line 20.
    fn order(&self) -> i32;
    /// The paragraph for the report that goes out at `now_ms`, in `lang` (`en` or `zh`); `None`: nothing to say.
    async fn section(&self, now_ms: i64, lang: &str) -> Option<String>;
}

impl Service for dyn ReportSection {
    const NAME: &'static str = "report-section";
}

/// A trade's random-entry benchmark.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchResult {
    pub account: i64,
    /// The synced trip key (`trips.trip_key`).
    pub key: String,
    /// Mean return before fees of the random entries; `None` when no prices allowed it (see `note`).
    pub control: Option<f64>,
    /// Candle length used, ms.
    pub bar_ms: i64,
    pub note: String,
    pub computed_at: i64,
}

/// Random-entry benchmarks of closed trades (kind `bench`).
#[async_trait]
pub trait TradeBench: Send + Sync + 'static {
    /// Results for these trades (`(account, trip key)`); all stored results when `keys` is empty.
    async fn results(&self, keys: &[(i64, String)]) -> Result<Vec<BenchResult>>;
    /// Asks for these trades to be worked out when their prices exist. Already known ones are ignored.
    async fn want(&self, keys: &[(i64, String)]) -> Result<()>;
}

impl Service for dyn TradeBench {
    const NAME: &'static str = "bench";
}
