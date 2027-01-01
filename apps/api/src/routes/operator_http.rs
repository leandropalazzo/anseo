//! Story 65.3 — request and response rules shared by the operator credit and
//! Stripe event routes.
//!
//! Every refusal built here is `{"error": <code>, "message": <text>}` and
//! carries no database or Stripe error text. The gates in front of these routes
//! and axum's path extractor can refuse a request earlier, in their own form.

use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::middleware::auth::{AuthenticatedOperator, OPERATOR_ACTOR_HEADER};

pub(crate) type ApiError = (StatusCode, Json<Value>);

pub(crate) const DEFAULT_LIMIT: i64 = 50;
pub(crate) const MAX_LIMIT: i64 = 200;
const MAX_ACTOR_BYTES: usize = 200;

pub(crate) fn refuse(status: StatusCode, code: &str, message: impl Into<String>) -> ApiError {
    (
        status,
        Json(json!({ "error": code, "message": message.into() })),
    )
}

pub(crate) fn bad_request(code: &str, message: impl Into<String>) -> ApiError {
    refuse(StatusCode::BAD_REQUEST, code, message)
}

/// A 500 whose cause goes only to the server log.
pub(crate) fn storage_error(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(event = "operator_route.storage_error", error = %error);
    refuse(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "the request could not be completed",
    )
}

/// The person behind the operator key. The operator credit and Stripe event
/// routes all call this, also those that record nothing, so a request without an
/// actor is refused.
pub(crate) fn require_actor(operator: &AuthenticatedOperator) -> Result<&str, ApiError> {
    let actor = operator.actor.as_deref().ok_or_else(|| {
        refuse(
            StatusCode::UNAUTHORIZED,
            "operator_actor_required",
            format!("the {OPERATOR_ACTOR_HEADER} header is required"),
        )
    })?;
    if actor.len() > MAX_ACTOR_BYTES {
        return Err(bad_request(
            "invalid_operator_actor",
            format!("{OPERATOR_ACTOR_HEADER} must be at most {MAX_ACTOR_BYTES} bytes"),
        ));
    }
    Ok(actor)
}

pub(crate) fn parse_org_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| bad_request("invalid_org_id", "org_id must be a UUID"))
}

/// Query parameters of a list route. An unknown or repeated parameter is a 400,
/// so a misspelled filter never widens a result. An empty value is "not set".
pub(crate) struct ListQuery(Vec<(String, String)>);

impl ListQuery {
    pub(crate) fn new(pairs: Vec<(String, String)>, allowed: &[&str]) -> Result<Self, ApiError> {
        for (i, (name, _)) in pairs.iter().enumerate() {
            if !allowed.contains(&name.as_str()) || pairs[..i].iter().any(|(n, _)| n == name) {
                return Err(bad_request(
                    "invalid_parameter",
                    format!("accepted once each: {}", allowed.join(", ")),
                ));
            }
        }
        Ok(Self(pairs))
    }

    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.trim())
            .filter(|value| !value.is_empty())
    }

    /// A filter on free text, which PostgreSQL cannot match if it holds NUL.
    pub(crate) fn filter_text(&self, name: &str) -> Result<Option<String>, ApiError> {
        match self.text(name) {
            Some(value) if value.contains('\0') || value.len() > 200 => Err(bad_request(
                "invalid_parameter",
                format!("{name} must be at most 200 bytes of text"),
            )),
            value => Ok(value.map(str::to_string)),
        }
    }

    pub(crate) fn limit(&self) -> Result<i64, ApiError> {
        match self.text("limit") {
            None => Ok(DEFAULT_LIMIT),
            Some(raw) => raw
                .parse()
                .ok()
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| {
                    bad_request(
                        "invalid_limit",
                        format!("limit must be a whole number from 1 to {MAX_LIMIT}"),
                    )
                }),
        }
    }

    /// `from` (inclusive) and `to` (exclusive).
    #[allow(clippy::type_complexity)]
    pub(crate) fn range(&self) -> Result<(Option<DateTime<Utc>>, Option<DateTime<Utc>>), ApiError> {
        let time = |name: &str| {
            self.text(name)
                .map(|raw| {
                    DateTime::parse_from_rfc3339(raw)
                        .map(|t| t.with_timezone(&Utc))
                        .map_err(|_| {
                            bad_request(
                                "invalid_range",
                                format!("{name} must be an RFC 3339 timestamp"),
                            )
                        })
                })
                .transpose()
        };
        let (from, to) = (time("from")?, time("to")?);
        if matches!((from, to), (Some(from), Some(to)) if from >= to) {
            return Err(bad_request("invalid_range", "from must be before to"));
        }
        Ok((from, to))
    }

    /// The position named by `cursor`: a timestamp and the key of its row.
    pub(crate) fn cursor(&self) -> Result<Option<(DateTime<Utc>, String)>, ApiError> {
        let Some(raw) = self.text("cursor") else {
            return Ok(None);
        };
        decode_cursor(raw).map(Some).ok_or_else(invalid_cursor)
    }

    /// [`Self::cursor`] for rows keyed by a UUID.
    pub(crate) fn uuid_cursor(&self) -> Result<Option<(DateTime<Utc>, Uuid)>, ApiError> {
        self.cursor()?
            .map(|(at, key)| {
                Uuid::parse_str(&key)
                    .map(|id| (at, id))
                    .map_err(|_| invalid_cursor())
            })
            .transpose()
    }
}

fn invalid_cursor() -> ApiError {
    bad_request(
        "invalid_cursor",
        "cursor must be a next_cursor value from this route",
    )
}

pub(crate) fn encode_cursor(at: DateTime<Utc>, key: &str) -> String {
    URL_SAFE_NO_PAD.encode(format!("{}|{key}", at.timestamp_micros()))
}

fn decode_cursor(raw: &str) -> Option<(DateTime<Utc>, String)> {
    let text = String::from_utf8(URL_SAFE_NO_PAD.decode(raw).ok()?).ok()?;
    let (micros, key) = text.split_once('|')?;
    if key.is_empty() || key.contains('\0') {
        return None;
    }
    let at = DateTime::from_timestamp_micros(micros.parse().ok()?)?;
    // PostgreSQL cannot represent every timestamp chrono can.
    (1970..=9999)
        .contains(&chrono::Datelike::year(&at))
        .then(|| (at, key.to_string()))
}

/// Cut a page fetched with one extra row and return the cursor after it.
pub(crate) fn page<T>(
    mut rows: Vec<T>,
    limit: i64,
    position: impl Fn(&T) -> (DateTime<Utc>, String),
) -> (Vec<T>, Option<String>) {
    let limit = limit as usize;
    if rows.len() <= limit {
        return (rows, None);
    }
    rows.truncate(limit);
    let next = rows.last().map(|row| {
        let (at, key) = position(row);
        encode_cursor(at, &key)
    });
    (rows, next)
}

/// A JSON object body with only the `allowed` fields.
pub(crate) fn object_body(
    body: Result<Json<Value>, JsonRejection>,
    allowed: &[&str],
) -> Result<Map<String, Value>, ApiError> {
    let invalid = |status| {
        refuse(
            status,
            "invalid_body",
            format!(
                "the body must be a JSON object with only: {}",
                allowed.join(", ")
            ),
        )
    };
    let Json(body) = body.map_err(|rejection| invalid(rejection.status()))?;
    match body {
        Value::Object(map) if map.keys().all(|k| allowed.contains(&k.as_str())) => Ok(map),
        _ => Err(invalid(StatusCode::BAD_REQUEST)),
    }
}

/// A required text field, trimmed. Missing, not text, blank, longer than
/// `max_bytes` or holding NUL is a 400 with `code`.
pub(crate) fn required_text<'b>(
    body: &'b Map<String, Value>,
    field: &str,
    code: &str,
    max_bytes: usize,
) -> Result<&'b str, ApiError> {
    body.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.len() <= max_bytes && !text.contains('\0'))
        .ok_or_else(|| {
            bad_request(
                code,
                format!("{field} is required: 1 to {max_bytes} bytes of text"),
            )
        })
}

/// RFC 3339 in UTC with microseconds, the precision PostgreSQL stores.
pub(crate) fn timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// Quarter-credits as an exact decimal string of credits with two decimals:
/// 1 credit is 4 qcr, so `-1` is `"-0.25"`.
pub(crate) fn credits(qcr: i32) -> String {
    let quarters = qcr.unsigned_abs();
    let sign = if qcr < 0 { "-" } else { "" };
    format!("{sign}{}.{:02}", quarters / 4, quarters % 4 * 25)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_are_exact_quarters() {
        for (qcr, expected) in [
            (0, "0.00"),
            (1, "0.25"),
            (-1, "-0.25"),
            (6, "1.50"),
            (-7, "-1.75"),
            (16_800, "4200.00"),
            (i32::MAX, "536870911.75"),
            (i32::MIN, "-536870912.00"),
        ] {
            assert_eq!(credits(qcr), expected);
        }
    }

    #[test]
    fn cursors_round_trip_and_reject_anything_else() {
        let at = DateTime::from_timestamp_micros(1_700_000_000_123_456).unwrap();
        let cursor = encode_cursor(at, "evt_1");
        assert_eq!(decode_cursor(&cursor), Some((at, "evt_1".to_string())));
        for raw in ["", "x", "e30", "!!!!"] {
            assert_eq!(decode_cursor(raw), None, "{raw}");
        }
        for text in [
            "1|",
            "|k",
            "no",
            "9223372036854775807|k",
            "-99999999999999999|k",
        ] {
            assert_eq!(decode_cursor(&URL_SAFE_NO_PAD.encode(text)), None, "{text}");
        }
    }
}
