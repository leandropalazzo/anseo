//! Story 66.3 AC6/AC7 — credit, dunning and welcome email delivery, on a pool
//! of ONE connection acting as a NOSUPERUSER NOBYPASSRLS role.

use std::time::Duration;

use anseo_comms::resend::ResendTransport;
use anseo_comms::transactional::{FooterConfig, Mailer};
use anseo_storage::repositories::email_outbox::{
    emit_in_tx, emit_workspace_provisioned, INVOICE_PAYMENT_FAILED,
};
use anseo_storage::repositories::workos_memberships::{
    receive_event, record_event, MembershipEvent,
};
use anseo_storage::repositories::workspace_provisioning::{
    NewWorkspace, ProvisionOutcome, WorkosPerson, SEEN_AT_SAFETY_MARGIN_SECS,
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

// ---------------------------------------------------------------------------
// Delivery order (AC5): the worker applies stored memberships by the same rule
// as the webhook, so the result is a function of the events received.
// ---------------------------------------------------------------------------

/// One stored membership event: the membership, the role slug, active,
/// deleted, and the event time in seconds after the scenario starts.
type Step = (&'static str, &'static str, bool, bool, i64);

const CUSTOM_ROLE: &str = "contractor";

/// Every order of `0..n`.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn extend(prefix: &mut Vec<usize>, n: usize, all: &mut Vec<Vec<usize>>) {
        if prefix.len() == n {
            all.push(prefix.clone());
            return;
        }
        for next in 0..n {
            if !prefix.contains(&next) {
                prefix.push(next);
                extend(prefix, n, all);
                prefix.pop();
            }
        }
    }
    let mut all = Vec::new();
    extend(&mut Vec::new(), n, &mut all);
    all
}

/// Store one event the way the webhook does for a member it cannot map yet.
async fn store(admin: &PgPool, run: &str, step: &Step, start: chrono::DateTime<chrono::Utc>) {
    let (membership, role, active, deleted, at) = *step;
    let mut tx = admin.begin().await.unwrap();
    record_event(
        &mut tx,
        &MembershipEvent {
            membership_id: &format!("{run}_{membership}"),
            workos_user_id: &format!("user_{run}"),
            workos_org_id: "org_01",
            role_slug: Some(role),
            active,
            deleted,
            at: start + chrono::Duration::seconds(at),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// The operator for `run`, holding one brand grant and, when given, a role
/// that no stored event accounts for.
async fn map_operator(admin: &PgPool, org: Uuid, run: &str, held: Option<&str>) -> Uuid {
    let operator: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, email, workos_user_id) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(run)
    .bind(format!("{run}@acme.test"))
    .bind(format!("user_{run}"))
    .fetch_one(admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(operator)
        .bind(Uuid::new_v4())
        .bind(org)
        .execute(admin)
        .await
        .unwrap();
    if let Some(held) = held {
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, $3::org_role)",
        )
        .bind(operator)
        .bind(org)
        .bind(held)
        .execute(admin)
        .await
        .unwrap();
    }
    operator
}

/// `(role, number of brand grants)`.
async fn access(admin: &PgPool, operator: Uuid) -> (Option<String>, i64) {
    let role =
        sqlx::query_scalar("SELECT role::text FROM operator_org_roles WHERE operator_id = $1")
            .bind(operator)
            .fetch_optional(admin)
            .await
            .unwrap();
    let grants = sqlx::query_scalar("SELECT count(*) FROM brand_grants WHERE operator_id = $1")
        .bind(operator)
        .fetch_one(admin)
        .await
        .unwrap();
    (role, grants)
}

/// Store `steps` in every order, each order for a member of its own, and
/// require the same final role and brand grants from the sweep. Twice: with
/// the operator mapped only after every event is stored (one sweep), and with
/// the operator mapped from the start and a sweep after every event.
async fn assert_every_order(
    admin: &PgPool,
    storage: &Storage,
    org: Uuid,
    name: &str,
    held: Option<&str>,
    steps: &[Step],
    expected: (Option<&str>, i64),
) {
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let expected = (expected.0.map(str::to_string), expected.1);
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let late = format!("{name}late{n}");
        for &i in &order {
            store(admin, &late, &steps[i], start).await;
        }
        let operator = map_operator(admin, org, &late, held).await;
        reconcile_memberships(storage).await.unwrap();
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: stored in order {order:?}, then mapped"
        );

        let mapped = format!("{name}each{n}");
        let operator = map_operator(admin, org, &mapped, held).await;
        for &i in &order {
            store(admin, &mapped, &steps[i], start).await;
            reconcile_memberships(storage).await.unwrap();
        }
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: swept after each event, in order {order:?}"
        );
        // Nothing is left to apply, and another sweep changes nothing.
        assert_eq!(reconcile_memberships(storage).await.unwrap(), 0);
        assert_eq!(access(admin, operator).await, expected);
    }
}

/// Audit round 6, D1, through the worker — a removal, a suspension or a
/// downgrade counts in whatever order it was stored relative to an unknown
/// role slug, and an unknown slug alone changes nothing.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn stored_memberships_give_the_same_role_in_every_order(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let owner: Step = ("om_1", "owner", true, false, 10);

    // Scenario A: removed, then added again with a custom role.
    let removed: [Step; 2] = [
        ("om_1", "owner", false, true, 20),
        ("om_2", CUSTOM_ROLE, true, false, 30),
    ];
    assert_every_order(
        &admin,
        &storage,
        org,
        "held",
        Some("owner"),
        &removed,
        (None, 0),
    )
    .await;
    let all = [owner, removed[0], removed[1]];
    assert_every_order(&admin, &storage, org, "full", None, &all, (None, 0)).await;

    // Scenario B: suspended, then active again with a custom role. A
    // suspension keeps the brand grants.
    let suspended: [Step; 3] = [
        owner,
        ("om_1", "owner", false, false, 20),
        ("om_1", CUSTOM_ROLE, true, false, 30),
    ];
    assert_every_order(&admin, &storage, org, "susp", None, &suspended, (None, 1)).await;

    // A downgrade to a known role, then a custom role.
    let downgraded: [Step; 3] = [
        owner,
        ("om_1", "viewer", true, false, 20),
        ("om_1", CUSTOM_ROLE, true, false, 30),
    ];
    assert_every_order(
        &admin,
        &storage,
        org,
        "down",
        None,
        &downgraded,
        (Some("viewer"), 1),
    )
    .await;

    // Nothing but a custom role: a role held before stays, and none is made.
    let unknown: [Step; 2] = [
        ("om_1", CUSTOM_ROLE, true, false, 10),
        ("om_1", "another_custom_role", true, false, 20),
    ];
    assert_every_order(
        &admin,
        &storage,
        org,
        "kept",
        Some("owner"),
        &unknown,
        (Some("owner"), 1),
    )
    .await;
    assert_every_order(&admin, &storage, org, "none", None, &unknown, (None, 1)).await;
}

/// Two memberships and five events, in all 120 orders: one final state.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn every_order_of_one_set_of_stored_events_gives_one_role(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let steps: [Step; 5] = [
        ("om_1", "owner", true, false, 10),
        ("om_1", CUSTOM_ROLE, true, false, 20),
        ("om_1", "owner", false, false, 30),
        ("om_2", "admin", true, false, 40),
        ("om_2", CUSTOM_ROLE, true, false, 50),
    ];
    assert_every_order(
        &admin,
        &storage,
        org,
        "set",
        None,
        &steps,
        (Some("admin"), 1),
    )
    .await;
}

/// A stored membership: the membership (without the run prefix), role slug,
/// active, deleted, and the event time in seconds after the scenario starts.
type StoredRow = (String, Option<String>, bool, bool, i64);

async fn stored_rows(
    admin: &PgPool,
    run: &str,
    start: chrono::DateTime<chrono::Utc>,
) -> Vec<StoredRow> {
    let rows: Vec<StoredRow> = sqlx::query_as(
        "SELECT membership_id, role_slug, active, deleted, \
                round(extract(epoch FROM last_event_at - $2))::bigint \
         FROM workos_memberships WHERE workos_user_id = $1 ORDER BY membership_id",
    )
    .bind(format!("user_{run}"))
    .bind(start)
    .fetch_all(admin)
    .await
    .unwrap();
    let prefix = format!("{run}_");
    rows.into_iter()
        .map(|(id, role, active, deleted, at)| {
            let membership = id.strip_prefix(&prefix).unwrap().to_string();
            (membership, role, active, deleted, at)
        })
        .collect()
}

fn stored_row(membership: &str, role: &str, active: bool, deleted: bool, at: i64) -> StoredRow {
    let role = Some(role.to_string());
    (membership.to_string(), role, active, deleted, at)
}

/// Store `steps` in every order, each order for a member of its own, with a
/// sweep after every event. Every order must give the `expected` role and
/// brand grants and the same stored rows (role slug, active, deleted, event
/// time). Each event stored again must change neither. Returns the rows.
async fn assert_every_order_stores_one_state(
    admin: &PgPool,
    storage: &Storage,
    org: Uuid,
    name: &str,
    steps: &[Step],
    expected: (Option<&str>, i64),
) -> Vec<StoredRow> {
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let expected = (expected.0.map(str::to_string), expected.1);
    let mut first: Option<Vec<StoredRow>> = None;
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let run = format!("{name}rows{n}");
        let operator = map_operator(admin, org, &run, None).await;
        for &i in &order {
            store(admin, &run, &steps[i], start).await;
            reconcile_memberships(storage).await.unwrap();
        }
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: order {order:?}"
        );
        let rows = stored_rows(admin, &run, start).await;
        for &i in order.iter().rev() {
            store(admin, &run, &steps[i], start).await;
            // Nothing changed, so the sweep has nothing to apply.
            assert_eq!(reconcile_memberships(storage).await.unwrap(), 0);
            assert_eq!(access(admin, operator).await, expected);
            assert_eq!(
                stored_rows(admin, &run, start).await,
                rows,
                "{name}: order {order:?}, then event {i} again"
            );
        }
        match &first {
            None => first = Some(rows),
            Some(first) => assert_eq!(&rows, first, "{name}: order {order:?}"),
        }
    }
    first.expect("a set has at least one order")
}

/// Audit round 7, D1, through the worker — events of one membership that tie
/// on the event time, and deletions that differ, leave the same stored row,
/// role and brand grants in whatever order they were stored.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn tied_stored_events_give_the_same_state_in_every_order(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let owner: Step = ("om_1", "owner", true, false, 10);
    let suspended_owner: Step = ("om_1", "owner", false, false, 20);
    let suspended_viewer: Step = ("om_1", "viewer", false, false, 20);
    let custom: Step = ("om_1", CUSTOM_ROLE, true, false, 30);
    let agency: Step = ("om_1", "agency", true, false, 30);

    // Two suspensions with the same time: the role later in the list is kept.
    let steps = [owner, suspended_owner, suspended_viewer];
    let rows =
        assert_every_order_stores_one_state(&admin, &storage, org, "tsus", &steps, (None, 1)).await;
    assert_eq!(rows, vec![stored_row("om_1", "viewer", false, false, 20)]);
    assert_every_order(&admin, &storage, org, "tsus", None, &steps, (None, 1)).await;

    // Two unknown slugs with the same time, and nothing else known about that
    // membership: the greater slug is kept, and neither touches the role.
    let steps = [custom, agency, ("om_2", "billing", true, false, 5)];
    let expected = (Some("billing"), 1);
    let rows =
        assert_every_order_stores_one_state(&admin, &storage, org, "tunk", &steps, expected).await;
    assert_eq!(
        rows,
        vec![
            stored_row("om_1", CUSTOM_ROLE, true, false, 30),
            stored_row("om_2", "billing", true, false, 5),
        ]
    );
    assert_every_order(&admin, &storage, org, "tunk", None, &steps, expected).await;

    // Two deletions with different times and slugs: the earliest is kept, and
    // the brand grants are gone in every order.
    let steps = [
        owner,
        ("om_1", "owner", false, true, 50),
        ("om_1", "viewer", false, true, 40),
    ];
    let rows =
        assert_every_order_stores_one_state(&admin, &storage, org, "tdel", &steps, (None, 0)).await;
    assert_eq!(rows, vec![stored_row("om_1", "viewer", false, true, 40)]);
    assert_every_order(&admin, &storage, org, "tdel", None, &steps, (None, 0)).await;

    // All the same-time ties together, around a known role: 120 orders.
    let steps = [owner, suspended_owner, suspended_viewer, custom, agency];
    let rows =
        assert_every_order_stores_one_state(&admin, &storage, org, "tmix", &steps, (None, 1)).await;
    assert_eq!(rows, vec![stored_row("om_1", "viewer", false, false, 20)]);
}

/// Audit round 7, D1, through the worker — the sweep counts members, and a
/// deletion removes the brand grants once per membership id: grants given
/// after the first deletion was applied survive a second, different deletion
/// event for the same membership id, also when that one replaces the row.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_second_stored_deletion_keeps_grants_given_after_the_first(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    // The webhook sets received_at on the member's rows with every delivery.
    let received = || async {
        sqlx::query("UPDATE workos_memberships SET received_at = now() + interval '1 second'")
            .execute(&admin)
            .await
            .unwrap();
    };

    // Two memberships of one member, both pending: one member is applied.
    store(&admin, "ada", &("om_1", "owner", true, false, 10), start).await;
    store(&admin, "ada", &("om_2", "viewer", true, false, 5), start).await;
    let operator = map_operator(&admin, org, "ada", None).await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    let owner = (Some("owner".to_string()), 1);
    assert_eq!(access(&admin, operator).await, owner);

    // The first membership is deleted: the grants go, the other role stays.
    store(&admin, "ada", &("om_1", "owner", false, true, 30), start).await;
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 1);
    assert_eq!(
        access(&admin, operator).await,
        (Some("viewer".to_string()), 0)
    );

    // A grant is given, then an earlier deletion of the same membership
    // arrives. It replaces the stored row, and the grant survives the sweep.
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(operator)
        .bind(Uuid::new_v4())
        .bind(org)
        .execute(&admin)
        .await
        .unwrap();
    let after = (Some("viewer".to_string()), 1);
    store(&admin, "ada", &("om_1", "admin", false, true, 20), start).await;
    received().await;
    reconcile_memberships(&storage).await.unwrap();
    assert_eq!(
        stored_rows(&admin, "ada", start).await,
        vec![
            stored_row("om_1", "admin", false, true, 20),
            stored_row("om_2", "viewer", true, false, 5),
        ]
    );
    assert_eq!(access(&admin, operator).await, after);

    // A later deletion changes nothing.
    store(&admin, "ada", &("om_1", "billing", false, true, 40), start).await;
    received().await;
    reconcile_memberships(&storage).await.unwrap();
    assert_eq!(
        stored_rows(&admin, "ada", start).await[0],
        stored_row("om_1", "admin", false, true, 20)
    );
    assert_eq!(access(&admin, operator).await, after);
}

// ---------------------------------------------------------------------------
// Story 66.6 — provisioning, membership events, `user.deleted` and the sweep
// in every order. Provisioning hands the membership it read from WorkOS to the
// rule the webhook receiver and the sweep use, so the stored rows decide, not
// the order. Every assertion compares stored rows.
// ---------------------------------------------------------------------------

/// One thing that happens to the user of a scenario.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Happening {
    /// `create_workspace`, for a WorkOS state read when the API clock showed
    /// this second: the user is the active owner of the WorkOS organization.
    /// The state is stored with the time [`state_time`] of this second.
    Provision(i64),
    /// A membership event for that one membership, handled as the webhook
    /// receiver handles it: role slug, active, deleted, event second.
    Event(&'static str, bool, bool, i64),
    /// `user.deleted`, as the webhook receiver records it.
    UserDeleted,
    /// The worker sweep.
    Sweep,
}

/// The second a state is stored with when the API clock showed `read` before
/// the WorkOS read: the safety margin earlier.
const fn state_time(read: i64) -> i64 {
    read - SEEN_AT_SAFETY_MARGIN_SECS
}

/// The API clock of every first `Provision` below, and the time `T` its state
/// is stored with. The events of the scenarios are placed around `T`: the
/// stale ones at second 60 or earlier, the later ones after `READ`, and the
/// ones inside the margin between `T` and `READ`.
const READ: i64 = 100;
const T: i64 = state_time(READ);
const _: () = assert!(60 < T - 1 && T + 10 < READ - 1);

/// Everything the scenario can leave behind for one user.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Left {
    /// The stored membership: role slug, active, deleted, event second.
    membership: Option<(Option<String>, bool, bool, i64)>,
    /// Stored memberships that are not marked as applied.
    not_applied: i64,
    /// Organizations bound to the user's WorkOS organization.
    workspaces: i64,
    /// `workspace.provisioned` events recorded for the user.
    provisioned: i64,
    /// The operator: `Some(true)` when it is deactivated.
    operator_deactivated: Option<bool>,
    roles: Vec<String>,
    brand_grants: i64,
    tombstones: i64,
}

async fn left(admin: &PgPool, run: &str, start: chrono::DateTime<chrono::Utc>) -> Left {
    let user = format!("user_{run}");
    let membership = sqlx::query_as(
        "SELECT role_slug, active, deleted, \
                EXTRACT(EPOCH FROM (last_event_at - $2))::bigint \
         FROM workos_memberships WHERE workos_user_id = $1",
    )
    .bind(&user)
    .bind(start)
    .fetch_optional(admin)
    .await
    .unwrap();
    let scalar = |sql: &'static str| {
        let user = user.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(user)
                .fetch_one(admin)
                .await
                .unwrap()
        }
    };
    Left {
        membership,
        not_applied: scalar(
            "SELECT count(*) FROM workos_memberships \
             WHERE workos_user_id = $1 AND applied_at IS NULL",
        )
        .await,
        workspaces: scalar(
            "SELECT count(*) FROM organizations WHERE workos_org_id = replace($1, 'user_', 'org_')",
        )
        .await,
        provisioned: scalar(
            "SELECT count(*) FROM workspace_provisioning_events WHERE workos_user_id = $1",
        )
        .await,
        operator_deactivated: sqlx::query_scalar(
            "SELECT deactivated_at IS NOT NULL FROM operators WHERE workos_user_id = $1",
        )
        .bind(&user)
        .fetch_optional(admin)
        .await
        .unwrap(),
        roles: sqlx::query_scalar(
            "SELECT r.role::text FROM operator_org_roles r \
             JOIN operators o ON o.id = r.operator_id WHERE o.workos_user_id = $1 ORDER BY 1",
        )
        .bind(&user)
        .fetch_all(admin)
        .await
        .unwrap(),
        brand_grants: scalar(
            "SELECT count(*) FROM brand_grants b \
             JOIN operators o ON o.id = b.operator_id WHERE o.workos_user_id = $1",
        )
        .await,
        tombstones: scalar("SELECT count(*) FROM workos_deleted_users WHERE workos_user_id = $1")
            .await,
    }
}

/// Let `order` happen to the user of `run`, then sweep once more, as the
/// worker does sooner or later. Returns what each `Provision` answered and
/// what is stored. A workspace that was written gets one brand grant for its
/// owner at once, so that a removal has grants to take away.
async fn play(
    admin: &PgPool,
    storage: &Storage,
    run: &str,
    order: &[Happening],
    start: chrono::DateTime<chrono::Utc>,
) -> (Vec<ProvisionOutcome>, Left) {
    let user = format!("user_{run}");
    let workos_org = format!("org_{run}");
    let membership = format!("om_{run}");
    let at = |second: i64| start + chrono::Duration::seconds(second);
    let mut answers = Vec::new();
    for happening in order {
        match *happening {
            Happening::Provision(second) => {
                let outcome = storage
                    .workspace_provisioning()
                    .create_workspace(
                        WorkosPerson {
                            workos_user_id: &user,
                            email: &format!("{run}@acme.test"),
                            display_name: None,
                        },
                        NewWorkspace {
                            slug: &format!("ws-{run}"),
                            name: run,
                            workos_org_id: &workos_org,
                            owner_membership_id: &membership,
                            seen_at: at(second),
                            trial_credits_qcr: 40,
                        },
                    )
                    .await
                    .unwrap();
                if outcome == ProvisionOutcome::Written {
                    sqlx::query(
                        "INSERT INTO brand_grants (operator_id, project_id, org_id) \
                         SELECT o.id, $2, g.id FROM operators o, organizations g \
                         WHERE o.workos_user_id = $1 AND g.workos_org_id = $3",
                    )
                    .bind(&user)
                    .bind(Uuid::new_v4())
                    .bind(&workos_org)
                    .execute(admin)
                    .await
                    .unwrap();
                }
                answers.push(outcome);
            }
            Happening::Event(role, active, deleted, second) => {
                let mut tx = storage.pool().begin().await.unwrap();
                receive_event(
                    &mut tx,
                    &MembershipEvent {
                        membership_id: &membership,
                        workos_user_id: &user,
                        workos_org_id: &workos_org,
                        role_slug: Some(role),
                        active,
                        deleted,
                        at: at(second),
                    },
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
            Happening::UserDeleted => {
                storage
                    .workspace_provisioning()
                    .record_deleted_user(&user)
                    .await
                    .unwrap();
            }
            Happening::Sweep => {
                reconcile_memberships(storage).await.unwrap();
            }
        }
    }
    reconcile_memberships(storage).await.unwrap();
    let state = left(admin, run, start).await;
    // Nothing is left for the sweep, and one more changes nothing.
    assert_eq!(
        reconcile_memberships(storage).await.unwrap(),
        0,
        "{run}: {order:?}"
    );
    assert_eq!(left(admin, run, start).await, state, "{run}: {order:?}");
    (answers, state)
}

/// A workspace with its creator as the active owner, a brand grant and
/// nothing left to apply. `membership`: role slug and event second of the
/// stored owner membership.
fn owned_workspace(membership: (&str, i64)) -> Left {
    Left {
        membership: Some((Some(membership.0.to_string()), true, false, membership.1)),
        not_applied: 0,
        workspaces: 1,
        provisioned: 1,
        operator_deactivated: Some(false),
        roles: vec!["owner".to_string()],
        brand_grants: 1,
        tombstones: 0,
    }
}

/// Audit points 3, 6, 8 and 10 — the membership event that WorkOS sends for
/// the owner of a new organization, before or after the provisioning
/// transaction, with the sweep anywhere in between. Whatever the event's role
/// slug (the role provisioning asked for, a slug that is not an Anseo role, or
/// an older state with another known role), every order ends with exactly one
/// role, `owner`, and the same stored membership.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_owner_membership_event_and_provisioning_end_in_one_state_in_every_order(
    admin: PgPool,
) {
    use Happening::{Event, Provision, Sweep};
    let storage = restricted_storage(&admin).await;
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let scenarios: [(&str, Vec<Happening>, (&str, i64)); 7] = [
        // WorkOS reports a role slug that is not an Anseo role.
        (
            "slug",
            vec![Provision(READ), Event("member", true, false, 105), Sweep],
            ("owner", T),
        ),
        // WorkOS reports the role provisioning asked for; the later time is kept.
        (
            "same",
            vec![Provision(READ), Event("owner", true, false, 105), Sweep],
            ("owner", 105),
        ),
        // Events older than the state provisioning read: a known role, an
        // unknown slug and a suspension. None of them outlives that state.
        (
            "stale",
            vec![
                Provision(READ),
                Event("admin", true, false, 50),
                Event("member", true, false, 60),
                Sweep,
            ],
            ("owner", T),
        ),
        (
            "suspended",
            vec![Provision(READ), Event("owner", false, false, 40), Sweep],
            ("owner", T),
        ),
        // Events of exactly the time T of the state provisioning stores.
        (
            "equal",
            vec![
                Provision(READ),
                Event("owner", true, false, T),
                Event("member", true, false, T),
                Sweep,
            ],
            ("owner", T),
        ),
        // The owner event that WorkOS created inside the margin: after T and
        // before the read. It is newer than the state, and says the same.
        (
            "margin",
            vec![Provision(READ), Event("owner", true, false, T + 10), Sweep],
            ("owner", T + 10),
        ),
        // Two sweeps and no event at all.
        ("alone", vec![Sweep, Provision(READ), Sweep], ("owner", T)),
    ];
    for (name, steps, membership) in scenarios {
        let expected = owned_workspace(membership);
        for (n, order) in permutations(steps.len()).into_iter().enumerate() {
            let order: Vec<Happening> = order.into_iter().map(|i| steps[i]).collect();
            let run = format!("{name}{n}");
            let (answers, state) = play(&admin, &storage, &run, &order, start).await;
            assert_eq!(answers, vec![ProvisionOutcome::Written], "{run}: {order:?}");
            assert_eq!(state, expected, "{run}: {order:?}");
        }
    }
}

/// A membership event that is newer than the state provisioning read is a
/// real change in WorkOS, and the two orders differ on purpose. After
/// provisioning, the event is applied like any other. Before provisioning, it
/// is stored, and provisioning then writes nothing at all: no workspace is
/// committed without its creator as owner. A request that reads WorkOS after
/// the change provisions as usual, except after a deletion, which is final for
/// its membership id.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_change_newer_than_the_state_provisioning_read_wins_or_stops_it(admin: PgPool) {
    use Happening::{Event, Provision};
    let storage = restricted_storage(&admin).await;
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let nothing_written = |membership: (&str, bool, bool, i64)| Left {
        membership: Some((
            Some(membership.0.to_string()),
            membership.1,
            membership.2,
            membership.3,
        )),
        not_applied: 1,
        workspaces: 0,
        provisioned: 0,
        operator_deactivated: None,
        roles: vec![],
        brand_grants: 0,
        tombstones: 0,
    };

    // A later change of the role. The same holds for an event of exactly the
    // time T of the stored state with another known role: the tie rule of the
    // shared module ranks `admin` above `owner`. And it holds for an event
    // inside the margin, created after T and before the read: this is a real
    // change when the API clock is ahead of WorkOS by less than the margin,
    // and a stale event that wins for a while when the clocks agree.
    for (name, role, second) in [
        ("later", "viewer", 150),
        ("tie", "admin", T),
        ("margin", "viewer", READ - 1),
        ("marginedge", "viewer", T + 1),
    ] {
        let event = Event(role, true, false, second);
        let (answers, state) = play(
            &admin,
            &storage,
            &format!("{name}after"),
            &[Provision(READ), event],
            start,
        )
        .await;
        assert_eq!(answers, vec![ProvisionOutcome::Written]);
        assert_eq!(
            state,
            Left {
                roles: vec![role.to_string()],
                ..owned_workspace((role, second))
            },
            "{name}: the event after provisioning"
        );

        let run = format!("{name}before");
        let (answers, state) = play(&admin, &storage, &run, &[event, Provision(READ)], start).await;
        assert_eq!(answers, vec![ProvisionOutcome::Superseded]);
        assert_eq!(
            state,
            nothing_written((role, true, false, second)),
            "{name}: the event before provisioning"
        );
        // The next request reads WorkOS after the change and after it made the
        // user the owner again there.
        let (answers, state) = play(&admin, &storage, &run, &[Provision(200)], start).await;
        assert_eq!(answers, vec![ProvisionOutcome::Written]);
        assert_eq!(
            state,
            owned_workspace(("owner", state_time(200))),
            "{name}: the retry"
        );
    }

    // An event just outside the margin, one second before T, is older than
    // the state and changes nothing in either order.
    let outside = Event("viewer", true, false, T - 1);
    for (run, order) in [
        ("outsideafter", [Provision(READ), outside]),
        ("outsidebefore", [outside, Provision(READ)]),
    ] {
        let (answers, state) = play(&admin, &storage, run, &order, start).await;
        assert_eq!(answers, vec![ProvisionOutcome::Written], "{run}");
        assert_eq!(state, owned_workspace(("owner", T)), "{run}");
    }

    // A suspension that is newer than the state provisioning stores: well
    // after the read, inside the margin (a real suspension made after the
    // read while the API clock is ahead by less than the margin), and at
    // exactly T, where the tie rule ranks a status other than active higher.
    for (name, second) in [
        ("suspend", 150),
        ("suspendmargin", READ - 1),
        ("suspendtie", T),
    ] {
        let suspension = Event("owner", false, false, second);
        let (answers, state) = play(
            &admin,
            &storage,
            &format!("{name}after"),
            &[Provision(READ), suspension],
            start,
        )
        .await;
        assert_eq!(answers, vec![ProvisionOutcome::Written], "{name}");
        assert_eq!(
            state,
            Left {
                membership: Some((Some("owner".to_string()), false, false, second)),
                roles: vec![],
                ..owned_workspace(("owner", second))
            },
            "{name}: a suspension removes the role and keeps the grants"
        );
        let (answers, state) = play(
            &admin,
            &storage,
            &format!("{name}before"),
            &[suspension, Provision(READ)],
            start,
        )
        .await;
        assert_eq!(answers, vec![ProvisionOutcome::Superseded], "{name}");
        assert_eq!(
            state,
            nothing_written(("owner", false, false, second)),
            "{name}"
        );
    }

    // A deletion of the membership, whatever its time: after provisioning it
    // removes the role and the grants; before, no later read of that
    // membership id provisions anything.
    let deletion = Event("owner", false, true, 50);
    let (answers, state) = play(
        &admin,
        &storage,
        "deleteafter",
        &[Provision(READ), deletion],
        start,
    )
    .await;
    assert_eq!(answers, vec![ProvisionOutcome::Written]);
    assert_eq!(
        state,
        Left {
            membership: Some((Some("owner".to_string()), false, true, 50)),
            roles: vec![],
            brand_grants: 0,
            ..owned_workspace(("owner", 50))
        }
    );
    let (answers, state) = play(
        &admin,
        &storage,
        "deletebefore",
        &[deletion, Provision(READ), Provision(200)],
        start,
    )
    .await;
    assert_eq!(
        answers,
        vec![ProvisionOutcome::Superseded, ProvisionOutcome::Superseded]
    );
    assert_eq!(state, nothing_written(("owner", false, true, 50)));
}

/// Audit point 10 — provisioning, two deletions of the owner membership,
/// `user.deleted` and the sweep, in all 120 orders. The stored membership, the
/// tombstone, the role and the grants are the same in every order: the
/// earlier deletion is kept, and a deleted user holds no role and no grant.
/// One thing depends on the order, and must: the workspace exists exactly when
/// provisioning ran before the user and the membership were deleted.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn provisioning_two_deletions_a_user_deletion_and_the_sweep_in_every_order(admin: PgPool) {
    use Happening::{Event, Provision, Sweep, UserDeleted};
    let storage = restricted_storage(&admin).await;
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let late = Event("owner", false, true, 120);
    let early = Event("admin", false, true, 110);
    let steps = [Provision(100), late, early, UserDeleted, Sweep];
    let mut written = 0;
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let order: Vec<Happening> = order.into_iter().map(|i| steps[i]).collect();
        let position = |step: Happening| order.iter().position(|s| *s == step).unwrap();
        let provisioned = position(Provision(100));
        let expected_answer = if position(UserDeleted) < provisioned {
            ProvisionOutcome::Deactivated
        } else if position(late) < provisioned || position(early) < provisioned {
            ProvisionOutcome::Superseded
        } else {
            ProvisionOutcome::Written
        };
        let workspace = expected_answer == ProvisionOutcome::Written;
        written += i64::from(workspace);
        let run = format!("del{n}");
        let (answers, state) = play(&admin, &storage, &run, &order, start).await;
        assert_eq!(answers, vec![expected_answer], "{run}: {order:?}");
        assert_eq!(
            state,
            Left {
                // The earlier deletion, in every order.
                membership: Some((Some("admin".to_string()), false, true, 110)),
                // With no operator there is nothing to apply the row to.
                not_applied: i64::from(!workspace),
                workspaces: i64::from(workspace),
                provisioned: i64::from(workspace),
                operator_deactivated: workspace.then_some(true),
                roles: vec![],
                brand_grants: 0,
                tombstones: 1,
            },
            "{run}: {order:?}"
        );
    }
    // Provisioning is first of the four that matter in a quarter of the orders.
    assert_eq!(written, 30);
}

/// Handle one event the way the webhook receiver does.
async fn receive(storage: &Storage, run: &str, step: &Step, start: chrono::DateTime<chrono::Utc>) {
    let (membership, role, active, deleted, at) = *step;
    let mut tx = storage.pool().begin().await.unwrap();
    receive_event(
        &mut tx,
        &MembershipEvent {
            membership_id: &format!("{run}_{membership}"),
            workos_user_id: &format!("user_{run}"),
            workos_org_id: "org_01",
            role_slug: Some(role),
            active,
            deleted,
            at: start + chrono::Duration::seconds(at),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// The operator of `run`, holding the role `owner` and one brand grant, whose
/// WorkOS user was then deleted.
async fn deleted_owner(admin: &PgPool, storage: &Storage, org: Uuid, run: &str) -> Uuid {
    let operator = map_operator(admin, org, run, Some("owner")).await;
    storage
        .workspace_provisioning()
        .record_deleted_user(&format!("user_{run}"))
        .await
        .unwrap();
    operator
}

/// For a deleted user, store `steps` in every order and require one final
/// role and number of brand grants. Twice: every event stored before the
/// operator is mapped and then one sweep, and every event handled as the
/// webhook receiver handles it for a mapped operator.
async fn assert_every_order_for_a_deleted_user(
    admin: &PgPool,
    storage: &Storage,
    org: Uuid,
    name: &str,
    steps: &[Step],
    expected: (Option<&str>, i64),
) {
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let expected = (expected.0.map(str::to_string), expected.1);
    for (n, order) in permutations(steps.len()).into_iter().enumerate() {
        let stored = format!("{name}stored{n}");
        for &i in &order {
            store(admin, &stored, &steps[i], start).await;
        }
        let operator = deleted_owner(admin, storage, org, &stored).await;
        reconcile_memberships(storage).await.unwrap();
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: stored in order {order:?}, then swept"
        );

        let received = format!("{name}received{n}");
        let operator = deleted_owner(admin, storage, org, &received).await;
        for &i in &order {
            receive(storage, &received, &steps[i], start).await;
        }
        assert_eq!(
            access(admin, operator).await,
            expected,
            "{name}: received in order {order:?}"
        );
        // Everything is applied, and a sweep changes nothing.
        assert_eq!(
            count(
                admin,
                "SELECT count(*) FROM workos_memberships WHERE applied_at IS NULL"
            )
            .await,
            0
        );
        assert_eq!(reconcile_memberships(storage).await.unwrap(), 0);
        assert_eq!(access(admin, operator).await, expected);
    }
}

/// The tombstone rule, on stored rows — a deleted user is never given a role
/// and never has one changed, and every removal still reaches them: a deleted
/// or suspended membership takes the role away also when another membership
/// of theirs is active, and a deleted one takes the brand grants with it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_deleted_user_keeps_no_role_or_grant_that_a_removal_takes_away(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let active: Step = ("om_2", "viewer", true, false, 20);
    let deleted: Step = ("om_1", "owner", false, true, 10);
    let suspended: Step = ("om_1", "owner", false, false, 10);
    let custom: Step = ("om_3", CUSTOM_ROLE, true, false, 30);
    for (name, steps, expected) in [
        // A grant alone: nothing is written, the role and the grant stay.
        ("grant", vec![active], (Some("owner"), 1)),
        ("unknown", vec![custom], (Some("owner"), 1)),
        // A removal next to an active membership: the removal counts.
        ("left", vec![deleted, active], (None, 0)),
        ("leftmore", vec![deleted, active, custom], (None, 0)),
        ("paused", vec![suspended, active], (None, 1)),
        // Removals alone.
        ("gone", vec![deleted], (None, 0)),
        ("off", vec![suspended], (None, 1)),
    ] {
        assert_every_order_for_a_deleted_user(&admin, &storage, org, name, &steps, expected).await;
    }
}

/// The one case in which the order shows for a deleted user, stated so that
/// it cannot change unnoticed: two events of ONE membership, a suspension and
/// a later reactivation. The suspension is applied only when it arrives while
/// it is still the newest state of that membership. In neither order is a
/// role given, and a role that survives is one the user held before they were
/// deleted.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_superseded_suspension_of_a_deleted_user_counts_only_if_it_arrives_first(admin: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) \
         VALUES ('acme', 'Acme', 'org_01') RETURNING id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let storage = restricted_storage(&admin).await;
    let start = chrono::Utc::now() - chrono::Duration::hours(1);
    let suspended: Step = ("om_1", "owner", false, false, 10);
    let reactivated: Step = ("om_1", "admin", true, false, 20);

    let first = deleted_owner(&admin, &storage, org, "suspendedfirst").await;
    receive(&storage, "suspendedfirst", &suspended, start).await;
    receive(&storage, "suspendedfirst", &reactivated, start).await;
    assert_eq!(access(&admin, first).await, (None, 1));

    let last = deleted_owner(&admin, &storage, org, "suspendedlast").await;
    receive(&storage, "suspendedlast", &reactivated, start).await;
    receive(&storage, "suspendedlast", &suspended, start).await;
    assert_eq!(access(&admin, last).await, (Some("owner".to_string()), 1));

    for run in ["suspendedfirst", "suspendedlast"] {
        assert_eq!(
            stored_rows(&admin, run, start).await,
            vec![stored_row("om_1", "admin", true, false, 20)]
        );
    }
    assert_eq!(reconcile_memberships(&storage).await.unwrap(), 0);
}
