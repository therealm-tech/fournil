//! What the forges last said of the tickets, as `fournil standalone` keeps it in the database,
//! held in memory: the UI calls no forge and holds no forge credential.

use std::collections::HashMap;

use domain::observation::{PullRequestRecord, TicketRecord, Tracked};
use domain::ticket::{DependencyStatus, TicketId};
use store_postgres::observations::Observed;

#[derive(Debug, Default)]
pub struct ForgeSnapshot(HashMap<TicketId, Observed>);

impl FromIterator<Observed> for ForgeSnapshot {
    fn from_iter<T: IntoIterator<Item = Observed>>(observed: T) -> Self {
        Self(
            observed
                .into_iter()
                .map(|o| (o.record.ticket.clone(), o))
                .collect(),
        )
    }
}

impl ForgeSnapshot {
    fn record(&self, ticket: &TicketId) -> Option<&TicketRecord> {
        self.0.get(ticket).map(|o| &o.record)
    }

    /// The ticket's issue, while the forge tracks it.
    #[must_use]
    pub fn issue(&self, ticket: &TicketId) -> Option<&Tracked> {
        self.record(ticket)?.tracked.as_ref()
    }

    pub fn tracked(&self) -> impl Iterator<Item = (&TicketId, &Tracked)> {
        self.0
            .iter()
            .filter_map(|(ticket, o)| Some((ticket, o.record.tracked.as_ref()?)))
    }

    #[must_use]
    pub fn title(&self, ticket: &TicketId) -> Option<&str> {
        self.record(ticket).map(|r| r.title.as_str())
    }

    #[must_use]
    pub fn pull_request(&self, ticket: &TicketId) -> Option<&PullRequestRecord> {
        self.record(ticket)?.pull_request.as_ref()
    }

    #[must_use]
    pub fn status(&self, ticket: &TicketId) -> Option<DependencyStatus> {
        self.record(ticket)?.status
    }

    /// When the pass that read the ticket started.
    #[must_use]
    pub fn observed_at(&self, ticket: &TicketId) -> Option<jiff::Timestamp> {
        self.0.get(ticket).map(|o| o.at)
    }
}

#[cfg(test)]
pub(crate) mod tests;
