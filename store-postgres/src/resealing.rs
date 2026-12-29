//! Sealing again to the operator's current public key what an earlier key sealed, so that a
//! rotation ends without a restart.

use sqlx::PgPool;
use uuid::Uuid;

use crate::accounts::StoreResult;
use crate::credentials::{CredentialError, Sealed};

/// A credential no key could seal again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unopened {
    pub workspace: Uuid,
    /// The model provider, the forge connection or the webhook it belongs to.
    pub id: Uuid,
    pub error: CredentialError,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Resealed {
    pub resealed: u64,
    pub unopened: Vec<Unopened>,
}

/// A credential to replace by `sealed`, unless it changed since `ciphertext` was read.
pub(crate) struct Stale {
    pub workspace: Uuid,
    pub id: Uuid,
    pub ciphertext: Vec<u8>,
    pub sealed: Result<Sealed, CredentialError>,
}

/// Saves each with `query`.
pub(crate) async fn save(
    pool: &PgPool,
    query: &'static str,
    stale: impl IntoIterator<Item = Stale>,
) -> StoreResult<Resealed> {
    let mut done = Resealed::default();
    for row in stale {
        let sealed = match row.sealed {
            Ok(sealed) => sealed,
            Err(error) => {
                done.unopened.push(Unopened {
                    workspace: row.workspace,
                    id: row.id,
                    error,
                });
                continue;
            }
        };
        let updated = sqlx::query(query)
            .bind(row.workspace)
            .bind(row.id)
            .bind(&sealed.recipient)
            .bind(&sealed.encapsulated_key)
            .bind(&sealed.ciphertext)
            .bind(&row.ciphertext)
            .execute(pool)
            .await?;
        done.resealed += updated.rows_affected();
    }
    Ok(done)
}
