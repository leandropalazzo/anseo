//! Story 66.3 AC1/AC2 — the seven hosted transactional emails.

use anseo_comms::template::content_policy::assert_no_promotion;
use anseo_comms::transactional::{
    FooterConfig, Mailer, RenderError, TransactionalTemplate as T, Vars,
};
use anseo_comms::transport::InMemoryTransport;

const NAMES: &[&str] = &[
    "first_name",
    "org_name",
    "plan_name",
    "dashboard_url",
    "verification_code",
    "expires_in_minutes",
    "verify_url",
    "reset_url",
    "inviter_name",
    "role_name",
    "expires_at",
    "invite_url",
    "credits_used",
    "credits_available",
    "credits_remaining",
    "usage_percent",
    "period_end",
    "topup_url",
    "billing_url",
    "amount_due",
    "currency",
    "attempt_count",
    "retry_date",
    "grace_period_end",
    "invoice_url",
    "portal_url",
];

fn footer() -> FooterConfig {
    FooterConfig::new("Example Entity Ltd", "1 Example Street").expect("footer")
}

fn vars() -> Vars {
    NAMES.iter().map(|n| (*n, format!("v-{n}"))).collect()
}

fn source(template: T, extension: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/templates/{}.{extension}",
        env!("CARGO_MANIFEST_DIR"),
        template.name()
    ))
    .expect("template file")
}

#[test]
fn all_seven_render_completely_and_pass_the_content_policy() {
    assert_eq!(T::ALL.len(), 7);
    for &template in T::ALL {
        let name = template.name();
        let out = template.render(&vars(), &footer()).expect(name);
        for body in [&out.subject, &out.html, &out.text] {
            assert!(!body.contains("{{"), "{}", template.name());
        }
        assert!(out.html.contains("Example Entity Ltd"));
        assert!(out.text.contains("1 Example Street"));
        assert_no_promotion(&out.subject, &out.html).expect(name);
        assert_no_promotion(&out.subject, &out.text).expect(name);
    }
}

#[test]
fn subject_is_the_html_title() {
    for &template in T::ALL {
        let name = template.name();
        let html = source(template, "html");
        let mut title = html
            .split_once("<title>")
            .and_then(|(_, rest)| rest.split_once("</title>"))
            .map(|(title, _)| title.trim().to_string())
            .expect("title");
        for name in NAMES {
            title = title.replace(&format!("{{{{{name}}}}}"), &format!("v-{name}"));
        }
        let out = template.render(&vars(), &footer()).expect(name);
        assert_eq!(out.subject, title, "{}", template.name());
    }
}

#[test]
fn html_values_are_escaped_and_text_values_are_not() {
    let raw = r#"<b>A & "B" 'C'</b>"#;
    let mut vars = vars();
    vars.insert("org_name", raw.to_string());
    let out = T::OrgInvite.render(&vars, &footer()).expect("render");
    assert!(out
        .html
        .contains("&lt;b&gt;A &amp; &quot;B&quot; &#39;C&#39;&lt;/b&gt;"));
    assert!(!out.html.contains("<b>A"));
    assert!(out.text.contains(raw));
    assert!(out.subject.contains(raw));
}

#[test]
fn values_are_not_expanded_and_cannot_break_the_subject_header() {
    let mut vars = vars();
    vars.insert("org_name", "{{invite_url}}\r\nBcc: x".to_string());
    let out = T::OrgInvite.render(&vars, &footer()).expect("render");
    assert!(out.text.contains("{{invite_url}}"));
    assert!(!out.subject.contains(['\r', '\n']));
}

/// A recipient's own data must not trip the promotion guard.
#[test]
fn recipient_data_does_not_block_a_send() {
    let mut vars = vars();
    vars.insert("org_name", "Wholesale Discount Sale Co".to_string());
    T::OrgInvite.render(&vars, &footer()).expect("render");
}

#[test]
fn every_missing_variable_is_listed() {
    let mut vars = vars();
    vars.remove("verification_code");
    vars.remove("expires_in_minutes");
    assert_eq!(
        T::VerifyEmail.render(&vars, &footer()).unwrap_err(),
        RenderError::MissingVariables(vec![
            "expires_in_minutes".into(),
            "verification_code".into()
        ])
    );
}

#[test]
fn unset_footer_settings_fail_closed() {
    for (entity, address, missing) in [
        ("", "1 Example Street", FooterConfig::LEGAL_ENTITY_ENV),
        ("Example Entity Ltd", "  ", FooterConfig::ADDRESS_ENV),
    ] {
        let error = FooterConfig::new(entity, address).unwrap_err();
        assert_eq!(error, RenderError::MissingConfig(missing));

        let mailer = Mailer::new(
            Box::new(InMemoryTransport::new()),
            "sender@mail.example.test",
            FooterConfig::new(entity, address),
            None,
        );
        assert_eq!(
            mailer
                .message(T::Welcome, &vars(), "a@example.test", "e1")
                .unwrap_err(),
            RenderError::MissingConfig(missing)
        );
    }
}

#[test]
fn the_sender_is_the_configured_one() {
    let mailer = Mailer::new(
        Box::new(InMemoryTransport::new()),
        "Sender <sender@mail.example.test>",
        Ok(footer()),
        Some("https://app.example.test/".into()),
    );
    let message = mailer
        .message(T::Welcome, &vars(), "a@example.test", "e1")
        .expect("message");
    assert_eq!(message.from, "Sender <sender@mail.example.test>");
    assert_eq!(message.event_id.as_deref(), Some("e1"));
    assert_eq!(
        mailer.app_link("/settings").unwrap(),
        "https://app.example.test/settings"
    );
}
