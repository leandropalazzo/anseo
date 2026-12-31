//! Story 61.1 — UTC run slots for cadence schedules.
//!
//! A cadence schedule runs at fixed wall-clock boundaries: `daily` at 00:00,
//! `2x_week` on Monday and Thursday at 00:00, `weekly` on Monday at 00:00, all
//! UTC. A slot is the boundary itself, so every dispatcher computes the same
//! value and `scheduled_run_slots` can use it as part of its unique key.
//!
//! Missed slots are not replayed (rollforward, not retry): only the latest
//! boundary at or before now can be due.

pub use anseo_core::Cadence;
use anseo_core::ProviderName;
use chrono::{DateTime, Datelike, Days, NaiveTime, Utc, Weekday};
use serde::{Deserialize, Serialize};

/// The `schedules.cron` value matching a cadence, in the calendar recurrence
/// syntax [`crate::parse_recurrence`] reads.
pub fn recurrence_for(cadence: Cadence) -> &'static str {
    match cadence {
        Cadence::Daily => "TZ=UTC daily at 00:00",
        Cadence::TwiceWeekly => "TZ=UTC weekly on mon,thu at 00:00",
        Cadence::Weekly => "TZ=UTC weekly on mon at 00:00",
    }
}

fn runs_on(cadence: Cadence, day: Weekday) -> bool {
    match cadence {
        Cadence::Daily => true,
        Cadence::TwiceWeekly => matches!(day, Weekday::Mon | Weekday::Thu),
        Cadence::Weekly => day == Weekday::Mon,
    }
}

/// The latest slot boundary at or before `now`.
pub fn latest_slot(cadence: Cadence, now: DateTime<Utc>) -> DateTime<Utc> {
    let mut day = now.date_naive();
    // At most six steps: every cadence runs at least once in seven days.
    while !runs_on(cadence, day.weekday()) {
        day = day - Days::new(1);
    }
    day.and_time(NaiveTime::MIN).and_utc()
}

/// The slot due at `now` for work that has existed since `not_before`, if any.
pub fn due_slot(
    cadence: Cadence,
    now: DateTime<Utc>,
    not_before: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    Some(latest_slot(cadence, now)).filter(|slot| *slot >= not_before)
}

/// One engine of a tracked prompt, as stored in `prompts.engines`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EngineSelection {
    pub provider: String,
    pub model: String,
    /// Ask for web search / grounding.
    #[serde(default)]
    pub search: bool,
}

impl EngineSelection {
    /// The `scheduled_run_slots.engine` value.
    pub fn slot_key(&self) -> String {
        let search = if self.search { ":search" } else { "" };
        format!("{}:{}{search}", self.provider, self.model)
    }

    /// The `schedules.providers` entry.
    pub fn schedule_provider(&self) -> String {
        if self.provider == "openrouter" {
            format!("openrouter:{}", self.model)
        } else {
            self.provider.clone()
        }
    }

    /// The engine named by a `schedules.providers` entry, for prompts that do
    /// not carry their own engine list.
    pub fn from_schedule_provider(entry: &str) -> Option<Self> {
        let (provider, model) = match entry.split_once(':') {
            Some(("openrouter", model)) => (ProviderName::Openrouter, model.to_string()),
            _ => {
                let provider = ProviderName::parse(entry)?;
                let model = provider.default_model().to_string();
                (provider, model)
            }
        };
        Some(Self {
            provider: provider.as_wire_str().to_string(),
            model,
            search: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> DateTime<Utc> {
        value.parse().unwrap()
    }

    #[test]
    fn latest_slot_per_cadence() {
        // 2027-01-04 is a Monday, 2027-01-07 a Thursday.
        for (now, daily, twice, weekly) in [
            (
                "2027-01-04T00:00:00Z",
                "2027-01-04",
                "2027-01-04",
                "2027-01-04",
            ),
            (
                "2027-01-03T23:59:59Z",
                "2027-01-03",
                "2026-12-31",
                "2026-12-28",
            ),
            (
                "2027-01-06T12:00:00Z",
                "2027-01-06",
                "2027-01-04",
                "2027-01-04",
            ),
            (
                "2027-01-07T00:00:01Z",
                "2027-01-07",
                "2027-01-07",
                "2027-01-04",
            ),
            (
                "2027-01-10T23:00:00Z",
                "2027-01-10",
                "2027-01-07",
                "2027-01-04",
            ),
        ] {
            for (cadence, day) in Cadence::ALL.into_iter().zip([daily, twice, weekly]) {
                assert_eq!(
                    latest_slot(cadence, at(now)),
                    at(&format!("{day}T00:00:00Z")),
                    "{cadence:?} at {now}"
                );
            }
        }
    }

    #[test]
    fn a_slot_before_the_work_existed_is_not_due() {
        let now = at("2027-01-06T12:00:00Z");
        let monday = at("2027-01-04T00:00:00Z");
        assert_eq!(due_slot(Cadence::Weekly, now, monday), Some(monday));
        assert_eq!(
            due_slot(Cadence::Weekly, now, at("2027-01-04T00:00:01Z")),
            None
        );
    }

    #[test]
    fn recurrences_parse_and_agree_with_the_slots() {
        let now = at("2027-01-05T10:00:00Z");
        for cadence in Cadence::ALL {
            let next = crate::worker::next_tick_for(recurrence_for(cadence), now).unwrap();
            assert_eq!(latest_slot(cadence, next), next, "{cadence:?}");
            assert_eq!(
                latest_slot(cadence, next - chrono::Duration::seconds(1)),
                latest_slot(cadence, now),
                "{cadence:?}"
            );
        }
    }

    #[test]
    fn engine_keys() {
        let engine =
            EngineSelection::from_schedule_provider("openrouter:openai/gpt-6-luna").unwrap();
        assert_eq!(engine.slot_key(), "openrouter:openai/gpt-6-luna");
        assert_eq!(engine.schedule_provider(), "openrouter:openai/gpt-6-luna");
        let search = EngineSelection {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            search: true,
        };
        assert_eq!(search.slot_key(), "openai:gpt-4o:search");
        assert_eq!(search.schedule_provider(), "openai");
        assert_eq!(EngineSelection::from_schedule_provider("nope"), None);
    }
}
