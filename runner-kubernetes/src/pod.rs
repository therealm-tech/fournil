//! The pod of a run and the Secret holding its environment: what the agent gets, and all it
//! gets.

use std::collections::BTreeMap;

use domain::run::RunId;
use k8s_openapi::api::core::v1::{
    Capabilities, Container, EmptyDirVolumeSource, EnvFromSource, Pod, PodSecurityContext, PodSpec,
    ResourceRequirements, SeccompProfile, Secret, SecretEnvSource, SecurityContext, Volume,
    VolumeMount,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::OwnerReference;
use kube::api::ObjectMeta;

use crate::PodsConfig;

/// Where the run's directories are, in its pod: the only writable volume, beside `/tmp`.
pub const ROOT: &str = "/fournil";
pub const WORKSPACE: &str = "/fournil/workspace";
pub const ORIGIN: &str = "/fournil/origin.git";
pub const MIRRORS: &str = "/fournil/mirrors";
pub const ENGINE_STATE: &str = "/fournil/engine";
pub const HOME: &str = "/fournil/home";
/// The engine's standard input.
pub const STDIN: &str = "/fournil/stdin";
/// The bundle of the agent's commits, as the pod makes it.
pub const BUNDLE: &str = "/fournil/bundle";
/// Where the run image keeps pi's launcher.
pub const PI: &str = "/usr/local/bin/pi";

/// The user the run's processes are, which is no user of the node.
const USER: i64 = 65532;
const CONTAINER: &str = "run";

/// The labels of every run pod, which the network policies select it by.
pub const NAME_LABEL: (&str, &str) = ("app.kubernetes.io/name", "fournil");
pub const COMPONENT_LABEL: (&str, &str) = ("app.kubernetes.io/component", "run");
pub const MANAGED_BY_LABEL: (&str, &str) = ("app.kubernetes.io/managed-by", "fournil");
pub const RUN_LABEL: &str = "fournil.therealm.tech/run";

/// The label selector of every run pod and Secret.
#[must_use]
pub fn selector() -> String {
    [NAME_LABEL, COMPONENT_LABEL, MANAGED_BY_LABEL]
        .map(|(k, v)| format!("{k}={v}"))
        .join(",")
}

fn labels(run: &RunId) -> BTreeMap<String, String> {
    [NAME_LABEL, COMPONENT_LABEL, MANAGED_BY_LABEL]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .chain([(RUN_LABEL.to_owned(), run.0.clone())])
        .collect()
}

/// The pod's name, and its Secret's: a run id is a UUID, short enough for both.
#[must_use]
pub fn name(run: &RunId) -> String {
    format!("fournil-run-{}", run.0)
}

fn meta(run: &RunId, namespace: &str) -> ObjectMeta {
    ObjectMeta {
        name: Some(name(run)),
        namespace: Some(namespace.to_owned()),
        labels: Some(labels(run)),
        ..ObjectMeta::default()
    }
}

/// The Secret the run's engine takes its whole environment from: its credential and its
/// broker token are among the variables, so none of them is in the pod's spec. The pod owns it,
/// so that the cluster deletes it with the pod whatever becomes of fournil.
#[must_use]
pub fn secret(owner: &Pod, run: &RunId, env: BTreeMap<String, String>) -> Secret {
    let namespace = owner.metadata.namespace.as_deref().unwrap_or_default();
    Secret {
        metadata: ObjectMeta {
            owner_references: Some(vec![OwnerReference {
                api_version: "v1".to_owned(),
                kind: "Pod".to_owned(),
                name: owner.metadata.name.clone().unwrap_or_default(),
                uid: owner.metadata.uid.clone().unwrap_or_default(),
                ..OwnerReference::default()
            }]),
            ..meta(run, namespace)
        },
        immutable: Some(true),
        string_data: Some(env),
        type_: Some("Opaque".to_owned()),
        ..Secret::default()
    }
}

fn quantities(values: &BTreeMap<String, String>) -> Option<BTreeMap<String, Quantity>> {
    (!values.is_empty()).then(|| {
        values
            .iter()
            .map(|(k, v)| (k.clone(), Quantity(v.clone())))
            .collect()
    })
}

/// The container's limits, its ephemeral storage that of the run's files unless set.
fn limits(config: &PodsConfig) -> BTreeMap<String, String> {
    let mut limits = config.limits.clone();
    if let Some(storage) = &config.storage {
        limits
            .entry("ephemeral-storage".to_owned())
            .or_insert_with(|| storage.clone());
    }
    limits
}

fn empty_dir(name: &str, size_limit: Option<&String>) -> Volume {
    Volume {
        name: name.to_owned(),
        empty_dir: Some(EmptyDirVolumeSource {
            size_limit: size_limit.map(|s| Quantity(s.clone())),
            ..EmptyDirVolumeSource::default()
        }),
        ..Volume::default()
    }
}

fn mount(name: &str, path: &str) -> VolumeMount {
    VolumeMount {
        name: name.to_owned(),
        mount_path: path.to_owned(),
        ..VolumeMount::default()
    }
}

/// The run's pod: one container that waits for fournil to start the engine in it, with no
/// service account token, no other Secret than its own, no privilege, and a read-only root
/// filesystem.
#[must_use]
pub fn pod(run: &RunId, config: &PodsConfig) -> Pod {
    let container = Container {
        name: CONTAINER.to_owned(),
        image: Some(config.image.clone()),
        // The engine runs in `exec`s fournil starts; this keeps the pod up meanwhile. As the
        // pod's PID 1, `sleep` outlives `kill -1`, which stops everything else.
        command: Some(vec!["sleep".to_owned(), "infinity".to_owned()]),
        working_dir: Some(ROOT.to_owned()),
        env_from: Some(vec![EnvFromSource {
            secret_ref: Some(SecretEnvSource {
                name: name(run),
                optional: Some(false),
            }),
            ..EnvFromSource::default()
        }]),
        resources: Some(ResourceRequirements {
            requests: quantities(&config.requests),
            limits: quantities(&limits(config)),
            ..ResourceRequirements::default()
        }),
        security_context: Some(SecurityContext {
            allow_privilege_escalation: Some(false),
            privileged: Some(false),
            read_only_root_filesystem: Some(true),
            run_as_non_root: Some(true),
            capabilities: Some(Capabilities {
                drop: Some(vec!["ALL".to_owned()]),
                ..Capabilities::default()
            }),
            ..SecurityContext::default()
        }),
        volume_mounts: Some(vec![mount("run", ROOT), mount("tmp", "/tmp")]),
        ..Container::default()
    };
    Pod {
        metadata: meta(run, &config.namespace),
        spec: Some(PodSpec {
            containers: vec![container],
            restart_policy: Some("Never".to_owned()),
            automount_service_account_token: Some(false),
            enable_service_links: Some(false),
            host_network: Some(false),
            host_pid: Some(false),
            host_ipc: Some(false),
            runtime_class_name: config.runtime_class.clone(),
            termination_grace_period_seconds: Some(0),
            // The kubelet kills the pod past it, should fournil lose track of the run.
            active_deadline_seconds: Some(
                i64::try_from(config.deadline.as_secs()).unwrap_or(i64::MAX),
            ),
            host_users: Some(false),
            security_context: Some(PodSecurityContext {
                run_as_user: Some(USER),
                run_as_group: Some(USER),
                fs_group: Some(USER),
                run_as_non_root: Some(true),
                seccomp_profile: Some(SeccompProfile {
                    type_: "RuntimeDefault".to_owned(),
                    ..SeccompProfile::default()
                }),
                ..PodSecurityContext::default()
            }),
            volumes: Some(vec![
                empty_dir("run", config.storage.as_ref()),
                empty_dir("tmp", config.storage.as_ref()),
            ]),
            ..PodSpec::default()
        }),
        ..Pod::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> PodsConfig {
        PodsConfig::new("fournil-runs", "fournil-run:test")
    }

    fn run() -> RunId {
        RunId("0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f".into())
    }

    #[test]
    fn mounts_no_service_account_token() {
        let pod = pod(&run(), &config());

        let spec = pod.spec.unwrap();
        assert_eq!(spec.automount_service_account_token, Some(false));
        assert_eq!(spec.service_account_name, None);
    }

    #[test]
    fn mounts_no_volume_but_two_empty_directories() {
        let pod = pod(&run(), &config());

        let volumes = pod.spec.unwrap().volumes.unwrap();
        assert!(
            volumes
                .iter()
                .all(|v| v.empty_dir.is_some() && v.secret.is_none() && v.projected.is_none()),
            "{volumes:?}"
        );
    }

    #[test]
    fn takes_its_environment_from_its_own_secret_alone() {
        let pod = pod(&run(), &config());

        let container = &pod.spec.unwrap().containers[0];
        let sources = container.env_from.as_ref().unwrap();
        assert_eq!(container.env, None);
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0].secret_ref.as_ref().unwrap().name,
            "fournil-run-0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f"
        );
    }

    #[test]
    fn runs_unprivileged_on_a_read_only_root_filesystem() {
        let pod = pod(&run(), &config());

        let spec = pod.spec.unwrap();
        let context = spec.containers[0].security_context.clone().unwrap();
        assert_eq!(context.allow_privilege_escalation, Some(false));
        assert_eq!(context.read_only_root_filesystem, Some(true));
        assert_eq!(context.capabilities.unwrap().drop.unwrap(), ["ALL"]);
        let pod_context = spec.security_context.unwrap();
        assert_eq!(pod_context.run_as_user, Some(65532));
        assert_eq!(pod_context.run_as_non_root, Some(true));
    }

    #[test]
    fn carries_the_labels_the_network_policies_select() {
        let pod = pod(&run(), &config());

        let labels = pod.metadata.labels.unwrap();
        assert_eq!(labels["app.kubernetes.io/name"], "fournil");
        assert_eq!(labels["app.kubernetes.io/component"], "run");
        assert_eq!(
            labels["fournil.therealm.tech/run"],
            "0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f"
        );
    }

    #[test]
    fn keeps_the_environment_out_of_the_pod_s_spec() {
        let env = BTreeMap::from([("ANTHROPIC_API_KEY".to_owned(), "sk-ant".to_owned())]);

        let secret = secret(&pod(&run(), &config()), &run(), env);

        assert_eq!(secret.immutable, Some(true));
        assert_eq!(
            secret.string_data.unwrap()["ANTHROPIC_API_KEY"],
            "sk-ant".to_owned()
        );
    }

    #[test]
    fn is_owned_by_its_pod() {
        let mut owner = pod(&run(), &config());
        owner.metadata.uid = Some("pod-uid".to_owned());

        let secret = secret(&owner, &run(), BTreeMap::new());

        let references = secret.metadata.owner_references.unwrap();
        assert_eq!(
            (references[0].kind.as_str(), references[0].uid.as_str()),
            ("Pod", "pod-uid")
        );
    }

    #[test]
    fn bounds_every_directory_and_the_run_s_time() {
        let config = PodsConfig {
            storage: Some("10Gi".to_owned()),
            ..config()
        };

        let pod = pod(&run(), &config);

        let spec = pod.spec.unwrap();
        let limits: Vec<_> = spec
            .volumes
            .unwrap()
            .into_iter()
            .map(|v| v.empty_dir.unwrap().size_limit)
            .collect();
        assert_eq!(
            limits,
            [Some(Quantity("10Gi".into())), Some(Quantity("10Gi".into()))]
        );
        assert_eq!(
            spec.containers[0]
                .resources
                .clone()
                .unwrap()
                .limits
                .unwrap()["ephemeral-storage"],
            Quantity("10Gi".into())
        );
        assert_eq!(spec.active_deadline_seconds, Some(24 * 3600));
    }
}
