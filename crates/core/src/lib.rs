//! Domain types, round trips, history rule checks and statistics. Pure: no I/O.

pub mod bench;
pub mod history;
pub mod live;
pub mod query;
pub mod report;
pub mod settings;
pub mod stats;
pub mod trial;
pub mod trips;

pub use settings::{RuleSettings, RuleSwitches};
pub use trips::{
    build_trips, fill_facts, Dir, Fill, FillFacts, Income, IncomeKind, PosSide, Side, Trip,
};
