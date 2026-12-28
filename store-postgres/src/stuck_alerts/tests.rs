use domain::repo::RepoRef;
use domain::ticket::IssueNumber;

use super::*;

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

fn at(time: &str) -> Timestamp {
    time.parse().unwrap()
}

#[sqlx::test]
async fn knows_no_alert_of_another_ticket(pool: PgPool) {
    let alerts = StuckAlerts::new(pool);
    alerts
        .record(&ticket(1), at("2026-12-13T08:00:00Z"))
        .await
        .unwrap();

    let last = alerts.last(&ticket(2)).await.unwrap();

    assert_eq!(last, None);
}

#[sqlx::test]
async fn keeps_the_latest_alert_of_a_ticket_to_the_millisecond(pool: PgPool) {
    let alerts = StuckAlerts::new(pool);
    let again = at("2026-12-20T08:00:00.123Z");
    alerts
        .record(&ticket(1), at("2026-12-13T08:00:00Z"))
        .await
        .unwrap();
    alerts.record(&ticket(1), again).await.unwrap();

    let last = alerts.last(&ticket(1)).await.unwrap();

    assert_eq!(last, Some(again));
}
