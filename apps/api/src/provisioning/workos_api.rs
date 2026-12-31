//! The WorkOS management API calls provisioning needs.
//!
//! Every failure is one [`Unavailable`]: the caller writes nothing and answers
//! 503. Errors are logged without URLs, which can carry an email address.

use chrono::{DateTime, Utc};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

/// Listings are read completely or not at all.
const MAX_PAGES: usize = 20;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Unavailable;

#[derive(Deserialize)]
pub(crate) struct User {
    pub(crate) email: String,
    #[serde(default)]
    pub(crate) email_verified: bool,
    pub(crate) first_name: Option<String>,
    pub(crate) last_name: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct RoleRef {
    pub(crate) slug: String,
}

#[derive(Deserialize)]
pub(crate) struct Membership {
    pub(crate) id: String,
    pub(crate) organization_id: String,
    /// `active`, `inactive` or `pending`.
    pub(crate) status: String,
    pub(crate) role: Option<RoleRef>,
}

#[derive(Deserialize)]
pub(crate) struct Invitation {
    /// `pending`, `accepted`, `expired` or `revoked`.
    pub(crate) state: String,
    pub(crate) organization_id: Option<String>,
    pub(crate) accepted_user_id: Option<String>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct Organization {
    pub(crate) id: String,
}

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
    #[serde(default)]
    list_metadata: ListMetadata,
}

#[derive(Default, Deserialize)]
struct ListMetadata {
    after: Option<String>,
}

pub(crate) struct WorkosApi {
    http: reqwest::Client,
    base: reqwest::Url,
    api_key: String,
}

impl WorkosApi {
    pub(crate) fn new(http: reqwest::Client, base: reqwest::Url, api_key: String) -> Self {
        Self {
            http,
            base,
            api_key,
        }
    }

    /// `segments` are percent-encoded one by one.
    fn url(&self, segments: &[&str]) -> Result<reqwest::Url, Unavailable> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| Unavailable)?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn failed(operation: &'static str, status: Option<StatusCode>, error: String) -> Unavailable {
        tracing::error!(
            event = "provisioning.workos_failed",
            operation,
            status = status.map(|s| s.as_u16()),
            error,
        );
        Unavailable
    }

    /// The successful response, or `None` for a 404.
    async fn execute(
        &self,
        operation: &'static str,
        method: Method,
        url: reqwest::Url,
        body: Option<Value>,
    ) -> Result<Option<reqwest::Response>, Unavailable> {
        let mut request = self.http.request(method, url).bearer_auth(&self.api_key);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|e| Self::failed(operation, None, e.without_url().to_string()))?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(Self::failed(
                operation,
                Some(status),
                "unexpected status".into(),
            ));
        }
        Ok(Some(response))
    }

    /// The decoded body, or `None` for a 404.
    async fn send<T: DeserializeOwned>(
        &self,
        operation: &'static str,
        method: Method,
        url: reqwest::Url,
        body: Option<Value>,
    ) -> Result<Option<T>, Unavailable> {
        let Some(response) = self.execute(operation, method, url, body).await? else {
            return Ok(None);
        };
        let status = response.status();
        response
            .json()
            .await
            .map(Some)
            .map_err(|e| Self::failed(operation, Some(status), e.without_url().to_string()))
    }

    async fn list<T: DeserializeOwned>(
        &self,
        operation: &'static str,
        url: reqwest::Url,
    ) -> Result<Vec<T>, Unavailable> {
        let mut items = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut page_url = url.clone();
            page_url.query_pairs_mut().append_pair("limit", "100");
            if let Some(after) = after.as_deref() {
                page_url.query_pairs_mut().append_pair("after", after);
            }
            let page: Page<T> = self
                .send(operation, Method::GET, page_url, None)
                .await?
                .ok_or(Unavailable)?;
            items.extend(page.data);
            match page.list_metadata.after {
                Some(next) => after = Some(next),
                None => return Ok(items),
            }
        }
        tracing::error!(event = "provisioning.workos_listing_too_long", operation);
        Err(Unavailable)
    }

    pub(crate) async fn user(&self, id: &str) -> Result<Option<User>, Unavailable> {
        let url = self.url(&["user_management", "users", id])?;
        self.send("get_user", Method::GET, url, None).await
    }

    /// Every membership of the user, in every status.
    pub(crate) async fn memberships(&self, user_id: &str) -> Result<Vec<Membership>, Unavailable> {
        let mut url = self.url(&["user_management", "organization_memberships"])?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("user_id", user_id);
            for status in ["active", "inactive", "pending"] {
                query.append_pair("statuses[]", status);
            }
        }
        self.list("list_memberships", url).await
    }

    pub(crate) async fn invitations(&self, email: &str) -> Result<Vec<Invitation>, Unavailable> {
        let mut url = self.url(&["user_management", "invitations"])?;
        url.query_pairs_mut().append_pair("email", email);
        self.list("list_invitations", url).await
    }

    pub(crate) async fn organization_by_external_id(
        &self,
        external_id: &str,
    ) -> Result<Option<Organization>, Unavailable> {
        let url = self.url(&["organizations", "external_id", external_id])?;
        self.send("get_organization", Method::GET, url, None).await
    }

    /// `external_id` is unique in WorkOS, so a lost race or an earlier attempt
    /// is answered by the organization that already holds it. The flag is true
    /// only when this call created the organization.
    pub(crate) async fn create_organization(
        &self,
        name: &str,
        external_id: &str,
    ) -> Result<(Organization, bool), Unavailable> {
        let url = self.url(&["organizations"])?;
        let body = json!({ "name": name, "external_id": external_id });
        match self
            .send("create_organization", Method::POST, url, Some(body))
            .await
        {
            Ok(Some(organization)) => Ok((organization, true)),
            _ => self
                .organization_by_external_id(external_id)
                .await?
                .map(|organization| (organization, false))
                .ok_or(Unavailable),
        }
    }

    /// Delete an organization. One that is already gone counts as deleted.
    pub(crate) async fn delete_organization(&self, id: &str) -> Result<(), Unavailable> {
        let url = self.url(&["organizations", id])?;
        self.execute("delete_organization", Method::DELETE, url, None)
            .await
            .map(drop)
    }

    /// The membership as WorkOS answered the creation.
    ///
    /// NOT verified against the real WorkOS API: that the answer carries `id`,
    /// `organization_id`, `status` and `role.slug`. An answer without one of
    /// the first three does not decode and is a failure here. The caller
    /// accepts the answer only when it shows an active owner membership of the
    /// organization, and otherwise lists the memberships.
    pub(crate) async fn create_membership(
        &self,
        user_id: &str,
        organization_id: &str,
        role_slug: &str,
    ) -> Result<Membership, Unavailable> {
        let url = self.url(&["user_management", "organization_memberships"])?;
        let body = json!({
            "user_id": user_id,
            "organization_id": organization_id,
            "role_slug": role_slug,
        });
        self.send("create_membership", Method::POST, url, Some(body))
            .await?
            .ok_or(Unavailable)
    }

    pub(crate) async fn set_membership_role(
        &self,
        membership_id: &str,
        role_slug: &str,
    ) -> Result<(), Unavailable> {
        let url = self.url(&["user_management", "organization_memberships", membership_id])?;
        let body = json!({ "role_slug": role_slug });
        self.send::<Value>("update_membership", Method::PUT, url, Some(body))
            .await?
            .map(drop)
            .ok_or(Unavailable)
    }
}
