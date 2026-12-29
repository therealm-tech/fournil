//! How fournil tells a run's pod started, and deletes it once the run ends.

use std::time::Duration;

use k8s_openapi::api::core::v1::{ContainerStatus, Pod, Secret};
use kube::Api;
use kube::api::DeleteParams;
use tracing::{debug, warn};

use crate::pod;

/// Waiting reasons from which a container does not start on its own. Not
/// `CreateContainerConfigError`, which the pod shows until its Secret, created after it, exists.
const STUCK: &[&str] = &[
    "ErrImagePull",
    "ImagePullBackOff",
    "InvalidImageName",
    "ErrImageNeverPull",
    "CreateContainerError",
    "RunContainerError",
];
/// How many times a pod or a Secret is deleted again after a failure, waiting twice as long
/// each time from a second.
const DELETE_ATTEMPTS: u32 = 6;

/// Whether each of the pod's containers runs.
pub fn running(pod: &Pod) -> bool {
    let wanted = pod.spec.as_ref().map_or(0, |spec| spec.containers.len());
    let statuses = pod.status.iter();
    let running = statuses
        .flat_map(|s| s.container_statuses.iter().flatten())
        .filter(|c| c.state.as_ref().is_some_and(|s| s.running.is_some()));
    wanted > 0 && running.count() == wanted
}

/// Whether the pod waits for its tools image. The relay's container ran, so the engine's image is
/// there; the engine's own state says nothing, for the kubelet reports it once the pull is over.
pub fn lacks_its_tools(pod: &Pod) -> bool {
    let Some(status) = &pod.status else {
        return false;
    };
    let state = |containers: &Option<Vec<ContainerStatus>>, name: &str| {
        let mut containers = containers.iter().flatten();
        containers.find(|c| c.name == name)?.state.clone()
    };
    let relayed = state(&status.init_container_statuses, pod::RELAY)
        .and_then(|s| s.terminated)
        .is_some_and(|t| t.exit_code == 0);
    let up = state(&status.container_statuses, pod::TOOLS).is_some_and(|s| s.running.is_some());
    relayed && !up
}

/// Why a pod will not start.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub reason: String,
    /// Whether its tools container is at fault.
    pub tools: bool,
}

/// Why the pod's containers will not all run, once that is sure.
pub fn failed(pod: &Pod) -> Option<Failure> {
    let status = pod.status.as_ref()?;
    let mut containers = status
        .init_container_statuses
        .iter()
        .chain(&status.container_statuses)
        .flatten();
    let stuck = containers.find_map(|c| {
        let state = c.state.as_ref()?;
        let (reason, message) = if let Some(waiting) = &state.waiting {
            let reason = waiting.reason.as_deref()?;
            STUCK.contains(&reason).then_some(())?;
            (reason, &waiting.message)
        } else {
            let ended = state.terminated.as_ref().filter(|t| t.exit_code != 0)?;
            (ended.reason.as_deref().unwrap_or("Error"), &ended.message)
        };
        Some(Failure {
            reason: format!("{reason}: {}", message.clone().unwrap_or_default()),
            tools: c.name == crate::pod::TOOLS,
        })
    });
    stuck.or_else(|| match status.phase.as_deref() {
        Some(phase @ ("Failed" | "Succeeded")) => Some(Failure {
            reason: format!("{phase}: {}", status.message.clone().unwrap_or_default()),
            tools: false,
        }),
        _ => None,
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

#[cfg(test)]
mod tests {
    use k8s_openapi::api::core::v1::{
        Container, ContainerState, ContainerStateRunning, ContainerStateTerminated,
        ContainerStateWaiting, PodSpec, PodStatus,
    };

    use super::*;

    /// A pod of the engine's container and the tools container, in these states.
    fn pod(engine: ContainerState, tools: ContainerState) -> Pod {
        let status = |name: &str, state| ContainerStatus {
            name: name.to_owned(),
            state: Some(state),
            ..ContainerStatus::default()
        };
        Pod {
            spec: Some(PodSpec {
                containers: vec![Container::default(); 2],
                ..PodSpec::default()
            }),
            status: Some(PodStatus {
                container_statuses: Some(vec![status("pi", engine), status("tools", tools)]),
                ..PodStatus::default()
            }),
            ..Pod::default()
        }
    }

    fn up() -> ContainerState {
        ContainerState {
            running: Some(ContainerStateRunning::default()),
            ..ContainerState::default()
        }
    }

    fn waiting(reason: &str) -> ContainerState {
        ContainerState {
            waiting: Some(ContainerStateWaiting {
                reason: Some(reason.to_owned()),
                message: Some("why".to_owned()),
            }),
            ..ContainerState::default()
        }
    }

    fn ended(exit_code: i32) -> ContainerState {
        ContainerState {
            terminated: Some(ContainerStateTerminated {
                exit_code,
                ..ContainerStateTerminated::default()
            }),
            ..ContainerState::default()
        }
    }

    #[test]
    fn waits_for_the_tools_container_too() {
        let pod = pod(up(), waiting("ContainerCreating"));

        assert!(!running(&pod));
        assert_eq!(failed(&pod), None);
    }

    #[test]
    fn lacks_its_tools_once_the_relay_is_there_and_they_are_not() {
        let with_relay = |relay: ContainerState, tools: ContainerState| {
            let mut pod = pod(waiting("ContainerCreating"), tools);
            pod.status.as_mut().unwrap().init_container_statuses = Some(vec![ContainerStatus {
                name: "relay".to_owned(),
                state: Some(relay),
                ..ContainerStatus::default()
            }]);
            pod
        };
        let late = || waiting("PodInitializing");

        let lacking = [
            with_relay(ended(0), late()),
            with_relay(late(), late()),
            with_relay(ended(0), up()),
        ]
        .each_ref()
        .map(lacks_its_tools);

        assert_eq!(lacking, [true, false, false]);
    }

    #[test]
    fn runs_once_both_containers_do() {
        let pod = pod(up(), up());

        assert!(running(&pod));
    }

    #[test]
    fn blames_the_tools_for_an_image_that_cannot_be_pulled() {
        let pod = pod(up(), waiting("ErrImagePull"));

        let failure = failed(&pod);

        let reason = "ErrImagePull: why".to_owned();
        assert_eq!(
            failure,
            Some(Failure {
                reason,
                tools: true
            })
        );
    }

    #[test]
    fn blames_the_tools_for_a_first_process_that_ends_at_once() {
        let pod = pod(up(), ended(126));

        let failure = failed(&pod);

        assert!(failure.is_some_and(|f| f.tools));
    }
}
