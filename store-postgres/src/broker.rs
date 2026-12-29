//! What the broker's replicas share: the access of each run in flight, and the messages, which are
//! events of the log. The broker's role reaches both through views that show the runs in flight
//! alone.

#[cfg(test)]
mod tests;

use std::time::Duration;

use domain::event::{
    Cause, EventId, EventKind, MessagePosted, MessageRead, NewEvent, Source, role_name,
};
use domain::outcome::Role;
use domain::ports::broker::{BrokerMessage, Grant};
use domain::repo::RepoRef;
use domain::run::RunId;
use domain::ticket::{IssueNumber, TicketId};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{StoreError, StoreResult};
use crate::leases::TokenDigest;
use crate::{storable, turns};

/// How many of the latest messages of each of its projects a ticket can still receive.
pub const WINDOW: i64 = 20;
/// How long a call waits for the other calls of its run, and how often it looks. It holds no
/// connection meanwhile: a run calling at once a hundred times keeps none from the others.
const TURN: Duration = Duration::from_secs(3);
const TURN_POLL: Duration = Duration::from_millis(50);

/// What came of a call of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer<T> {
    Done(T),
    /// The run ended since its token was checked.
    Ended,
    /// The run posted all the messages it may.
    Spent,
    /// Other calls of the run are still under way.
    Busy,
}

#[derive(sqlx::FromRow)]
struct AccessRow {
    workspace_id: Uuid,
    project_ids: Vec<String>,
    forge: String,
    repository_path: String,
    issue: i64,
}

impl AccessRow {
    fn grant(self, run: String) -> Grant {
        Grant {
            workspace: self.workspace_id,
            projects: self.project_ids,
            ticket: TicketId {
                repo: RepoRef::new(&self.forge, &self.repository_path),
                issue: IssueNumber(self.issue.unsigned_abs()),
            },
            run: RunId(run),
            role: Role::Author,
        }
    }
}

#[derive(sqlx::FromRow)]
struct AdmittedRow {
    run_id: String,
    #[sqlx(flatten)]
    access: AccessRow,
}

#[derive(sqlx::FromRow)]
struct HandedRow {
    handed_ids: Vec<String>,
    #[sqlx(flatten)]
    access: AccessRow,
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    event_id: Uuid,
    posted_at: String,
    forge: String,
    repository_path: String,
    issue: String,
    message: String,
}

impl MessageRow {
    /// `None` for an event that does not hold what a message does.
    fn message(self) -> Option<BrokerMessage> {
        Some(BrokerMessage {
            id: EventId(self.event_id),
            time: self.posted_at.parse().ok()?,
            from: TicketId {
                repo: RepoRef::new(&self.forge, &self.repository_path),
                issue: IssueNumber(self.issue.parse().ok()?),
            },
            text: self.message,
        })
    }
}

fn issue(grant: &Grant) -> StoreResult<i64> {
    i64::try_from(grant.ticket.issue.0)
        .map_err(|error| sqlx::Error::Encode(error.into()))
        .map_err(Into::into)
}

/// What the ticket of `grant` has not read, by `statement`.
async fn unread(
    conn: &mut PgConnection,
    statement: &'static str,
    grant: &Grant,
) -> StoreResult<Vec<BrokerMessage>> {
    let rows: Vec<MessageRow> = sqlx::query_as(statement)
        .bind(grant.workspace)
        .bind(&grant.projects)
        .bind(&grant.ticket.repo.forge.0)
        .bind(&grant.ticket.repo.path)
        .bind(issue(grant)?)
        .bind(WINDOW)
        .fetch_all(conn)
        .await?;
    Ok(rows.into_iter().filter_map(MessageRow::message).collect())
}

fn reading(grant: &Grant, message_ids: Vec<EventId>) -> MessageRead {
    MessageRead {
        ticket: (&grant.ticket).into(),
        projects: grant.projects.clone(),
        run_id: grant.run.0.clone(),
        role: role_name(grant.role).to_owned(),
        message_ids,
    }
}

/// Appends `kind` to the log with `statement`, in the transaction of `conn`.
async fn append(
    conn: &mut PgConnection,
    statement: &'static str,
    kind: impl Into<EventKind>,
) -> StoreResult<EventId> {
    let event = NewEvent::new(
        Source::Broker,
        jiff::Timestamp::now(),
        &Cause::start(),
        kind,
    )
    .stored(EventId::generate());
    let document =
        serde_json::to_value(&event).map_err(|error| sqlx::Error::Encode(error.into()))?;
    sqlx::query(statement)
        .bind(storable(document))
        .execute(conn)
        .await?;
    Ok(event.id)
}

/// Through the view of the runs in flight, which the run of an access being opened is not in yet.
const UNREAD: &str = include_str!("../queries/broker/unread.sql");
const WAITING: &str = include_str!("../queries/broker/waiting.sql");
const AS_BROKER: &str = include_str!("../queries/broker/append.sql");
const AS_SCHEDULER: &str = include_str!("../queries/event_log/append.sql");

/// The accesses and the messages, on the pool of the database.
#[derive(Debug, Clone)]
pub struct Broker {
    pool: PgPool,
}

impl Broker {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The same on a pool of its own, connected as it is used, of `connections` at most, each
    /// statement of which the server ends after `limit`, and each transaction idle that long: what
    /// the runs ask never takes the connections of the rest.
    #[must_use]
    pub fn apart(&self, connections: u32, limit: Duration) -> Self {
        let limit_ms = limit.as_millis().to_string();
        let options = (*self.pool.connect_options()).clone().options([
            ("statement_timeout", limit_ms.as_str()),
            ("lock_timeout", limit_ms.as_str()),
            ("idle_in_transaction_session_timeout", limit_ms.as_str()),
        ]);
        Self {
            pool: PgPoolOptions::new()
                .max_connections(connections)
                .acquire_timeout(limit)
                .connect_lazy_with(options),
        }
    }

    /// Lets the run of `grant` in with the token of this digest once it is asked for, until it
    /// ends, and hands it the messages its ticket has not read. They count as read while the
    /// access is there, and for good once [`Broker::started`] says so.
    ///
    /// # Errors
    ///
    /// The run already has an access, or the database's.
    pub async fn open(
        &self,
        grant: &Grant,
        token: &TokenDigest,
    ) -> StoreResult<Vec<BrokerMessage>> {
        let mut tx = self.pool.begin().await?;
        // An access whose run was never asked for, or is forgotten, would keep the messages it was
        // handed from this one until it is swept.
        sqlx::query(include_str!("../queries/broker/replace.sql"))
            .bind(&grant.ticket.repo.forge.0)
            .bind(&grant.ticket.repo.path)
            .bind(issue(grant)?)
            .execute(&mut *tx)
            .await?;
        sqlx::query(include_str!("../queries/broker/open.sql"))
            .bind(&grant.run.0)
            .bind(&token[..])
            .bind(grant.workspace)
            .bind(&grant.projects)
            .bind(&grant.ticket.repo.forge.0)
            .bind(&grant.ticket.repo.path)
            .bind(issue(grant)?)
            .execute(&mut *tx)
            .await?;
        let unread = unread(&mut tx, WAITING, grant).await?;
        let handed: Vec<String> = unread.iter().map(|m| m.id.to_string()).collect();
        sqlx::query(include_str!("../queries/broker/hand.sql"))
            .bind(&grant.run.0)
            .bind(handed)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(unread)
    }

    /// Records in the log that the run read what [`Broker::open`] handed it, once.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn started(&self, run: &RunId) -> StoreResult<()> {
        // The append takes the log's lock, held until this transaction ends.
        let mut tx = turns::begin(&self.pool).await?;
        let handed: Option<HandedRow> =
            sqlx::query_as(include_str!("../queries/broker/handed.sql"))
                .bind(&run.0)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(HandedRow { handed_ids, access }) = handed else {
            return Ok(());
        };
        let ids = handed_ids
            .iter()
            .filter_map(|id| id.parse::<Uuid>().ok().map(EventId))
            .collect();
        let read = reading(&access.grant(run.0.clone()), ids);
        append(&mut tx, AS_SCHEDULER, read).await?;
        sqlx::query(include_str!("../queries/broker/clear_handed.sql"))
            .bind(&run.0)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes the accesses of the runs whose row is gone, or was never there, but those opened
    /// less than a minute ago, whose run another instance may be about to ask for; returns how
    /// many.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn sweep(&self) -> StoreResult<u64> {
        let swept = sqlx::query(include_str!("../queries/broker/sweep.sql"))
            .execute(&self.pool)
            .await?;
        Ok(swept.rows_affected())
    }

    /// The grant of the run in flight whose token has this digest.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn admitted(&self, token: &TokenDigest) -> StoreResult<Option<Grant>> {
        let row: Option<AdmittedRow> =
            sqlx::query_as(include_str!("../queries/broker/admitted.sql"))
                .bind(&token[..])
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|row| row.access.grant(row.run_id)))
    }

    /// Posts `text` to the projects of `grant`, unless its run posted `most` already.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn post(&self, grant: &Grant, text: &str, most: i64) -> StoreResult<Answer<EventId>> {
        let Some(mut tx) = self.turn(&grant.run).await? else {
            return Ok(Answer::Busy);
        };
        match posted(&mut tx, &grant.run).await? {
            None => return Ok(Answer::Ended),
            Some(posted) if posted >= most => return Ok(Answer::Spent),
            Some(_) => {}
        }
        let message = MessagePosted {
            ticket: (&grant.ticket).into(),
            workspace_id: Some(grant.workspace),
            projects: grant.projects.clone(),
            run_id: grant.run.0.clone(),
            role: role_name(grant.role).to_owned(),
            text: text.to_owned(),
        };
        let id = match append(&mut tx, AS_BROKER, message).await {
            Err(error) if refused(&error) => return Ok(Answer::Ended),
            appended => appended?,
        };
        tx.commit().await?;
        Ok(Answer::Done(id))
    }

    /// Hands the run of `grant` the messages its ticket has not read, and records that it read
    /// them.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn deliver(&self, grant: &Grant) -> StoreResult<Answer<Vec<BrokerMessage>>> {
        let Some(mut tx) = self.turn(&grant.run).await? else {
            return Ok(Answer::Busy);
        };
        if posted(&mut tx, &grant.run).await?.is_none() {
            return Ok(Answer::Ended);
        }
        let unread = unread(&mut tx, UNREAD, grant).await?;
        if !unread.is_empty() {
            let read = reading(grant, unread.iter().map(|m| m.id).collect());
            match append(&mut tx, AS_BROKER, read).await {
                Err(error) if refused(&error) => return Ok(Answer::Ended),
                appended => appended?,
            };
        }
        tx.commit().await?;
        Ok(Answer::Done(unread))
    }

    /// A transaction in which no other call of `run` is answered, whatever the replica: two posts at
    /// once would each find room for one more, and two reads would hand the same messages twice.
    /// `None` when the other calls take too long.
    async fn turn(&self, run: &RunId) -> StoreResult<Option<Transaction<'static, Postgres>>> {
        let late = tokio::time::Instant::now() + TURN;
        loop {
            let mut tx = self.pool.begin().await?;
            let alone: bool = sqlx::query_scalar(include_str!("../queries/broker/lock.sql"))
                .bind(&run.0)
                .fetch_one(&mut *tx)
                .await?;
            if alone {
                return Ok(Some(tx));
            }
            tx.rollback().await?;
            if tokio::time::Instant::now() >= late {
                return Ok(None);
            }
            tokio::time::sleep(TURN_POLL).await;
        }
    }
}

/// Whether the database refused the event: the run ended, or is being stopped, since it was looked
/// up in the same transaction.
fn refused(error: &StoreError) -> bool {
    const CHECK_VIOLATION: &str = "44000";
    let sqlx::Error::Database(error) = &error.0 else {
        return false;
    };
    error.code().as_deref() == Some(CHECK_VIOLATION)
}

/// How many messages `run` posted, or `None` once it ended.
async fn posted(conn: &mut PgConnection, run: &RunId) -> StoreResult<Option<i64>> {
    Ok(
        sqlx::query_scalar(include_str!("../queries/broker/posted.sql"))
            .bind(&run.0)
            .fetch_optional(conn)
            .await?,
    )
}
