use std::time::Duration;

use domain::budget::Usage;
use domain::ports::gateway::{GatewayAccess, ModelGateway};
use domain::ports::{PortError, PortResult};
use domain::run::{RunId, RunModel, Usd};
use domain::secret::Secret;
use reqwest::{StatusCode, Url};

use crate::GatewayError;
use crate::control::POLL;
use crate::wire::{Known, Open, Opened};

/// How long a failed read of a run's usage waits before the next.
const RETRY: Duration = Duration::from_secs(5);

/// `fournil gateway`, driven through its control API.
#[derive(Clone)]
pub struct RemoteGateway {
    client: reqwest::Client,
    url: Url,
    token: Secret,
}

impl RemoteGateway {
    /// The gateway whose control API is at `url`, driven with `token`.
    ///
    /// # Errors
    ///
    /// `url` is not a URL that can hold a path, or the HTTP client cannot be built.
    pub fn new(url: &str, token: Secret) -> Result<Self, GatewayError> {
        let url = Url::parse(url)
            .ok()
            .filter(|url| !url.cannot_be_a_base())
            .ok_or_else(|| GatewayError::ControlUrl(url.to_owned()))?;
        // A read of a run's usage waits up to `POLL`, and closing a run waits for its calls.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(POLL + crate::DRAIN + Duration::from_secs(30))
            .build()
            .map_err(GatewayError::Client)?;
        Ok(Self { client, url, token })
    }

    fn run_url(&self, run: &RunId, usage: bool) -> Url {
        let mut url = self.url.clone();
        {
            let mut segments = url.path_segments_mut().expect("a base URL");
            segments.pop_if_empty().extend(["runs", run.0.as_str()]);
            if usage {
                segments.push("usage");
            }
        }
        url
    }

    /// What the run used, `None` when it did not change, or `Err(None)` once it is closed.
    async fn poll(&self, run: &RunId, known: Usage) -> Result<Option<Usage>, Option<PortError>> {
        let response = self
            .client
            .get(self.run_url(run, true))
            .bearer_auth(self.token.expose())
            .query(&Known {
                tokens: known.tokens.0,
                cost: known.cost.map(|cost| cost.0),
            })
            .send()
            .await
            .map_err(|error| Some(transient(error)))?;
        match response.status() {
            StatusCode::OK => Ok(Some(
                response
                    .json()
                    .await
                    .map_err(|error| Some(transient(error)))?,
            )),
            StatusCode::NO_CONTENT => Ok(None),
            StatusCode::NOT_FOUND => Err(None),
            status => Err(Some(refused(status))),
        }
    }
}

fn transient(error: reqwest::Error) -> PortError {
    PortError::Transient(Box::new(error))
}

fn refused(status: StatusCode) -> PortError {
    match status {
        StatusCode::UNAUTHORIZED => {
            PortError::Denied("the gateway refuses fournil's control token".to_owned())
        }
        StatusCode::NOT_FOUND => PortError::NotFound("the run at the gateway".to_owned()),
        status if status.is_server_error() => {
            PortError::Transient(format!("the gateway answered {status}").into())
        }
        status => PortError::Other(format!("the gateway answered {status}").into()),
    }
}

impl ModelGateway for RemoteGateway {
    async fn open(
        &self,
        run: &RunId,
        model: &RunModel,
        budget: Option<Usd>,
    ) -> PortResult<GatewayAccess> {
        let response = self
            .client
            .put(self.run_url(run, false))
            .bearer_auth(self.token.expose())
            .json(&Open::new(model, budget))
            .send()
            .await
            .map_err(transient)?;
        if response.status() != StatusCode::CREATED {
            return Err(refused(response.status()));
        }
        let opened: Opened = response.json().await.map_err(transient)?;
        Ok(opened.into())
    }

    async fn used(&self, run: &RunId, known: Usage) -> Usage {
        loop {
            match self.poll(run, known).await {
                Ok(Some(usage)) if usage != known => return usage,
                Ok(_) => {}
                Err(None) => return std::future::pending().await,
                Err(Some(error)) => {
                    tracing::warn!(%run, %error, "cannot read what the run used from the gateway");
                    tokio::time::sleep(RETRY).await;
                }
            }
        }
    }

    async fn close(&self, run: &RunId) -> PortResult<Usage> {
        let response = self
            .client
            .delete(self.run_url(run, false))
            .bearer_auth(self.token.expose())
            .send()
            .await
            .map_err(transient)?;
        if response.status() != StatusCode::OK {
            return Err(refused(response.status()));
        }
        response.json().await.map_err(transient)
    }
}
