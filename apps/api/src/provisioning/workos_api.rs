//! The WorkOS management API calls provisioning needs.
//!
//! Every failure is one [`Unavailable`]. The caller decides what follows: most
//! answer 503 and write nothing, and some make a second call first. Errors are
//! logged without URLs, which can carry an email address.
//!
//! A 404 is an answer for three calls and a failure for the other five:
//!
//! | `operation` | What a 404 means |
//! |---|---|
//! | `get_user` | WorkOS does not know the user. Not logged |
//! | `get_organization` | no organization has this external id. Not logged |
//! | `delete_organization` | the organization is already gone. Not logged |
//! | `list_memberships`, `list_invitations`, `create_organization`, `create_membership`, `update_membership` | the call failed. Logged as `provisioning.workos_failed` with `status` 404, like any other failed call |
//!
//! A wrong path gives a 404 too. For the first three calls nothing in the log
//! shows that; `docs/hosted-web-auth.md` ("Before sign-ups open") says what it
//! looks like from outside.
//!
//! An answer is used only for what it says itself. Each call checks that the
//! answer is about what was asked for: the user id of a user and of every
//! listed membership, the email of every listed invitation, the external id of
//! an organization. An answer that is about something else is a failure. The
//! callers check the rest (status, organization and role of a membership).
//!
//! NOT verified against the real WorkOS API from this repository: the paths,
//! the query parameters, the request bodies and the field names in this file.
//! The tests run against a local fake that was written from the same reading.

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
    id: String,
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
    pub(crate) user_id: String,
    pub(crate) organization_id: String,
    /// `active`, `inactive` or `pending`.
    pub(crate) status: String,
    pub(crate) role: Option<RoleRef>,
}

#[derive(Deserialize)]
pub(crate) struct Invitation {
    email: String,
    /// `pending`, `accepted`, `expired` or `revoked`.
    pub(crate) state: String,
    pub(crate) organization_id: Option<String>,
    pub(crate) accepted_user_id: Option<String>,
    pub(crate) expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct Organization {
    pub(crate) id: String,
    external_id: Option<String>,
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

    /// A 404 from a call for which "not found" is no normal answer.
    fn not_found(operation: &'static str) -> Unavailable {
        Self::failed(
            operation,
            Some(StatusCode::NOT_FOUND),
            "unexpected status".into(),
        )
    }

    /// The successful response, or `None` for a 404. The 404 is not logged
    /// here: each caller decides whether it is an answer or a failure, and
    /// reports a failure with [`Self::not_found`].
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

    /// The decoded body, or `None` for a 404, as in [`Self::execute`].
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

    /// Every entry of a listing. An empty listing is a page without entries,
    /// so a 404 is a failure.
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
                .ok_or_else(|| Self::not_found(operation))?;
            items.extend(page.data);
            match page.list_metadata.after {
                Some(next) => after = Some(next),
                None => return Ok(items),
            }
        }
        tracing::error!(event = "provisioning.workos_listing_too_long", operation);
        Err(Unavailable)
    }

    /// An answer that is about something other than what was asked for.
    fn mismatch(operation: &'static str) -> Unavailable {
        Self::failed(
            operation,
            None,
            "the answer is not about what was asked for".into(),
        )
    }

    /// The user with this id, or `None` when WorkOS answers 404 for it. Any
    /// other failure, and an answer that carries another id, is
    /// [`Unavailable`]: an outage never counts as "no such user".
    pub(crate) async fn user(&self, id: &str) -> Result<Option<User>, Unavailable> {
        let url = self.url(&["user_management", "users", id])?;
        let user: Option<User> = self.send("get_user", Method::GET, url, None).await?;
        match user {
            Some(user) if user.id != id => Err(Self::mismatch("get_user")),
            user => Ok(user),
        }
    }

    /// Every membership of the user, in every status. A listing that holds a
    /// membership of another user is a failure.
    pub(crate) async fn memberships(&self, user_id: &str) -> Result<Vec<Membership>, Unavailable> {
        let mut url = self.url(&["user_management", "organization_memberships"])?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("user_id", user_id);
            for status in ["active", "inactive", "pending"] {
                query.append_pair("statuses[]", status);
            }
        }
        let memberships: Vec<Membership> = self.list("list_memberships", url).await?;
        if memberships.iter().any(|m| m.user_id != user_id) {
            return Err(Self::mismatch("list_memberships"));
        }
        Ok(memberships)
    }

    /// Every invitation addressed to `email`. A listing that holds an
    /// invitation for another address (compared without regard to ASCII case)
    /// is a failure.
    pub(crate) async fn invitations(&self, email: &str) -> Result<Vec<Invitation>, Unavailable> {
        let mut url = self.url(&["user_management", "invitations"])?;
        url.query_pairs_mut().append_pair("email", email);
        let invitations: Vec<Invitation> = self.list("list_invitations", url).await?;
        if invitations
            .iter()
            .any(|i| !i.email.eq_ignore_ascii_case(email))
        {
            return Err(Self::mismatch("list_invitations"));
        }
        Ok(invitations)
    }

    pub(crate) async fn organization_by_external_id(
        &self,
        external_id: &str,
    ) -> Result<Option<Organization>, Unavailable> {
        let url = self.url(&["organizations", "external_id", external_id])?;
        let organization: Option<Organization> = self
            .send("get_organization", Method::GET, url, None)
            .await?;
        match organization {
            Some(o) if o.external_id.as_deref() != Some(external_id) => {
                Err(Self::mismatch("get_organization"))
            }
            organization => Ok(organization),
        }
    }

    /// Create the organization, or find the one that holds `external_id`. The
    /// flag is true only when the answer to the creation itself shows an
    /// organization with this external id. After any other answer the
    /// organization is looked up by its external id and the flag is false:
    /// an earlier attempt or a concurrent request may have created it, and so
    /// may this call when its answer was lost. Every such answer is logged,
    /// also when the lookup then finds the organization.
    ///
    /// This relies on WorkOS keeping `external_id` unique, so that a second
    /// creation fails. That is NOT verified against the real WorkOS API.
    pub(crate) async fn create_organization(
        &self,
        name: &str,
        external_id: &str,
    ) -> Result<(Organization, bool), Unavailable> {
        let url = self.url(&["organizations"])?;
        let body = json!({ "name": name, "external_id": external_id });
        let operation = "create_organization";
        // Whatever else came back is logged, and the lookup below decides.
        match self
            .send::<Organization>(operation, Method::POST, url, Some(body))
            .await
        {
            Ok(Some(organization)) if organization.external_id.as_deref() == Some(external_id) => {
                return Ok((organization, true));
            }
            Ok(Some(_)) => {
                Self::mismatch(operation);
            }
            Ok(None) => {
                Self::not_found(operation);
            }
            Err(Unavailable) => {}
        }
        self.organization_by_external_id(external_id)
            .await?
            .map(|organization| (organization, false))
            .ok_or(Unavailable)
    }

    /// Delete an organization. A success status counts as deleted, and so
    /// does a 404 (it is already gone). The deletion is not read back: that
    /// a success status means the organization is gone is NOT verified against
    /// the real WorkOS API.
    pub(crate) async fn delete_organization(&self, id: &str) -> Result<(), Unavailable> {
        let url = self.url(&["organizations", id])?;
        self.execute("delete_organization", Method::DELETE, url, None)
            .await
            .map(drop)
    }

    /// The membership as WorkOS answered the creation.
    ///
    /// NOT verified against the real WorkOS API: that the answer carries `id`,
    /// `user_id`, `organization_id`, `status` and `role.slug`. An answer
    /// without one of the first four does not decode and is a failure here.
    /// The caller accepts the answer only when it shows an active owner
    /// membership of this user in the organization, and otherwise lists the
    /// memberships.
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
            .ok_or_else(|| Self::not_found("create_membership"))
    }

    /// The membership as WorkOS answered the role change.
    ///
    /// NOT verified against the real WorkOS API: the route, the body, and that
    /// the answer is the membership with the fields named at
    /// [`Self::create_membership`]. A success status alone proves nothing
    /// here: the caller accepts the answer only when it shows an active owner
    /// membership of this user in the organization, and otherwise lists the
    /// memberships.
    pub(crate) async fn set_membership_role(
        &self,
        membership_id: &str,
        role_slug: &str,
    ) -> Result<Membership, Unavailable> {
        let url = self.url(&["user_management", "organization_memberships", membership_id])?;
        let body = json!({ "role_slug": role_slug });
        self.send("update_membership", Method::PUT, url, Some(body))
            .await?
            .ok_or_else(|| Self::not_found("update_membership"))
    }
}
