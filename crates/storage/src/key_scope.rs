//! The project a hosted project API key is bound to (Story 70.3).
//!
//! The API's authentication layer runs a hosted API-key request inside
//! [`with_key_project`]. Code that selects, lists or aggregates projects reads
//! [`current`] and limits itself to that project. Outside the scope (self-host,
//! signed-in users, operator and public routes) [`current`] is `None`.
//!
//! The scope is task-local, like [`crate::tenant`]: a `tokio::spawn`ed task
//! does not inherit it.

use std::future::Future;

use uuid::Uuid;

tokio::task_local! {
    static KEY_PROJECT: Uuid;
}

/// Run `fut` on behalf of a hosted API key bound to `project_id`.
pub async fn with_key_project<F: Future>(project_id: Uuid, fut: F) -> F::Output {
    KEY_PROJECT.scope(project_id, fut).await
}

/// The project the current request's hosted API key is bound to, if any.
pub fn current() -> Option<Uuid> {
    KEY_PROJECT.try_with(|project| *project).ok()
}
