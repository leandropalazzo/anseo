//! Storage-layer error type and mapping into the workspace-wide
//! [`AnseoError`].
//!
//! The mapping flattens every storage failure into
//! `AnseoError::Internal(anyhow::Error)` — the tuple variant defined at
//! `crates/core/src/error.rs:106`. Higher layers (HTTP handlers, CLI commands)
//! decide what to surface to the caller; storage refuses to guess.

use anseo_core::AnseoError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),

    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("entity not found")]
    NotFound,

    /// The write was refused because it would overwrite or move a row that
    /// belongs to another organisation, or because a uniqueness rule is
    /// already satisfied by another organisation's row.
    #[error("conflict: {0}")]
    Conflict(&'static str),

    /// A stored provider key could not be decrypted or encrypted again.
    #[error("provider key vault: {0}")]
    Vault(#[from] anseo_core::vault_cipher::VaultCipherError),
}

impl From<Error> for AnseoError {
    fn from(err: Error) -> Self {
        AnseoError::Internal(anyhow::anyhow!(err))
    }
}
