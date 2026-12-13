//! Posts the events a person must act on to Slack, Discord and Teams incoming webhooks.

mod message;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::config::{ChatKind, Webhook};
use domain::event::{Event, Payload};
use domain::ports::notifier::Notifier;
use domain::ports::{PortError, PortResult};
use domain::repo::ForgeDirectory;
use domain::secret::Secret;
use reqwest::StatusCode;

use crate::message::Message;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("cannot read the webhook URL file {path}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The file's content is a credential: it is never printed, even when invalid.
    #[error("the webhook URL file {path} does not hold an https URL")]
    NotHttps { path: PathBuf },
    #[error("cannot build the HTTP client")]
    Client(#[source] reqwest::Error),
}

/// One chat webhook. Its URL grants posting, so it never prints.
#[derive(Debug, Clone)]
struct Target {
    kind: ChatKind,
    url: Secret,
}

/// Sends each event a person must act on to every configured webhook, best-effort: see
/// [`Notifier`]. It only sends: answers come back through the issue.
#[derive(Debug, Clone)]
pub struct WebhookNotifier {
    client: reqwest::Client,
    targets: Vec<Target>,
    forges: ForgeDirectory,
}

impl WebhookNotifier {
    /// Reads every webhook's URL from its file. Only `https` URLs are accepted, and the client
    /// refuses to follow a redirect or to speak plain HTTP.
    ///
    /// # Errors
    ///
    /// A file that cannot be read or does not hold an `https` URL.
    pub fn load(webhooks: &[Webhook], forges: ForgeDirectory) -> Result<Self, LoadError> {
        let targets = webhooks
            .iter()
            .map(|w| {
                Ok(Target {
                    kind: w.kind,
                    url: read_url(&w.url_file)?,
                })
            })
            .collect::<Result<_, LoadError>>()?;
        let client = client(reqwest::Client::builder().https_only(true))?;
        tracing::debug!(webhooks = webhooks.len(), "webhooks loaded");
        Ok(Self {
            client,
            targets,
            forges,
        })
    }
}

fn read_url(path: &Path) -> Result<Secret, LoadError> {
    let content = std::fs::read_to_string(path).map_err(|source| LoadError::Read {
        path: path.to_owned(),
        source,
    })?;
    let url = content.trim();
    match reqwest::Url::parse(url) {
        Ok(parsed) if parsed.scheme() == "https" => Ok(Secret::new(url)),
        _ => Err(LoadError::NotHttps {
            path: path.to_owned(),
        }),
    }
}

fn client(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, LoadError> {
    builder
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("fournil/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(LoadError::Client)
}

impl Notifier for WebhookNotifier {
    /// Posts to every webhook even when one fails, and reports the first failure: a failed
    /// post is not retried, since the event stays in the log and on the issue.
    async fn notify(&self, event: &Event) -> PortResult<()> {
        let Payload::Known(kind) = &event.payload else {
            tracing::debug!(event_id = %event.id, event_type = event.type_name(), subject = event.subject, correlation_id = event.cause.correlation_id, "skipping an event of a type this notifier does not know");
            return Ok(());
        };
        let Some(message) = Message::of(kind, &self.forges) else {
            tracing::trace!(event_id = %event.id, event_type = event.type_name(), "nothing to notify");
            return Ok(());
        };
        tracing::debug!(event_id = %event.id, event_type = event.type_name(), subject = event.subject, correlation_id = event.cause.correlation_id, "notifying");
        let mut first_error = None;
        for target in &self.targets {
            if let Err(error) = self.post(target, &message).await {
                tracing::warn!(kind = ?target.kind, event_id = %event.id, event_type = event.type_name(), subject = event.subject, correlation_id = event.cause.correlation_id, %error, "webhook post failed, not retried");
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

impl WebhookNotifier {
    async fn post(&self, target: &Target, message: &Message) -> PortResult<()> {
        tracing::debug!(kind = ?target.kind, headline = %message.headline, "posting to webhook");
        let response = self
            .client
            .post(target.url.expose())
            .json(&message.payload(target.kind))
            .send()
            .await
            // The URL is the credential: an error must not carry it into a log.
            .map_err(|e| PortError::Transient(e.without_url().into()))?;
        let status = response.status();
        tracing::debug!(kind = ?target.kind, %status, "webhook answered");
        match status {
            s if s.is_success() => Ok(()),
            StatusCode::TOO_MANY_REQUESTS => Err(PortError::RateLimited {
                retry_after: retry_after(&response),
            }),
            StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::GONE => Err(PortError::Denied(format!(
                "the {:?} webhook answered {status}: it was revoked or deleted",
                target.kind
            ))),
            s if s.is_server_error() => Err(PortError::Transient(
                format!("the {:?} webhook answered {s}", target.kind).into(),
            )),
            s => Err(PortError::Other(
                format!("the {:?} webhook refused the message with {s}", target.kind).into(),
            )),
        }
    }
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let seconds = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use domain::event::{
        AutoMergeEnabled, Cause, EventId, EventKind, NewEvent, Source, Ticket, TicketEscalated,
    };
    use domain::repo::{ForgeId, ForgeKind};
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            forge: "github".into(),
            repository: "acme/shop".into(),
            issue: 42,
        }
    }

    fn event(kind: impl Into<EventKind>) -> Event {
        NewEvent::new(
            Source::Scheduler,
            "2026-12-13T10:00:00Z".parse().unwrap(),
            &Cause::start(),
            kind,
        )
        .stored(EventId::generate())
    }

    fn needs_human() -> Event {
        event(TicketEscalated {
            ticket: ticket(),
            run_id: None,
            reason: "attempts spent".into(),
        })
    }

    async fn never_posted() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        server
    }

    /// A notifier posting over plain HTTP to the test servers, which `load` refuses.
    fn notifier(targets: &[(ChatKind, &MockServer)]) -> WebhookNotifier {
        WebhookNotifier {
            client: client(reqwest::Client::builder()).unwrap(),
            targets: targets
                .iter()
                .map(|(kind, server)| Target {
                    kind: *kind,
                    url: Secret::new(format!("{}/hook", server.uri())),
                })
                .collect(),
            forges: ForgeDirectory::default().with(
                &ForgeId("github".into()),
                ForgeKind::Github,
                "https://github.com",
            ),
        }
    }

    async fn answering(status: u16) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).insert_header("Retry-After", "30"))
            .mount(&server)
            .await;
        server
    }

    async fn expecting(body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/hook"))
            .and(body_json(body))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        server
    }

    fn url_file(dir: &Path, content: &str) -> Webhook {
        let url_file = dir.join("hook");
        std::fs::write(&url_file, content).unwrap();
        Webhook {
            kind: ChatKind::Slack,
            url_file,
        }
    }

    #[tokio::test]
    async fn posts_to_slack_as_text() {
        let server = expecting(json!({
            "text": "*acme/shop#42 needs a human*\n• attempts spent\n<https://github.com/acme/shop/issues/42|Open the issue>",
        }))
        .await;

        let result = notifier(&[(ChatKind::Slack, &server)])
            .notify(&needs_human())
            .await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn posts_to_discord_with_every_mention_turned_off() {
        let server = expecting(json!({
            "content": "**acme/shop\\#42 needs a human**\n- attempts spent\n[Open the issue](<https://github.com/acme/shop/issues/42>)",
            "allowed_mentions": {"parse": []},
        }))
        .await;

        let result = notifier(&[(ChatKind::Discord, &server)])
            .notify(&needs_human())
            .await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn posts_to_teams_as_an_adaptive_card() {
        let server = expecting(json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": {
                    "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                    "type": "AdaptiveCard",
                    "version": "1.4",
                    "body": [
                        {"type": "TextBlock", "text": "acme/shop#42 needs a human", "weight": "Bolder", "wrap": true},
                        {"type": "TextBlock", "text": "attempts spent", "wrap": true},
                    ],
                    "actions": [{
                        "type": "Action.OpenUrl",
                        "title": "Open the issue",
                        "url": "https://github.com/acme/shop/issues/42",
                    }],
                },
            }],
        }))
        .await;

        let result = notifier(&[(ChatKind::Teams, &server)])
            .notify(&needs_human())
            .await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn posts_nothing_about_an_event_no_one_must_act_on() {
        let server = never_posted().await;
        let event = event(AutoMergeEnabled {
            ticket: ticket(),
            pull_request: 7,
        });

        let result = notifier(&[(ChatKind::Slack, &server)]).notify(&event).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn skips_an_event_of_a_type_it_does_not_know() {
        let server = never_posted().await;
        let mut json = serde_json::to_value(needs_human()).unwrap();
        json["type"] = json!("tech.therealm.fournil.ticket.teleported");
        let event: Event = serde_json::from_value(json).unwrap();

        let result = notifier(&[(ChatKind::Slack, &server)]).notify(&event).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn still_posts_to_the_other_webhooks_when_one_fails() {
        let failing = answering(503).await;
        let working = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&working)
            .await;

        let result = notifier(&[(ChatKind::Slack, &failing), (ChatKind::Discord, &working)])
            .notify(&needs_human())
            .await;

        assert!(matches!(result, Err(PortError::Transient(_))), "{result:?}");
    }

    #[tokio::test]
    async fn reports_a_rate_limit_with_the_delay_the_platform_asks_for() {
        let server = answering(429).await;

        let result = notifier(&[(ChatKind::Discord, &server)])
            .notify(&needs_human())
            .await;

        assert!(
            matches!(
                result,
                Err(PortError::RateLimited { retry_after: Some(d) }) if d == Duration::from_secs(30)
            ),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn reports_a_deleted_webhook_as_denied() {
        let server = answering(404).await;

        let result = notifier(&[(ChatKind::Slack, &server)])
            .notify(&needs_human())
            .await;

        assert!(matches!(result, Err(PortError::Denied(_))), "{result:?}");
    }

    #[tokio::test]
    async fn reports_a_refused_message_as_an_error_not_worth_retrying() {
        let server = answering(400).await;

        let result = notifier(&[(ChatKind::Teams, &server)])
            .notify(&needs_human())
            .await;

        assert!(matches!(result, Err(PortError::Other(_))), "{result:?}");
    }

    #[test]
    fn reads_the_webhook_url_from_its_file_without_printing_it() {
        let dir = tempfile::tempdir().unwrap();
        let webhook = url_file(
            dir.path(),
            "https://hooks.slack.com/services/T0/B0/s3cr3t\n",
        );

        let notifier = WebhookNotifier::load(&[webhook], ForgeDirectory::default()).unwrap();

        assert_eq!(
            notifier.targets[0].url.expose(),
            "https://hooks.slack.com/services/T0/B0/s3cr3t"
        );
        assert!(!format!("{notifier:?}").contains("s3cr3t"));
    }

    #[test]
    fn refuses_a_webhook_url_that_is_not_https_without_printing_it() {
        let dir = tempfile::tempdir().unwrap();
        let webhook = url_file(dir.path(), "http://hooks.example/s3cr3t");

        let result = WebhookNotifier::load(&[webhook], ForgeDirectory::default());

        let error = result.unwrap_err();
        assert!(matches!(error, LoadError::NotHttps { .. }), "{error:?}");
        assert!(!error.to_string().contains("s3cr3t"));
    }

    #[test]
    fn refuses_a_missing_webhook_url_file() {
        let webhook = Webhook {
            kind: ChatKind::Teams,
            url_file: "/nonexistent/fournil/hook".into(),
        };

        let result = WebhookNotifier::load(&[webhook], ForgeDirectory::default());

        assert!(matches!(result, Err(LoadError::Read { .. })), "{result:?}");
    }
}
