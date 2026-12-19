//! How fournil tells a run's pod started, and deletes it once the run ends.

use std::time::Duration;

use k8s_openapi::api::core::v1::{Pod, Secret};
use kube::Api;
use kube::api::DeleteParams;
use tracing::{debug, warn};

/// Waiting reasons from which a container does not start on its own. Not
/// `CreateContainerConfigError`, which the pod shows until its Secret, created after it, exists.
const STUCK: &[&str] = &[
    "ErrImagePull",
    "ImagePullBackOff",
    "InvalidImageName",
    "ErrImageNeverPull",
    "CreateContainerError",
];
/// How many times a pod or a Secret is deleted again after a failure, waiting twice as long
/// each time from a second.
const DELETE_ATTEMPTS: u32 = 6;

pub fn running(pod: &Pod) -> bool {
    pod.status
        .iter()
        .flat_map(|s| s.container_statuses.iter().flatten())
        .any(|c| c.state.as_ref().is_some_and(|s| s.running.is_some()))
}

/// Why the pod's container will not start, once that is sure.
pub fn failed(pod: &Pod) -> Option<String> {
    let status = pod.status.as_ref()?;
    if let Some(phase @ ("Failed" | "Succeeded")) = status.phase.as_deref() {
        return Some(format!(
            "{phase}: {}",
            status.message.clone().unwrap_or_default()
        ));
    }
    status
        .container_statuses
        .iter()
        .flatten()
        .filter_map(|c| c.state.as_ref()?.waiting.as_ref())
        .find(|w| w.reason.as_deref().is_some_and(|r| STUCK.contains(&r)))
        .map(|w| {
            format!(
                "{}: {}",
                w.reason.clone().unwrap_or_default(),
                w.message.clone().unwrap_or_default()
            )
        })
}

/// Deletes a run's pod and its Secret: when told to, or when dropped first.
pub struct Cleanup {
    pods: Api<Pod>,
    secrets: Api<Secret>,
    name: String,
    armed: bool,
}

impl Cleanup {
    pub fn new(pods: Api<Pod>, secrets: Api<Secret>, name: String) -> Self {
        Self {
            pods,
            secrets,
            name,
            armed: true,
        }
    }
}

impl runner_container::Cleanup for Cleanup {
    async fn delete(mut self) {
        self.armed = false;
        delete(&self.pods, &self.secrets, &self.name).await;
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (pods, secrets, name) = (self.pods.clone(), self.secrets.clone(), self.name.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { delete(&pods, &secrets, &name).await });
        } else {
            warn!(pod = %self.name, "cannot delete the run pod");
        }
    }
}

/// Deletes the pod, then its Secret, which the cluster also deletes with the pod; tries again
/// for a minute when the API fails.
async fn delete(pods: &Api<Pod>, secrets: &Api<Secret>, name: &str) {
    let now = DeleteParams::default().grace_period(0);
    for attempt in 0..DELETE_ATTEMPTS {
        let pod = pods.delete(name, &now).await.map(|_| ());
        let secret = secrets.delete(name, &now).await.map(|_| ());
        let failed: Vec<_> = [pod, secret]
            .into_iter()
            .filter_map(Result::err)
            .filter(|e| !matches!(e, kube::Error::Api(status) if status.code == 404))
            .collect();
        if failed.is_empty() {
            debug!(name, "run pod deleted");
            return;
        }
        warn!(errors = ?failed, name, attempt, "cannot delete the run pod");
        tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
    }
}
