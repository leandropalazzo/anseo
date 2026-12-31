//! Story 66.3 AC6/AC7 — credit, dunning and welcome email delivery, on a pool
//! of ONE connection acting as a NOSUPERUSER NOBYPASSRLS role.

use std::time::Duration;

use anseo_comms::resend::ResendTransport;
use anseo_comms::transactional::{FooterConfig, Mailer};
use anseo_storage::repositories::email_outbox::{
    emit_in_tx, emit_workspace_provisioned, INVOICE_PAYMENT_FAILED,
};
use anseo_storage::Storage;
use anseo_worker::notifications::{
    deliver_credit_thresholds, deliver_outbox, reconcile_memberships,
};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const APP_ROLE: &str = "rls_email_worker_app";

async fn restricted_storage(admin: &PgPool) -> Storage {
    admin
        .execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$"
            )
            .as_str(),
        )
        .await
        .expect("create role");
    admin
        .execute(
            format!(
                "GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
            )
            .as_str(),
        )
        .await
        .expect("grant");
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("restricted pool");
    Storage::from_pool(pool)
}

fn mailer(server: &MockServer) -> Mailer {
    let transport = ResendTransport::new(
        "re_test_key",
        "sender@mail.example.test",
        "support@mail.example.test",
        server.uri(),
    )
    .unwrap()
    .with_base_backoff(Duration::from_millis(1));
    Mailer::new(
        Box::new(transport),
        "sender@mail.example.test",
        FooterConfig::new("Example Entity Ltd", "1 Example Street"),
        Some("https://app.example.test".into()),
    )
}

async fn accepting_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/emails"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "m1" })))
        .mount(&server)
        .await;
    server
}

/// `(recipient, subject)` of every request, sorted.
async fn mail(server: &MockServer) -> Vec<(String, String)> {
    let mut sent: Vec<(String, String)> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let body: Value = r.body_json().unwrap();
            (
                body["to"][0].as_str().unwrap().to_string(),
                body["subject"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    sent.sort();
    sent
}

fn addresses(sent: &[(String, String)]) -> Vec<&str> {
    sent.iter().map(|(to, _)| to.as_str()).collect()
}

/// An organization with one member of each of owner, billing, admin and viewer.
async fn org_with_members(admin: &PgPool) -> (Uuid, Uuid) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('acme', 'Acme') RETURNING id",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    let mut owner = Uuid::nil();
    for role in ["owner", "billing", "admin", "viewer"] {
        let operator: Uuid = sqlx::query_scalar(
            "INSERT INTO operators (login, email) VALUES ($1, $1 || '@acme.test') RETURNING id",
        )
        .bind(role)
        .fetch_one(admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, $3::org_role)",
        )
        .bind(operator)
        .bind(org)
        .bind(role)
        .execute(admin)
        .await
        .unwrap();
        if role == "owner" {
            owner = operator;
        }
    }
    (org, owner)
}

async fn balance(admin: &PgPool, org: Uuid, monthly_qcr: i32) {
    sqlx::query(
        "INSERT INTO org_credit_balances \
             (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, $2, 0, now(), now()) \
         ON CONFLICT (org_id) DO UPDATE SET monthly_remaining_qcr = $2",
    )
    .bind(org)
    .bind(monthly_qcr)
    .execute(admin)
    .await
    .unwrap();
}

async fn signal(admin: &PgPool, org: Uuid, pct: i32) {
    sqlx::query(
        "INSERT INTO credit_threshold_signals (org_id, credit_period, threshold_pct) \
         SELECT $1, to_char(monthly_reset_at AT TIME ZONE 'UTC', 'YYYY-MM'), $2 \
         FROM org_credit_balances WHERE org_id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(org)
    .bind(pct)
    .execute(admin)
    .await
    .unwrap();
}

async fn count(admin: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(admin).await.unwrap()
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credit_thresholds_mail_owner_and_billing_once(admin: PgPool) {
    let (org, _) = org_with_members(&admin).await;
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, monthly_allowance_qcr, synced_at) \
         VALUES ($1, 'pro', 1, 800, now())",
    )
    .bind(org)
    .execute(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let unsent = "SELECT count(*) FROM credit_threshold_signals WHERE notified_at IS NULL";

    // Nothing is used up yet in the live balance, so 80% waits.
    balance(&admin, org, 1_000_000).await;
    signal(&admin, org, 80).await;
    let server = accepting_server().await;
    let mail_80 = mailer(&server);
    assert_eq!(
        deliver_credit_thresholds(&storage, &mail_80).await.unwrap(),
        0
    );
    assert!(mail(&server).await.is_empty());

    balance(&admin, org, 1).await;
    sqlx::query("UPDATE credit_threshold_signals SET notify_next_attempt_at = NULL")
        .execute(&admin)
        .await
        .unwrap();
    assert_eq!(
        deliver_credit_thresholds(&storage, &mail_80).await.unwrap(),
        1
    );
    let sent = mail(&server).await;
    assert_eq!(addresses(&sent), ["billing@acme.test", "owner@acme.test"]);

    // Recording the threshold again, or re-opening the row, sends nothing more.
    signal(&admin, org, 80).await;
    sqlx::query("UPDATE credit_threshold_signals SET notified_at = NULL")
        .execute(&admin)
        .await
        .unwrap();
    deliver_credit_thresholds(&storage, &mail_80).await.unwrap();
    assert_eq!(mail(&server).await.len(), 2);

    // 100% is its own pair of emails.
    balance(&admin, org, 0).await;
    signal(&admin, org, 100).await;
    deliver_credit_thresholds(&storage, &mail_80).await.unwrap();
    deliver_credit_thresholds(&storage, &mail_80).await.unwrap();
    assert_eq!(mail(&server).await.len(), 4);
    assert_eq!(count(&admin, unsent).await, 0);
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM comms_send_log WHERE outcome = 'sent'"
        )
        .await,
        4
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_failed_send_backs_off_and_is_retried(admin: PgPool) {
    let (org, _) = org_with_members(&admin).await;
    balance(&admin, org, 0).await;
    signal(&admin, org, 100).await;
    let storage = restricted_storage(&admin).await;

    let rejecting = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(422))
        .mount(&rejecting)
        .await;
    assert_eq!(
        deliver_credit_thresholds(&storage, &mailer(&rejecting))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM credit_threshold_signals \
             WHERE notified_at IS NULL AND notify_attempts = 1 AND notify_next_attempt_at > now()"
        )
        .await,
        1
    );

    sqlx::query("UPDATE credit_threshold_signals SET notify_next_attempt_at = NULL")
        .execute(&admin)
        .await
        .unwrap();
    let server = accepting_server().await;
    assert_eq!(
        deliver_credit_thresholds(&storage, &mailer(&server))
            .await
            .unwrap(),
        1
    );
    assert_eq!(mail(&server).await.len(), 2);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn welcome_goes_to_the_owner_once_and_dunning_to_owner_and_billing(admin: PgPool) {
    let (org, owner) = org_with_members(&admin).await;
    let storage = restricted_storage(&admin).await;
    let server = accepting_server().await;
    let mailer = mailer(&server);

    let provision = || async {
        let mut tx = storage.begin_in_org(org).await.unwrap();
        let new = emit_workspace_provisioned(&mut tx, org, owner)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        new
    };
    assert!(provision().await);
    assert_eq!(deliver_outbox(&storage, &mailer).await.unwrap(), 1);
    assert!(!provision().await);
    assert_eq!(deliver_outbox(&storage, &mailer).await.unwrap(), 0);
    assert_eq!(addresses(&mail(&server).await), ["owner@acme.test"]);

    server.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "m2" })))
        .mount(&server)
        .await;
    let payload = json!({ "amount_due": 14_900, "currency": "usd", "attempt_count": 1 });
    for expected in [true, false] {
        let mut tx = storage.begin_in_org(org).await.unwrap();
        let new = emit_in_tx(&mut tx, org, INVOICE_PAYMENT_FAILED, "evt_1", &payload)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(new, expected);
        deliver_outbox(&storage, &mailer).await.unwrap();
    }
    assert_eq!(
        addresses(&mail(&server).await),
        ["billing@acme.test", "owner@acme.test"]
    );
    let body: Value = server.received_requests().await.unwrap()[0]
        .body_json()
        .unwrap();
    assert!(body["text"].as_str().unwrap().contains("149.00"));
}

/// Story 66.3 AC7 — the welcome email consumes the workspace.provisioned event
/// that Story 66.6 records in workspace_provisioning_events, once.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn welcome_consumes_the_provisioning_event_once(admin: PgPool) {
    // The table is the one the Story 66.6 migration creates.
    let (org, owner) = org_with_members(&admin).await;
    sqlx::query(
        "INSERT INTO workspace_provisioning_events (org_id, operator_id, workos_user_id, event_type) \
         VALUES ($1, $2, 'user_66_6', 'workspace.provisioned')",
    )
    .bind(org)
    .bind(owner)
    .execute(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let server = accepting_server().await;
    let mailer = mailer(&server);

    deliver_outbox(&storage, &mailer).await.unwrap();
    assert_eq!(addresses(&mail(&server).await), ["owner@acme.test"]);
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM workspace_provisioning_events WHERE consumed_at IS NOT NULL"
        )
        .await,
        1
    );

    deliver_outbox(&storage, &mailer).await.unwrap();
    assert_eq!(mail(&server).await.len(), 1);
}

/// Story 66.3 AC6 — a 100% signal is not an "exhausted" email while the
/// organization still has monthly credits.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn exhausted_email_waits_until_no_credits_are_left(admin: PgPool) {
    let (org, _) = org_with_members(&admin).await;
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, monthly_allowance_qcr, synced_at)          VALUES ($1, 'pro', 1, 800, now())",
    )
    .bind(org)
    .execute(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let server = accepting_server().await;
    let mailer = mailer(&server);

    // The signal exists, but 40 credits are still available.
    balance(&admin, org, 160).await;
    signal(&admin, org, 100).await;
    deliver_credit_thresholds(&storage, &mailer).await.unwrap();
    assert!(mail(&server).await.is_empty());
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM credit_threshold_signals WHERE notified_at IS NULL"
        )
        .await,
        1
    );

    balance(&admin, org, 0).await;
    sqlx::query("UPDATE credit_threshold_signals SET notify_next_attempt_at = NULL")
        .execute(&admin)
        .await
        .unwrap();
    assert_eq!(
        deliver_credit_thresholds(&storage, &mailer).await.unwrap(),
        1
    );
    assert_eq!(
        addresses(&mail(&server).await),
        ["billing@acme.test", "owner@acme.test"]
    );
}

/// Story 66.3 AC5 — a membership stored before its user was mapped is applied
/// once the operator exists, and a later removal is applied too.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn memberships_stored_before_mapping_are_applied_later(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id)          VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    // The membership event arrived before the operator row existed.
    sqlx::query(
        "INSERT INTO workos_memberships              (membership_id, workos_user_id, workos_org_id, role_slug, active, deleted, last_event_at)          VALUES ('om_1', 'user_1', 'org_01', 'viewer', TRUE, FALSE, now())",
    )
    .execute(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);

    let operator: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id)          VALUES ('ada', 'ada@acme.test', 'user_1') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    let role = |operator: Uuid| {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT role::text FROM operator_org_roles WHERE operator_id = $1 AND org_id IS NOT NULL",
            )
            .bind(operator)
            .fetch_optional(&admin)
            .await
            .unwrap()
        }
    };
    assert_eq!(role(operator).await.as_deref(), Some("viewer"));
    // Applied once: nothing changes on the next sweep.
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
    assert_eq!(role(operator).await.as_deref(), Some("viewer"));

    // A newer deletion arrived after the membership was applied. The webhook
    // records received_at on delivery; here the operator stays mapped, so the
    // sweep must notice the newer state and remove the role.
    sqlx::query(
        "UPDATE workos_memberships SET deleted = TRUE, active = FALSE, received_at = now() + interval '1 second'",
    )
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    assert_eq!(role(operator).await, None);
    let _ = org;
}

/// Story 66.6 AC5a — a stored membership whose role is not an Anseo role
/// creates no role and leaves an existing one alone; removal still applies.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_stored_membership_with_an_unknown_role_changes_nothing(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let operator: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id) \
         VALUES ('ada', 'ada@acme.test', 'user_1') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workos_memberships \
             (membership_id, workos_user_id, workos_org_id, role_slug, active, deleted, last_event_at) \
         VALUES ('om_1', 'user_1', 'org_01', 'superadmin', TRUE, FALSE, now())",
    )
    .execute(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let role = || {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT role::text FROM operator_org_roles WHERE operator_id = $1",
            )
            .bind(operator)
            .fetch_optional(&admin)
            .await
            .unwrap()
        }
    };
    let newer = |change: &'static str| {
        let admin = admin.clone();
        async move {
            sqlx::query(&format!(
                "UPDATE workos_memberships SET {change}, last_event_at = now(), \
                     received_at = now() + interval '1 second'"
            ))
            .execute(&admin)
            .await
            .unwrap();
        }
    };

    // No role yet: none is created, and the sweep does not come back to it.
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
    assert_eq!(role().await, None);
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM workos_memberships WHERE applied_at IS NULL"
        )
        .await,
        0
    );

    // A known role applies, and a later unknown one leaves it in place.
    newer("role_slug = 'operator'").await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    assert_eq!(role().await.as_deref(), Some("operator"));
    newer("role_slug = 'superadmin'").await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
    assert_eq!(role().await.as_deref(), Some("operator"));
    newer("role_slug = NULL").await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
    assert_eq!(role().await.as_deref(), Some("operator"));

    // Suspended in WorkOS: the role is removed.
    newer("active = FALSE").await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    assert_eq!(role().await, None);
    let _ = org;
}

/// Story 66.6 AC5a — a membership stored for a WorkOS user who was deleted (a
/// tombstone exists) is never applied: it creates no role and changes none.
/// Its removal is still applied.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_stored_membership_of_a_deleted_user_is_never_applied(admin: PgPool) {
    sqlx::query(
        "INSERT INTO organizations (slug, name, workos_org_id) VALUES \
             ('acme', 'Acme', 'org_01'), ('other', 'Other', 'org_02')",
    )
    .execute(&admin)
    .await
    .unwrap();
    // The membership events arrived before the operator was mapped; the user
    // was deleted in WorkOS before the sweep ran.
    sqlx::query(
        "INSERT INTO workos_memberships \
             (membership_id, workos_user_id, workos_org_id, role_slug, active, deleted, last_event_at) \
         VALUES ('om_1', 'user_1', 'org_01', 'admin', TRUE, FALSE, now()), \
                ('om_2', 'user_1', 'org_02', 'owner', TRUE, FALSE, now()), \
                ('om_3', 'user_2', 'org_01', 'viewer', TRUE, FALSE, now())",
    )
    .execute(&admin)
    .await
    .unwrap();
    let operator: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id, deactivated_at) \
         VALUES ('ada', 'ada@acme.test', 'user_1', now()) RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO operators (login, email, workos_user_id) \
         VALUES ('bob', 'bob@acme.test', 'user_2')",
    )
    .execute(&admin)
    .await
    .unwrap();
    // The deleted user already held a role in one of the organizations.
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) \
         SELECT $1, id, 'viewer' FROM organizations WHERE slug = 'acme'",
    )
    .bind(operator)
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workos_deleted_users (workos_user_id) VALUES ('user_1')")
        .execute(&admin)
        .await
        .unwrap();
    let storage = restricted_storage(&admin).await;
    let roles = || {
        let admin = admin.clone();
        async move {
            sqlx::query_as::<_, (String, String)>(
                "SELECT g.slug, r.role::text FROM operator_org_roles r \
                 JOIN organizations g ON g.id = r.org_id WHERE r.operator_id = $1 ORDER BY 1",
            )
            .bind(operator)
            .fetch_all(&admin)
            .await
            .unwrap()
        }
    };

    // Only the other user's membership is applied.
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    assert_eq!(
        roles().await,
        vec![("acme".to_string(), "viewer".to_string())]
    );
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM operator_org_roles r JOIN operators o ON o.id = r.operator_id \
             WHERE o.workos_user_id = 'user_2' AND r.role = 'viewer'"
        )
        .await,
        1
    );
    // The sweep does not come back to the deleted user's memberships.
    assert_eq!(
        count(
            &admin,
            "SELECT count(*) FROM workos_memberships WHERE applied_at IS NULL"
        )
        .await,
        0
    );
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
    assert_eq!(
        roles().await,
        vec![("acme".to_string(), "viewer".to_string())]
    );

    // A newer event still grants nothing; a removal takes the role away.
    sqlx::query(
        "UPDATE workos_memberships SET role_slug = 'owner', last_event_at = now(), \
             received_at = now() + interval '1 second' WHERE membership_id = 'om_1'",
    )
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
    assert_eq!(
        roles().await,
        vec![("acme".to_string(), "viewer".to_string())]
    );
    sqlx::query(
        "UPDATE workos_memberships SET deleted = TRUE, active = FALSE, \
             received_at = now() + interval '2 seconds' WHERE membership_id = 'om_1'",
    )
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    assert_eq!(roles().await, vec![]);
}
