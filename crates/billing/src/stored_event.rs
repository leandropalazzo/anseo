//! Story 65.3 — the part of a verified Stripe event that may be stored.
//!
//! [`store_event`] builds a new JSON value from an allow-list. It covers the
//! fields [`parse_verified_event`] reads, and is wider in places: the same six
//! metadata keys are copied for every handled type, and the same fields of every
//! invoice line, also where the parser does not read them.
//!
//! Integers and booleans are copied as such. A string is copied only when it
//! has the shape its field must have: a Stripe id with the field's prefix, a
//! UUID, a currency code, an event type (lowercase words joined by dots), or one
//! of a fixed set of words. Any other string is left out. None of these shapes
//! admits an email address.
//!
//! Leaving a value out can change what the event means. `replayable` is true
//! only when the stored payload parses to the same [`EventData`] as the
//! original, so an event that lost something the parser reads cannot be
//! replayed.

use serde_json::{json, Map, Value};

use crate::webhook_parser::{parse_verified_event, EventData};

/// The storable form of a verified event.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub event_id: String,
    /// The event type, or `unrecognized` when it is not a plausible one.
    pub event_type: String,
    pub payload: Value,
    pub replayable: bool,
}

const PURCHASE_TYPES: &[&str] = &["credit_pack", "subscription"];
const PACK_SKUS: &[&str] = &["boost_750", "growth_2400", "agency_6800"];
const PLANS: &[&str] = &["free", "starter", "pro", "agency", "enterprise"];
const BOOLEAN_WORDS: &[&str] = &["true", "false"];
const PAYMENT_STATUSES: &[&str] = &["paid", "unpaid", "no_payment_required"];
const CHECKOUT_MODES: &[&str] = &["payment", "setup", "subscription"];
const BILLING_REASONS: &[&str] = &[
    "automatic_pending_invoice_item_invoice",
    "manual",
    "quote_accept",
    "subscription",
    "subscription_create",
    "subscription_cycle",
    "subscription_threshold",
    "subscription_update",
    "upcoming",
];
const SUBSCRIPTION_STATUSES: &[&str] = &[
    "active",
    "canceled",
    "incomplete",
    "incomplete_expired",
    "past_due",
    "paused",
    "trialing",
    "unpaid",
];
const PAYMENT_INTENT_STATUSES: &[&str] = &[
    "canceled",
    "processing",
    "requires_action",
    "requires_capture",
    "requires_confirmation",
    "requires_payment_method",
    "succeeded",
];
const INTERVALS: &[&str] = &["day", "month", "week", "year"];
const LINE_TYPES: &[&str] = &["invoiceitem", "subscription"];

/// Reduce a verified event to its storable form. `None` when it has no
/// well-formed Stripe event id.
pub fn store_event(event: &Value) -> Option<StoredEvent> {
    let event_id = stripe_id(event.get("id")?, &["evt"])?.to_string();
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .filter(|t| is_event_type(t))
        .unwrap_or("unrecognized")
        .to_string();

    let mut payload = Map::new();
    payload.insert("id".into(), json!(event_id));
    payload.insert("type".into(), json!(event_type));
    copy_integer(&mut payload, event, "created");

    let object = event.pointer("/data/object").unwrap_or(&Value::Null);
    let stored_object = match event_type.as_str() {
        "checkout.session.completed"
        | "checkout.session.async_payment_succeeded"
        | "checkout.session.async_payment_failed" => Some(checkout_session(object)),
        "invoice.paid" | "invoice.payment_failed" => Some(invoice(object)),
        "payment_intent.succeeded" | "payment_intent.payment_failed" => {
            Some(payment_intent(object))
        }
        "customer.subscription.updated" | "customer.subscription.deleted" => {
            Some(subscription(object))
        }
        _ => None,
    };
    if let Some(stored_object) = stored_object {
        payload.insert("data".into(), json!({ "object": stored_object }));
    }
    let payload = Value::Object(payload);

    let replayable = match (parse_verified_event(event), parse_verified_event(&payload)) {
        (Ok(original), Ok(stored)) => {
            original.data != EventData::Ignored
                && original.data == stored.data
                && original.created_at == stored.created_at
                && original.event_id == stored.event_id
        }
        _ => false,
    };
    Some(StoredEvent {
        event_id,
        event_type,
        payload,
        replayable,
    })
}

// ---------------------------------------------------------------------------
// One function per Stripe object
// ---------------------------------------------------------------------------

fn checkout_session(object: &Value) -> Value {
    let mut out = Map::new();
    copy_id(&mut out, object, "id", &["cs"]);
    copy_word(&mut out, object, "payment_status", PAYMENT_STATUSES);
    copy_word(&mut out, object, "mode", CHECKOUT_MODES);
    copy_id(&mut out, object, "customer", &["cus"]);
    copy_id(&mut out, object, "subscription", &["sub"]);
    copy_id(&mut out, object, "invoice", &["in"]);
    copy_integer(&mut out, object, "amount_total");
    copy_currency(&mut out, object);
    copy_uuid(&mut out, object, "client_reference_id");
    copy_metadata(&mut out, object);
    if let Some(items) = object.pointer("/line_items/data").and_then(Value::as_array) {
        let items: Vec<Value> = items
            .iter()
            .map(|item| {
                let mut line = Map::new();
                copy_price(&mut line, item);
                copy_integer(&mut line, item, "quantity");
                copy_integer(&mut line, item, "amount_total");
                Value::Object(line)
            })
            .collect();
        out.insert("line_items".into(), json!({ "data": items }));
    }
    Value::Object(out)
}

fn invoice(object: &Value) -> Value {
    let mut out = Map::new();
    copy_id(&mut out, object, "id", &["in"]);
    copy_id(&mut out, object, "customer", &["cus"]);
    copy_id(&mut out, object, "subscription", &["sub"]);
    if !out.contains_key("subscription") {
        // Newer API versions moved the subscription below `parent`.
        if let Some(details) = object.pointer("/parent/subscription_details") {
            copy_id(&mut out, details, "subscription", &["sub"]);
        }
    }
    copy_integer(&mut out, object, "amount_paid");
    copy_currency(&mut out, object);
    copy_word(&mut out, object, "billing_reason", BILLING_REASONS);
    copy_integer(&mut out, object, "period_start");
    copy_integer(&mut out, object, "period_end");
    copy_metadata(&mut out, object);
    if let Some(lines) = object.pointer("/lines/data").and_then(Value::as_array) {
        let lines: Vec<Value> = lines
            .iter()
            .map(|item| {
                let mut line = Map::new();
                copy_price(&mut line, item);
                copy_word(&mut line, item, "type", LINE_TYPES);
                // The parser tests whether these two keys are present.
                for (key, prefix) in [("subscription", "sub"), ("subscription_item", "si")] {
                    if item.get(key).is_some_and(Value::is_null) {
                        line.insert(key.into(), Value::Null);
                    }
                    copy_id(&mut line, item, key, &[prefix]);
                }
                if let Some(end) = item.pointer("/period/end").and_then(Value::as_i64) {
                    line.insert("period".into(), json!({ "end": end }));
                }
                Value::Object(line)
            })
            .collect();
        out.insert("lines".into(), json!({ "data": lines }));
    }
    Value::Object(out)
}

fn payment_intent(object: &Value) -> Value {
    let mut out = Map::new();
    copy_id(&mut out, object, "id", &["pi"]);
    copy_word(&mut out, object, "status", PAYMENT_INTENT_STATUSES);
    copy_id(&mut out, object, "customer", &["cus"]);
    copy_currency(&mut out, object);
    copy_integer(&mut out, object, "amount_received");
    copy_integer(&mut out, object, "amount");
    copy_metadata(&mut out, object);
    Value::Object(out)
}

fn subscription(object: &Value) -> Value {
    let mut out = Map::new();
    copy_id(&mut out, object, "id", &["sub"]);
    copy_word(&mut out, object, "status", SUBSCRIPTION_STATUSES);
    copy_id(&mut out, object, "customer", &["cus"]);
    if let Some(cancel) = object.get("cancel_at_period_end").and_then(Value::as_bool) {
        out.insert("cancel_at_period_end".into(), json!(cancel));
    }
    copy_integer(&mut out, object, "current_period_end");
    copy_integer(&mut out, object, "trial_end");
    copy_metadata(&mut out, object);
    if let Some(item) = object.pointer("/items/data/0") {
        let mut first = Map::new();
        copy_price(&mut first, item);
        copy_integer(&mut first, item, "quantity");
        if let Some(interval) = word(item.pointer("/price/recurring/interval"), INTERVALS) {
            if let Some(price) = first.get_mut("price").and_then(Value::as_object_mut) {
                price.insert("recurring".into(), json!({ "interval": interval }));
            }
        }
        out.insert("items".into(), json!({ "data": [first] }));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// One function per allowed value shape
// ---------------------------------------------------------------------------

fn copy_integer(out: &mut Map<String, Value>, from: &Value, key: &str) {
    if let Some(number) = from.get(key).and_then(Value::as_i64) {
        out.insert(key.into(), json!(number));
    }
}

fn copy_currency(out: &mut Map<String, Value>, from: &Value) {
    if let Some(code) = from
        .get("currency")
        .and_then(Value::as_str)
        .filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        out.insert("currency".into(), json!(code));
    }
}

fn copy_uuid(out: &mut Map<String, Value>, from: &Value, key: &str) {
    if let Some(id) = from
        .get(key)
        .and_then(Value::as_str)
        .filter(|id| id.len() == 36 && uuid::Uuid::parse_str(id).is_ok())
    {
        out.insert(key.into(), json!(id));
    }
}

fn copy_word(out: &mut Map<String, Value>, from: &Value, key: &str, allowed: &[&str]) {
    if let Some(word) = word(from.get(key), allowed) {
        out.insert(key.into(), json!(word));
    }
}

fn word<'v>(value: Option<&'v Value>, allowed: &[&str]) -> Option<&'v str> {
    value
        .and_then(Value::as_str)
        .filter(|word| allowed.contains(word))
}

/// Copy an id given as a string or as an expanded object, as a string.
fn copy_id(out: &mut Map<String, Value>, from: &Value, key: &str, prefixes: &[&str]) {
    let Some(value) = from.get(key) else { return };
    let value = value.get("id").unwrap_or(value);
    if let Some(id) = stripe_id(value, prefixes) {
        out.insert(key.into(), json!(id));
    }
}

fn copy_price(out: &mut Map<String, Value>, item: &Value) {
    let Some(price) = item.get("price") else {
        return;
    };
    // Prices created as plans keep their `plan_` id.
    if let Some(id) = stripe_id(price.get("id").unwrap_or(price), &["price", "plan"]) {
        out.insert("price".into(), json!({ "id": id }));
    }
}

fn copy_metadata(out: &mut Map<String, Value>, from: &Value) {
    let Some(metadata) = from.get("metadata") else {
        return;
    };
    let mut kept = Map::new();
    copy_uuid(&mut kept, metadata, "org_id");
    copy_word(&mut kept, metadata, "pack_sku", PACK_SKUS);
    copy_word(&mut kept, metadata, "purchase_type", PURCHASE_TYPES);
    copy_word(&mut kept, metadata, "plan", PLANS);
    copy_word(&mut kept, metadata, "anseo_plan", PLANS);
    copy_word(&mut kept, metadata, "auto_topup", BOOLEAN_WORDS);
    out.insert("metadata".into(), Value::Object(kept));
}

/// `<prefix>_` followed by letters, digits and underscores, at most 255 bytes.
fn stripe_id<'v>(value: &'v Value, prefixes: &[&str]) -> Option<&'v str> {
    let id = value.as_str().filter(|id| id.len() <= 255)?;
    let (prefix, rest) = id.split_once('_')?;
    (prefixes.contains(&prefix)
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(id)
}

/// Dot-separated lowercase words, such as `invoice.paid`, at most 100 bytes.
fn is_event_type(value: &str) -> bool {
    value.len() <= 100
        && value.contains('.')
        && value.split('.').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORG: &str = "7f7c4f0e-52a5-4f0c-9d5e-0b1f6a3c2d11";

    fn event(event_type: &str, object: Value) -> Value {
        json!({
            "id": "evt_1Abc", "object": "event", "type": event_type,
            "created": 1_700_000_000, "livemode": false,
            "request": { "id": "req_1", "idempotency_key": "customer@example.com" },
            "data": { "object": object, "previous_attributes": { "email": "a@example.com" } }
        })
    }

    fn checkout(extra: Value) -> Value {
        let mut object = json!({
            "id": "cs_test_1", "mode": "payment", "payment_status": "paid",
            "customer": { "id": "cus_1", "email": "customer@example.com" },
            "subscription": null, "invoice": "in_1", "amount_total": 4900, "currency": "usd",
            "client_reference_id": ORG,
            "customer_details": { "email": "customer@example.com", "name": "Jo Doe" },
            "metadata": { "org_id": ORG, "purchase_type": "credit_pack", "pack_sku": "boost_750",
                          "auto_topup": "true", "note": "whsec_hidden" },
            "line_items": { "data": [
                { "price": { "id": "price_1", "nickname": "sk_live_hidden" },
                  "quantity": 1, "amount_total": 4900, "description": "4242424242424242" }
            ] }
        });
        object
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        object
    }

    /// The stored form of each supported type parses to the same data.
    #[test]
    fn supported_events_survive_storage_unchanged() {
        let subscription = json!({
            "id": "sub_1", "status": "active", "customer": "cus_1",
            "cancel_at_period_end": true, "current_period_end": 1_702_000_000,
            "trial_end": 1_701_000_000,
            "items": { "data": [
                { "price": { "id": "price_1", "recurring": { "interval": "year" } }, "quantity": 2 },
                { "price": { "id": "price_2" } }
            ] },
            "metadata": { "org_id": ORG, "anseo_plan": "pro" }
        });
        let invoice = json!({
            "id": "in_1", "customer": "cus_1", "amount_paid": 14900, "currency": "usd",
            "billing_reason": "subscription_cycle", "period_start": 1, "period_end": 2,
            "customer_email": "customer@example.com",
            "parent": { "subscription_details": { "subscription": { "id": "sub_1" } } },
            "metadata": { "org_id": ORG },
            "lines": { "data": [
                { "type": "invoiceitem", "price": "price_1", "period": { "end": 7 } },
                { "subscription_item": null, "price": { "id": "price_2" }, "period": { "end": 9 } }
            ] }
        });
        let intent = json!({
            "id": "pi_1", "status": "succeeded", "customer": "cus_1", "currency": "usd",
            "amount": 2500, "amount_received": 2500, "receipt_email": "customer@example.com",
            "metadata": { "org_id": ORG, "pack_sku": "boost_750", "purchase_type": "credit_pack",
                          "auto_topup": "true" }
        });
        for (event_type, object) in [
            ("checkout.session.completed", checkout(json!({}))),
            (
                "checkout.session.async_payment_succeeded",
                checkout(json!({})),
            ),
            ("checkout.session.async_payment_failed", checkout(json!({}))),
            ("invoice.paid", invoice.clone()),
            ("invoice.payment_failed", invoice),
            ("payment_intent.succeeded", intent.clone()),
            ("payment_intent.payment_failed", intent),
            ("customer.subscription.updated", subscription.clone()),
            ("customer.subscription.deleted", subscription),
        ] {
            let original = event(event_type, object);
            let stored = store_event(&original).unwrap();
            assert_eq!(
                parse_verified_event(&stored.payload).unwrap().data,
                parse_verified_event(&original).unwrap().data,
                "{event_type}"
            );
            assert!(stored.replayable, "{event_type}");
            let bytes = stored.payload.to_string();
            for hidden in ["@", "Jo Doe", "whsec_", "sk_live", "4242", "req_1"] {
                assert!(!bytes.contains(hidden), "{event_type} stored {hidden}");
            }
        }
    }

    /// A value of the wrong shape is dropped even in an allowed field. When the
    /// parser reads that field, the event is then not replayable.
    #[test]
    fn misplaced_values_are_dropped_and_block_replay() {
        for hidden in [
            "customer@example.com",
            "sk_live_51HqAbCdEf",
            "whsec_51HqAbCdEf",
            "4242424242424242",
            "t=1700000000,v1=5257a869e7ecebeda32affa62cdca3fa51cad7e77a0e56ff536d0ce8e108d8bd",
        ] {
            for field in [
                "customer",
                "subscription",
                "invoice",
                "payment_status",
                "mode",
                "currency",
                "client_reference_id",
            ] {
                let original = event(
                    "checkout.session.completed",
                    checkout(json!({ field: hidden })),
                );
                let stored = store_event(&original).unwrap();
                assert!(!stored.payload.to_string().contains(hidden), "{field}");
                assert!(!stored.replayable, "{field}");
            }
            for key in ["org_id", "pack_sku", "purchase_type", "plan", "auto_topup"] {
                let original = event(
                    "checkout.session.completed",
                    checkout(json!({ "metadata": { key: hidden, hidden: hidden } })),
                );
                let stored = store_event(&original).unwrap();
                assert!(!stored.payload.to_string().contains(hidden), "{key}");
            }
            let mut original = event("checkout.session.completed", checkout(json!({})));
            original["type"] = json!(hidden);
            let stored = store_event(&original).unwrap();
            assert_eq!(stored.event_type, "unrecognized");
            assert!(!stored.payload.to_string().contains(hidden));
            original["id"] = json!(hidden);
            assert!(store_event(&original).is_none());
        }
    }

    #[test]
    fn unhandled_and_incomplete_events_are_stored_but_not_replayable() {
        let stored = store_event(&event(
            "customer.created",
            json!({ "id": "cus_1", "email": "customer@example.com" }),
        ))
        .unwrap();
        assert_eq!(
            stored.payload,
            json!({ "id": "evt_1Abc", "type": "customer.created", "created": 1_700_000_000 })
        );
        assert!(!stored.replayable);

        let stored = store_event(&event("invoice.paid", json!({ "customer": "cus_1" }))).unwrap();
        assert!(!stored.replayable);
    }
}
