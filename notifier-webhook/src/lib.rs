//! Posts what a person must act on to Slack, Discord and Teams incoming webhooks.

mod message;

use std::future::Future;
use std::time::Duration;

use domain::config::AllowedHosts;
use domain::ports::{PortError, PortResult};
use domain::secret::Secret;
use domain::webhook::ChatKind;
use reqwest::{StatusCode, Url};

pub use crate::message::{Link, Message};

const TIMEOUT: Duration = Duration::from_secs(10);

/// It never says the URL, which grants posting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChatUrlError {
    #[error("not a URL")]
    Malformed,
    #[error("only https:// URLs are allowed")]
    NotHttps,
    #[error("a URL with a user or a password is not allowed")]
    Extra,
    #[error("this is not an address of this chat, and the operator does not allow it")]
    HostNotAllowed,
}

/// `value` as the URL of a webhook of `kind`: `https` to that platform, or to a host the operator
/// allows, so that no workspace has fournil call a service of its network.
///
/// # Errors
///
/// What makes it unsafe to call.
pub fn chat_url(
    kind: ChatKind,
    value: &str,
    allowed: &AllowedHosts,
) -> Result<Secret, ChatUrlError> {
    let url = Url::parse(value.trim()).map_err(|_| ChatUrlError::Malformed)?;
    if url.scheme() != "https" {
        return Err(ChatUrlError::NotHttps);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ChatUrlError::Extra);
    }
    let host = url.host_str().ok_or(ChatUrlError::Malformed)?;
    let port = url.port_or_known_default().ok_or(ChatUrlError::Malformed)?;
    if kind.hosts().allows(host, port) || allowed.allows(host, port) {
        Ok(Secret::new(url.as_str()))
    } else {
        Err(ChatUrlError::HostNotAllowed)
    }
}

/// What became of a post, in words for the workspace's admins: neither the URL nor what the server
/// behind it answered.
#[must_use]
pub fn failure(error: &PortError) -> &'static str {
    match error {
        PortError::Denied(_) | PortError::NotFound(_) => {
            "the chat no longer knows this webhook: it was revoked or deleted"
        }
        PortError::RateLimited { .. } => "the chat asked to slow down",
        PortError::Transient(_) => "the chat did not answer",
        PortError::Other(_) => "the chat refused the message",
    }
}

/// Posts a message to one webhook. It only sends: answers come back through the issue.
#[cfg_attr(feature = "mock", mockall::automock)]
pub trait Chat: Send + Sync {
    /// # Errors
    ///
    /// The platform did not take the message, or did not answer.
    fn post(
        &self,
        kind: ChatKind,
        url: &Secret,
        message: &Message,
    ) -> impl Future<Output = PortResult<()>> + Send;
}

/// Over HTTPS alone, following no redirect.
#[derive(Debug, Clone)]
pub struct ChatPoster {
    client: reqwest::Client,
}

impl ChatPoster {
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new() -> Result<Self, reqwest::Error> {
        Self::on(reqwest::Client::builder().https_only(true))
    }

    fn on(builder: reqwest::ClientBuilder) -> Result<Self, reqwest::Error> {
        let client = builder
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("fournil/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { client })
    }
}

impl Chat for ChatPoster {
    async fn post(&self, kind: ChatKind, url: &Secret, message: &Message) -> PortResult<()> {
        let response = self
            .client
            .post(url.expose())
            .json(&message.payload(kind))
            .send()
            .await
            // The URL is the credential: an error must not carry it into a log.
            .map_err(|e| PortError::Transient(e.without_url().into()))?;
        let status = response.status();
        tracing::debug!(?kind, %status, "webhook answered");
        match status {
            s if s.is_success() => Ok(()),
            StatusCode::TOO_MANY_REQUESTS => Err(PortError::RateLimited {
                retry_after: retry_after(&response),
            }),
            StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::GONE => Err(PortError::Denied(format!(
                "the {kind:?} webhook answered {status}: it was revoked or deleted"
            ))),
            s if s.is_server_error() => Err(PortError::Transient(
                format!("the {kind:?} webhook answered {s}").into(),
            )),
            s => Err(PortError::Other(
                format!("the {kind:?} webhook refused the message with {s}").into(),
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
    use domain::event::{EventKind, Ticket, TicketEscalated};
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn needs_human() -> Message {
        let ticket = Ticket {
            forge: "github.com".into(),
            repository: "acme/shop".into(),
            issue: 42,
        };
        let escalated = TicketEscalated {
            ticket,
            run_id: None,
            reason: "attempts spent".into(),
        };
        Message::of(&EventKind::from(escalated)).unwrap()
    }

    /// Posts over plain HTTP to `server`, which [`ChatPoster::new`] refuses.
    async fn post(kind: ChatKind, server: &MockServer) -> PortResult<()> {
        let url = Secret::new(format!("{}/hook", server.uri()));
        ChatPoster::on(reqwest::Client::builder())
            .unwrap()
            .post(kind, &url, &needs_human())
            .await
    }

    async fn answering(response: ResponseTemplate) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(response)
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

    #[tokio::test]
    async fn posts_to_slack_as_text() {
        let server = expecting(json!({
            "text": "*acme/shop#42 needs a human*\n• attempts spent\n<https://github.com/acme/shop/issues/42|Open the issue>",
        }))
        .await;

        let result = post(ChatKind::Slack, &server).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn posts_to_discord_with_every_mention_turned_off() {
        let server = expecting(json!({
            "content": "**acme/shop\\#42 needs a human**\n- attempts spent\n[Open the issue](<https://github.com/acme/shop/issues/42>)",
            "allowed_mentions": {"parse": []},
        }))
        .await;

        let result = post(ChatKind::Discord, &server).await;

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
                        {"type": "RichTextBlock", "inlines": [{"type": "TextRun", "text": "acme/shop#42 needs a human", "weight": "Bolder"}]},
                        {"type": "RichTextBlock", "inlines": [{"type": "TextRun", "text": "attempts spent", "weight": "Default"}]},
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

        let result = post(ChatKind::Teams, &server).await;

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn reports_a_rate_limit_with_the_delay_the_platform_asks_for() {
        let server = answering(ResponseTemplate::new(429).insert_header("Retry-After", "30")).await;

        let result = post(ChatKind::Slack, &server).await;

        assert!(
            matches!(result, Err(PortError::RateLimited { retry_after: Some(d) }) if d == Duration::from_secs(30)),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn reports_a_deleted_webhook_as_denied() {
        let server = answering(ResponseTemplate::new(404)).await;

        let result = post(ChatKind::Slack, &server).await;

        assert!(matches!(result, Err(PortError::Denied(_))), "{result:?}");
    }

    #[tokio::test]
    async fn reports_a_refused_message_as_an_error_not_worth_retrying() {
        let server = answering(ResponseTemplate::new(400)).await;

        let result = post(ChatKind::Slack, &server).await;

        assert!(matches!(result, Err(PortError::Other(_))), "{result:?}");
    }

    #[tokio::test]
    async fn reports_a_failing_platform_as_transient() {
        let server = answering(ResponseTemplate::new(503)).await;

        let result = post(ChatKind::Slack, &server).await;

        assert!(matches!(result, Err(PortError::Transient(_))), "{result:?}");
    }

    #[tokio::test]
    async fn follows_no_redirect() {
        let elsewhere = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&elsewhere)
            .await;
        let redirect =
            ResponseTemplate::new(307).insert_header("Location", elsewhere.uri().as_str());
        let server = answering(redirect).await;

        let result = post(ChatKind::Slack, &server).await;

        assert!(matches!(result, Err(PortError::Other(_))), "{result:?}");
    }

    #[tokio::test]
    async fn keeps_the_url_out_of_the_error_of_a_server_that_does_not_answer() {
        let url = Secret::new("https://127.0.0.1:1/s3cr3t");

        let result = ChatPoster::new()
            .unwrap()
            .post(ChatKind::Slack, &url, &needs_human())
            .await;

        assert!(!format!("{:?}", result.unwrap_err()).contains("s3cr3t"));
    }

    #[test]
    fn accepts_the_addresses_each_platform_gives() {
        let addresses = [
            (ChatKind::Slack, "https://hooks.slack.com/services/T0/B0/x"),
            (ChatKind::Discord, "https://discord.com/api/webhooks/1/x"),
            (
                ChatKind::Teams,
                "https://0a.1.environment.api.powerplatform.com:443/powerautomate/x?sig=y",
            ),
            (
                ChatKind::Teams,
                "https://prod-1.westeurope.logic.azure.com:443/workflows/x?sig=y",
            ),
        ];

        for (kind, address) in addresses {
            let url = chat_url(kind, address, &AllowedHosts::default());

            assert!(url.is_ok(), "{address}: {url:?}");
        }
    }

    #[test]
    fn refuses_an_address_the_platform_does_not_serve() {
        let addresses = [
            "https://169.254.169.254/latest",
            "https://localhost/hook",
            "https://hooks.slack.com.evil.example/x",
            "https://hooks.slack.com:8443/x",
            "https://discord.com/api/webhooks/1/x",
        ];

        for address in addresses {
            let url = chat_url(ChatKind::Slack, address, &AllowedHosts::default());

            assert_eq!(url.err(), Some(ChatUrlError::HostNotAllowed), "{address}");
        }
    }

    #[test]
    fn accepts_a_chat_of_the_operator_s_own() {
        let allowed = AllowedHosts(vec!["chat.acme.example".to_owned()]);

        let url = chat_url(
            ChatKind::Slack,
            " https://chat.acme.example/hooks/x\n",
            &allowed,
        );

        assert_eq!(url.unwrap().expose(), "https://chat.acme.example/hooks/x");
    }

    #[test]
    fn refuses_a_url_over_plain_http_or_with_a_user() {
        let refused = [
            ("http://hooks.slack.com/x", ChatUrlError::NotHttps),
            ("https://me:pw@hooks.slack.com/x", ChatUrlError::Extra),
            ("hooks.slack.com/x", ChatUrlError::Malformed),
        ];

        for (value, expected) in refused {
            let url = chat_url(ChatKind::Slack, value, &AllowedHosts::default());

            assert_eq!(url.err(), Some(expected), "{value}");
        }
    }
}
