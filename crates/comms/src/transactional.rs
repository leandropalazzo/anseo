//! Story 66.3 — the seven hosted transactional emails.
//!
//! Template files are the launch kit's, embedded verbatim. Rendering is a
//! single pass over `{{variable}}` placeholders, so a value that itself looks
//! like a placeholder is never expanded. HTML values are escaped, text values
//! are not, and a missing variable or footer setting fails the whole render:
//! nothing partial can be sent.

use std::collections::{BTreeMap, BTreeSet};

use crate::resend::{MailConfigError, ResendTransport};
use crate::template::{content_policy, Message, TemplateError};
use crate::transport::Transport;
use crate::Stream;

/// Footer variables, filled from [`FooterConfig`] only.
const LEGAL_ENTITY: &str = "legal_entity_name";
const ADDRESS: &str = "registered_address";

/// Template variables by name.
pub type Vars = BTreeMap<&'static str, String>;

macro_rules! templates {
    ($($variant:ident => $file:literal),+ $(,)?) => {
        /// One of the seven hosted transactional emails.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum TransactionalTemplate {
            $($variant),+
        }

        impl TransactionalTemplate {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// Template name, used for provider tags and the audit log.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $file),+
                }
            }

            fn html(self) -> &'static str {
                match self {
                    $(Self::$variant => include_str!(concat!("../templates/", $file, ".html"))),+
                }
            }

            fn text(self) -> &'static str {
                match self {
                    $(Self::$variant => include_str!(concat!("../templates/", $file, ".txt"))),+
                }
            }
        }
    };
}

templates! {
    Welcome => "welcome",
    VerifyEmail => "verify-email",
    PasswordReset => "password-reset",
    OrgInvite => "org-invite",
    CreditsLow80 => "credits-low-80",
    CreditsExhausted100 => "credits-exhausted-100",
    PaymentFailedDunning => "payment-failed-dunning",
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RenderError {
    #[error("template variables are missing: {}", .0.join(", "))]
    MissingVariables(Vec<String>),
    #[error("{0} is not configured; the email was not sent")]
    MissingConfig(&'static str),
    #[error(transparent)]
    ContentPolicy(#[from] TemplateError),
}

/// The legal footer. There is no default: unset means the email is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FooterConfig {
    legal_entity_name: String,
    registered_address: String,
}

impl FooterConfig {
    pub const LEGAL_ENTITY_ENV: &'static str = "ANSEO_LEGAL_ENTITY_NAME";
    pub const ADDRESS_ENV: &'static str = "ANSEO_REGISTERED_ADDRESS";

    pub fn new(legal_entity_name: &str, registered_address: &str) -> Result<Self, RenderError> {
        let required = |value: &str, name| {
            let value = value.trim();
            if value.is_empty() {
                Err(RenderError::MissingConfig(name))
            } else {
                Ok(value.to_string())
            }
        };
        Ok(Self {
            legal_entity_name: required(legal_entity_name, Self::LEGAL_ENTITY_ENV)?,
            registered_address: required(registered_address, Self::ADDRESS_ENV)?,
        })
    }

    pub fn from_env() -> Result<Self, RenderError> {
        let var = |name| std::env::var(name).unwrap_or_default();
        Self::new(&var(Self::LEGAL_ENTITY_ENV), &var(Self::ADDRESS_ENV))
    }
}

/// A rendered email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub subject: String,
    pub html: String,
    pub text: String,
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn substitute(
    source: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    missing: &mut BTreeSet<String>,
) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find("{{") {
        let Some(length) = rest[start + 2..].find("}}") else {
            break;
        };
        let name = rest[start + 2..start + 2 + length].trim();
        let end = start + 2 + length + 2;
        out.push_str(&rest[..start]);
        match lookup(name) {
            Some(value) => out.push_str(&value),
            None => {
                missing.insert(name.to_string());
                out.push_str(&rest[start..end]);
            }
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The `<title>` of the HTML template, which is the kit's subject line.
fn title(html: &str) -> &str {
    html.split_once("<title>")
        .and_then(|(_, rest)| rest.split_once("</title>"))
        .map(|(title, _)| title.trim())
        .unwrap_or_default()
}

impl TransactionalTemplate {
    fn fill(
        self,
        value: &dyn Fn(&str) -> Option<String>,
        missing: &mut BTreeSet<String>,
    ) -> Rendered {
        // A subject is a header: no line breaks or other control characters.
        let header = |name: &str| value(name).map(|v| v.replace(char::is_control, " "));
        let html = |name: &str| value(name).map(|v| escape_html(&v));
        Rendered {
            subject: substitute(title(self.html()), &header, missing),
            html: substitute(self.html(), &html, missing),
            text: substitute(self.text(), value, missing),
        }
    }

    pub fn render(self, vars: &Vars, footer: &FooterConfig) -> Result<Rendered, RenderError> {
        let value = |name: &str| match name {
            LEGAL_ENTITY => Some(footer.legal_entity_name.clone()),
            ADDRESS => Some(footer.registered_address.clone()),
            other => vars.get(other).cloned(),
        };
        let mut missing = BTreeSet::new();
        let rendered = self.fill(&value, &mut missing);
        if !missing.is_empty() {
            return Err(RenderError::MissingVariables(missing.into_iter().collect()));
        }
        // The content policy governs the copy we write. Recipient data is
        // masked, or an organization named "Wholesale" (contains "sale"), or a
        // random reset token, would block that customer's mail.
        let copy = self.fill(&|_| Some("x".to_string()), &mut BTreeSet::new());
        content_policy::assert_no_promotion(&copy.subject, &copy.html)?;
        content_policy::assert_no_promotion(&copy.subject, &copy.text)?;
        Ok(rendered)
    }
}

/// Everything needed to turn a template into a sent message.
pub struct Mailer {
    transport: Box<dyn Transport>,
    from: String,
    footer: Result<FooterConfig, RenderError>,
    app_url: Option<String>,
}

impl Mailer {
    /// Public base URL of the web app; links in the emails point there.
    pub const APP_URL_ENV: &'static str = "ANSEO_DASHBOARD_URL";

    pub fn new(
        transport: Box<dyn Transport>,
        from: impl Into<String>,
        footer: Result<FooterConfig, RenderError>,
        app_url: Option<String>,
    ) -> Self {
        Self {
            transport,
            from: from.into(),
            footer,
            app_url: app_url
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty()),
        }
    }

    /// `Ok(None)` when `RESEND_API_KEY` is not configured.
    pub fn from_env() -> Result<Option<Self>, MailConfigError> {
        Ok(ResendTransport::from_env()?.map(|transport| {
            let from = transport.from_address().to_string();
            Self::new(
                Box::new(transport),
                from,
                FooterConfig::from_env(),
                std::env::var(Self::APP_URL_ENV).ok(),
            )
        }))
    }

    pub fn transport(&self) -> &dyn Transport {
        self.transport.as_ref()
    }

    /// A link into the web app.
    pub fn app_link(&self, path: &str) -> Result<String, RenderError> {
        let base = self
            .app_url
            .as_deref()
            .ok_or(RenderError::MissingConfig(Self::APP_URL_ENV))?;
        Ok(format!("{base}{path}"))
    }

    /// Render `template` for one recipient. `event_id` is the source of the
    /// provider idempotency key.
    pub fn message(
        &self,
        template: TransactionalTemplate,
        vars: &Vars,
        to: &str,
        event_id: &str,
    ) -> Result<Message, RenderError> {
        let footer = self.footer.as_ref().map_err(|e| match e {
            RenderError::MissingConfig(name) => RenderError::MissingConfig(name),
            _ => RenderError::MissingConfig(FooterConfig::LEGAL_ENTITY_ENV),
        })?;
        let rendered = template.render(vars, footer)?;
        Ok(Message {
            stream: Stream::Transactional,
            from: self.from.clone(),
            to: to.to_string(),
            subject: rendered.subject,
            body: rendered.text,
            html: Some(rendered.html),
            template: template.name().to_string(),
            event_id: Some(event_id.to_string()),
        })
    }
}
