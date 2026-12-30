//! Commands and deployments that happen once for an idempotency key (ADR-0068 point 5).
//!
//! The runtime knows nothing about HTTP: it stores the answer that its caller makes from
//! the result, as the last statement of the transaction.

use std::fmt;

use agata_store_pg::idempotency::{self as rows, Key};
use agata_store_pg::sqlstate;
use sqlx::PgConnection;

/// An answer to a client, as it is stored and repeated.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredAnswer {
    /// Of HTTP.
    pub status: u16,
    pub body: String,
}

/// Leaves out the body, which belongs to the client alone.
impl fmt::Debug for StoredAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredAnswer")
            .field("status", &self.status)
            .field("bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// The longest answer that is stored, in bytes. With the default limits, no answer comes
/// near it.
const MAX_ANSWER: usize = 16 * 1024 * 1024;

/// The key of a request, and the SHA-256 that tells whether another one is the same.
///
/// No `Debug`: the key is a text of the client.
#[derive(Clone)]
pub struct RequestKey {
    pub key: String,
    pub hash: [u8; 32],
}

/// Makes an answer from a result, or `None` if that is not possible.
type ToAnswer<T> = Box<dyn Fn(&T) -> Option<StoredAnswer> + Send + Sync>;

/// A request that has an effect only once, with the answer for the result `T`.
pub struct Once<T> {
    pub key: RequestKey,
    pub answer: ToAnswer<T>,
}

/// Why a key was not stored. The transaction has to be rolled back.
pub(crate) enum NotKept {
    /// Another request with the same key was faster.
    Used,
    /// There is no answer that could be stored.
    NoAnswer,
    /// Another transaction holds the key for too long.
    Busy,
    Db(sqlx::Error),
}

/// A key with its owner.
pub(crate) struct Record<T> {
    pub principal: &'static str,
    pub once: Once<T>,
}

impl<T> Record<T> {
    /// Has to be the last statement of the transaction: it can wait for another one with
    /// the same key, and that one must not wait for anything of this one.
    pub async fn keep(&self, connection: &mut PgConnection, result: &T) -> Result<(), NotKept> {
        let RequestKey { key, hash } = &self.once.key;
        let answer = (self.once.answer)(result).ok_or(NotKept::NoAnswer)?;
        let bytes = answer.body.len();
        if bytes > MAX_ANSWER {
            tracing::error!(
                bytes,
                limit = MAX_ANSWER,
                "the answer is too long to be stored for its idempotency key, so nothing was changed"
            );
            return Err(NotKept::NoAnswer);
        }
        let status = i16::try_from(answer.status).map_err(|_| NotKept::NoAnswer)?;
        let key = Key {
            principal: self.principal,
            key,
            hash,
        };
        match rows::keep(connection, key, status, &answer.body).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(NotKept::Used),
            Err(error) if sqlstate(&error).as_deref() == Some("55P03") => Err(NotKept::Busy),
            Err(error) => Err(NotKept::Db(error)),
        }
    }
}
