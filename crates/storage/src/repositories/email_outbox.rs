//! Story 66.3 — durable events that become transactional email.
//!
//! An emitter records the event in the same tenant-scoped transaction as the
//! change it describes; the worker delivers it later.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Emitted once per created workspace (Story 66.6 contract).
pub const WORKSPACE_PROVISIONED: &str = "workspace.provisioned";
/// Emitted once per failed Stripe invoice event.
pub const INVOICE_PAYMENT_FAILED: &str = "invoice.payment_failed";

/// Record an event. A repeat of `(org, event_name, source_key)` is ignored and
/// returns `false`. `tx` must already be scoped to `org_id`, and `payload`
/// must hold no email address or secret.
pub async fn emit_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    event_name: &str,
    source_key: &str,
    payload: &serde_json::Value,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "INSERT INTO email_outbox (org_id, event_name, source_key, payload) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (org_id, event_name, source_key) DO NOTHING",
    )
    .bind(org_id)
    .bind(event_name)
    .bind(source_key)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Record that `org_id`'s workspace was provisioned for `owner_operator_id`,
/// who receives the welcome email.
pub async fn emit_workspace_provisioned(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    owner_operator_id: Uuid,
) -> Result<bool, sqlx::Error> {
    emit_in_tx(
        tx,
        org_id,
        WORKSPACE_PROVISIONED,
        &org_id.to_string(),
        &serde_json::json!({ "operator_id": owner_operator_id }),
    )
    .await
}
