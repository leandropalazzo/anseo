//! Story 61.1 — how often a tracked prompt runs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Cadence {
    #[serde(rename = "daily")]
    Daily,
    #[serde(rename = "2x_week")]
    TwiceWeekly,
    #[serde(rename = "weekly")]
    Weekly,
}

impl Cadence {
    pub const ALL: [Cadence; 3] = [Cadence::Daily, Cadence::TwiceWeekly, Cadence::Weekly];

    /// The wire and database spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Cadence::Daily => "daily",
            Cadence::TwiceWeekly => "2x_week",
            Cadence::Weekly => "weekly",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == value)
    }
}
