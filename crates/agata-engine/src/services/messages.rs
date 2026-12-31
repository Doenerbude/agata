//! Sending messages to whatever waits for them (MSG-1, ADR-0078).

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use agata_model::identifier;
use agata_model::model::MAX_MESSAGE_NAME;
use agata_store_pg::begin_read;
use agata_store_pg::message::{self as rows, Beginning, Counted};
use sqlx::PgConnection;
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use super::{Caller, ServiceError, Services};
use crate::runtime::{CommandError, Completed, Message, Once};

/// The most variables with which a message can name its receiver, those of both kinds
/// together. Each one is a search in the index.
pub const MAX_CORRELATION_VARIABLES: usize = 100;

/// If something has no more rows than one of these, the search begins with it and counts no
/// further.
const FEW: [i64; 2] = [100, 1_000];

/// The pause before a search begins again, longer each time.
const PAUSE: (Duration, Duration) = (Duration::from_millis(5), Duration::from_millis(200));

/// What a search has found.
enum Found {
    Nobody,
    One(Uuid),
    Several,
    TooMany,
}

impl Services {
    /// Gives a message to the one receiver that waits for it and fits.
    ///
    /// `turn` waits at most so long for the turn of the caller to search, and gives `None` if
    /// there was none in time. The search holds it, and the command does not.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NoReceiver`], [`ServiceError::SeveralReceivers`] or
    /// [`ServiceError::TooManyCandidates`], and nothing has changed then;
    /// [`ServiceError::MessageName`], [`ServiceError::BusinessKey`],
    /// [`ServiceError::VariableName`] and [`ServiceError::TooManyCorrelationVariables`] for a
    /// message that could never arrive. The others are those of a command.
    pub async fn send_message<T: Send + 'static, F: Future<Output = Option<T>>>(
        &self,
        caller: Caller,
        mut message: Message,
        once: Option<Once<Completed>>,
        guard: impl Any + Send + Sync,
        turn: impl Fn(Duration) -> F,
    ) -> Result<Completed, ServiceError> {
        self.check_texts(&mut message)?;
        let count = message.correlation_variables.len() + message.local_correlation_variables.len();
        if count > MAX_CORRELATION_VARIABLES {
            return Err(ServiceError::TooManyCorrelationVariables {
                max: MAX_CORRELATION_VARIABLES,
            });
        }
        let deadline = Instant::now() + self.commands.max_wait();
        let guard = Arc::new(guard);
        let commands = self.commands.with_guard(guard.clone());
        let commands = commands.with_record(caller.record(once));
        let max = self.commands.max_message_candidates();
        let message = Arc::new(message);
        let mut pause = PAUSE.0;
        loop {
            let wanted = message.clone();
            let left = deadline.saturating_duration_since(Instant::now());
            let turn = turn(left).await.ok_or(ServiceError::Busy)?;
            // The search has the message until it ends, also if the caller is gone.
            let held = (turn, guard.clone());
            let found = self.read_until(deadline, held, move |connection| {
                Box::pin(async move {
                    let mut transaction = begin_read(connection).await?;
                    let found = find(&mut transaction, &wanted, i64::from(max)).await?;
                    transaction.rollback().await?;
                    Ok(found)
                })
            });
            let receiver = match found.await?.0 {
                Found::One(receiver) => receiver,
                Found::Nobody => return Err(ServiceError::NoReceiver),
                Found::Several => return Err(ServiceError::SeveralReceivers),
                Found::TooMany => return Err(ServiceError::TooManyCandidates { max }),
            };
            match commands.receive(receiver, message.clone(), deadline).await {
                Err(CommandError::ReceiverChanged(_)) => {}
                result => return self.logged(result),
            }
            if Instant::now() + pause >= deadline {
                return Err(ServiceError::Busy);
            }
            sleep(pause).await;
            pause = (pause * 2).min(PAUSE.1);
        }
    }

    /// Only texts that something can have. The database would not even read some others.
    fn check_texts(&self, message: &mut Message) -> Result<(), ServiceError> {
        let name = identifier::check(&message.name, MAX_MESSAGE_NAME);
        let name = name.map_err(ServiceError::MessageName)?;
        if name.len() < message.name.len() {
            message.name = name.to_owned();
        }
        let max = self.deployment_options().expressions.max_identifier_len;
        if let Some(key) = &message.business_key {
            identifier::check_exact(key, max).map_err(ServiceError::BusinessKey)?;
        }
        let names = message.correlation_variables.keys();
        for name in names.chain(message.local_correlation_variables.keys()) {
            identifier::check_exact(name, max).map_err(ServiceError::VariableName)?;
        }
        Ok(())
    }
}

/// Begins with whatever has the fewest rows. Nothing here has to see the same moment: the
/// last statement alone decides.
async fn find(
    connection: &mut PgConnection,
    message: &Message,
    max: i64,
) -> Result<Found, sqlx::Error> {
    let wanted = message.wanted();
    let beginning = if wanted.instance.is_some() {
        // It has no more than the paths that can wait in one instance.
        Beginning::Instance
    } else {
        // Most searches have something rare, and then this reads little.
        let mut smallest = None;
        let few = FEW.into_iter().filter(|few| *few < max);
        for limit in few.chain([max]) {
            let counts = rows::counts(connection, &wanted, limit.saturating_add(1)).await?;
            smallest = counts
                .into_iter()
                .min_by_key(|counted| counted.rows)
                .filter(|counted| counted.rows <= limit);
            if smallest.is_some() {
                break;
            }
        }
        match smallest {
            Some(Counted { rows: 0, .. }) => return Ok(Found::Nobody),
            Some(Counted { beginning, .. }) => beginning,
            None => return Ok(Found::TooMany),
        }
    };
    let receivers = rows::receivers(connection, &wanted, beginning).await?;
    Ok(match receivers[..] {
        [] => Found::Nobody,
        [receiver] => Found::One(receiver.id),
        _ => Found::Several,
    })
}
