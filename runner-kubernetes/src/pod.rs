//! The pod of a run and the Secret holding its environment: what its engine and its agent's
//! commands get, and all they get.

use std::collections::BTreeMap;

use domain::run::RunId;
use k8s_openapi::api::core::v1::{
    Capabilities, Container, EmptyDirVolumeSource, EnvVar, EnvVarSource, Pod, PodSecurityContext,
    PodSpec, ResourceRequirements, SeccompProfile, Secret, SecretKeySelector, SecurityContext,
    Volume, VolumeMount,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::OwnerReference;
use kube::api::ObjectMeta;

use runner_container::Variables;
use runner_container::paths::{self, ENGINE_ROOT, ROOT};

use crate::PodsConfig;

/// The user the run's processes are, which is no user of the node.
const USER: i64 = paths::USER as i64;
/// The container of the run's engine.
pub const ENGINE: &str = "pi";
/// The container of its agent's commands.
pub const TOOLS: &str = "tools";
/// The init container that gives the tools container the relay.
pub const RELAY: &str = "relay";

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

/// The key of the Secret that holds the variable `name` of `container`.
fn key(container: &str, name: &str) -> String {
    format!("{container}.{name}")
}

/// The Secret the run's containers take their whole environment from: the engine's credential and
/// its broker token are among the variables, so no value is in the pod's spec. The pod owns it,
/// so that the cluster deletes it with the pod whatever becomes of fournil.
#[must_use]
pub fn secret(owner: &Pod, run: &RunId, variables: &Variables) -> Secret {
    let namespace = owner.metadata.namespace.as_deref().unwrap_or_default();
    let engine = variables.engine.iter().map(|variable| (ENGINE, variable));
    let tools = variables.tools.iter().flatten();
    let data = engine
        .chain(tools.map(|variable| (TOOLS, variable)))
        .map(|(container, (name, value))| (key(container, name), value.clone()))
        .collect();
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
        string_data: Some(data),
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

/// The variables of `container`, each read from the run's Secret: the spec names them alone.
fn env(run: &RunId, container: &str, variables: &BTreeMap<String, String>) -> Vec<EnvVar> {
    variables
        .keys()
        .map(|variable| EnvVar {
            name: variable.clone(),
            value_from: Some(EnvVarSource {
                secret_key_ref: Some(SecretKeySelector {
                    name: name(run),
                    key: key(container, variable),
                    optional: Some(false),
                }),
                ..EnvVarSource::default()
            }),
            ..EnvVar::default()
        })
        .collect()
}

fn confined() -> SecurityContext {
    SecurityContext {
        allow_privilege_escalation: Some(false),
        privileged: Some(false),
        read_only_root_filesystem: Some(true),
        run_as_non_root: Some(true),
        capabilities: Some(Capabilities {
            drop: Some(vec!["ALL".to_owned()]),
            ..Capabilities::default()
        }),
        ..SecurityContext::default()
    }
}

fn read_only(mount: VolumeMount) -> VolumeMount {
    VolumeMount {
        read_only: Some(true),
        ..mount
    }
}

/// The most the engine's container takes next to a tools container, and what it requests: the
/// commands take what the operator gives a run.
fn beside_tools(config: &PodsConfig) -> ResourceRequirements {
    let memory = Quantity(runner_container::ENGINE_MEMORY.to_string());
    let of = |cpu: &str, memory: Quantity| {
        BTreeMap::from([
            ("cpu".to_owned(), Quantity(cpu.to_owned())),
            ("memory".to_owned(), memory),
        ])
    };
    let mut limits = of(&runner_container::ENGINE_CPUS.to_string(), memory);
    if let Some(storage) = &config.storage {
        limits.insert("ephemeral-storage".to_owned(), Quantity(storage.clone()));
    }
    ResourceRequirements {
        requests: Some(of("100m", Quantity("256Mi".to_owned()))),
        limits: Some(limits),
        ..ResourceRequirements::default()
    }
}

fn given(config: &PodsConfig) -> ResourceRequirements {
    ResourceRequirements {
        requests: quantities(&config.requests),
        limits: quantities(&limits(config)),
        ..ResourceRequirements::default()
    }
}

/// The run's pod, with no service account token, no other Secret than its own, no privilege, and
/// read-only root filesystems. Its first container waits for fournil to start the engine in it.
/// With `variables` for one, a second runs the agent's commands in the tools image: the two share
/// the run's files and the pod's network, and neither their processes nor their variables.
#[must_use]
pub fn pod(run: &RunId, config: &PodsConfig, variables: &Variables) -> Pod {
    let container = |name: &str, image: &str, command: Vec<String>| Container {
        name: name.to_owned(),
        image: Some(image.to_owned()),
        command: Some(command),
        working_dir: Some(ROOT.to_owned()),
        security_context: Some(confined()),
        ..Container::default()
    };
    let engine = Container {
        env: Some(env(run, ENGINE, &variables.engine)),
        resources: Some(if variables.tools.is_some() {
            beside_tools(config)
        } else {
            given(config)
        }),
        volume_mounts: Some(vec![
            mount("run", ROOT),
            mount("engine", ENGINE_ROOT),
            mount("tmp", "/tmp"),
        ]),
        ..container(
            ENGINE,
            &config.image,
            runner_container::engine_command(config.deadline),
        )
    };
    let tools = variables.tools.as_ref().map(|variables| Container {
        env: Some(env(run, TOOLS, variables)),
        resources: Some(given(config)),
        volume_mounts: Some(vec![
            mount("run", ROOT),
            read_only(mount("relay", paths::TOOLS)),
            mount("tools-tmp", "/tmp"),
        ]),
        ..container(
            TOOLS,
            &config.tools_image,
            runner_container::tools_command(config.deadline),
        )
    });
    let relay = tools.is_some().then(|| {
        let command = ["cp", paths::TOOLS_RELAY, "/relay/"].map(str::to_owned);
        vec![Container {
            resources: Some(beside_tools(config)),
            volume_mounts: Some(vec![mount("relay", "/relay")]),
            ..container(RELAY, &config.image, command.to_vec())
        }]
    });
    let mut volumes = vec!["run", "engine", "tmp"];
    if tools.is_some() {
        volumes.extend(["relay", "tools-tmp"]);
    }
    Pod {
        metadata: meta(run, &config.namespace),
        spec: Some(PodSpec {
            init_containers: relay,
            containers: std::iter::once(engine).chain(tools).collect(),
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
            volumes: Some(
                volumes
                    .into_iter()
                    .map(|name| empty_dir(name, config.storage.as_ref()))
                    .collect(),
            ),
            ..PodSpec::default()
        }),
        ..Pod::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> PodsConfig {
        PodsConfig::new("fournil-runs", "fournil-run:test", "fournil-tools:test")
    }

    fn run() -> RunId {
        RunId("0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f".into())
    }

    /// The variables of a run whose agent runs commands.
    fn with_tools() -> Variables {
        let variable = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        Variables {
            engine: BTreeMap::from([variable("ANTHROPIC_API_KEY", "sk-ant")]),
            tools: Some(BTreeMap::from([variable("HOME", "/fournil/home")])),
        }
    }

    #[test]
    fn mounts_no_service_account_token() {
        let pod = pod(&run(), &config(), &with_tools());

        let spec = pod.spec.unwrap();
        assert_eq!(spec.automount_service_account_token, Some(false));
        assert_eq!(spec.service_account_name, None);
    }

    #[test]
    fn mounts_no_volume_but_empty_directories() {
        let pod = pod(&run(), &config(), &with_tools());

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
        let pod = pod(&run(), &config(), &with_tools());

        for container in &pod.spec.unwrap().containers {
            assert_eq!(container.env_from, None);
            for variable in container.env.as_ref().unwrap() {
                let secret = variable.value_from.clone().unwrap().secret_key_ref.unwrap();
                assert_eq!(variable.value, None);
                assert_eq!(
                    (secret.name, secret.key),
                    (
                        "fournil-run-0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f".to_owned(),
                        format!("{}.{}", container.name, variable.name)
                    )
                );
            }
        }
    }

    #[test]
    fn gives_the_tools_container_no_variable_of_the_engine_s() {
        let pod = pod(&run(), &config(), &with_tools());

        let tools = &pod.spec.unwrap().containers[1];
        let names: Vec<_> = tools
            .env
            .iter()
            .flatten()
            .map(|v| v.name.as_str())
            .collect();
        assert_eq!((tools.name.as_str(), names), ("tools", vec!["HOME"]));
    }

    #[test]
    fn keeps_the_engine_s_directory_from_the_tools_container() {
        let pod = pod(&run(), &config(), &with_tools());

        let spec = pod.spec.unwrap();
        let mounts = |container: usize| -> Vec<_> {
            let mounts = spec.containers[container].volume_mounts.iter().flatten();
            mounts.map(|m| m.name.as_str()).collect()
        };
        assert_eq!(spec.share_process_namespace, None);
        assert_eq!(mounts(0), ["run", "engine", "tmp"]);
        assert_eq!(mounts(1), ["run", "relay", "tools-tmp"]);
    }

    #[test]
    fn starts_the_engine_alone_for_a_run_without_commands() {
        let config = PodsConfig {
            limits: BTreeMap::from([("memory".to_owned(), "8Gi".to_owned())]),
            ..config()
        };

        let pod = pod(&run(), &config, &Variables::default());

        let spec = pod.spec.unwrap();
        assert_eq!((spec.containers.len(), spec.init_containers), (1, None));
        let limits = spec.containers[0].resources.clone().unwrap().limits;
        assert_eq!(limits.unwrap()["memory"], Quantity("8Gi".into()));
    }

    #[test]
    fn runs_unprivileged_on_a_read_only_root_filesystem() {
        let pod = pod(&run(), &config(), &with_tools());

        let spec = pod.spec.unwrap();
        for container in spec
            .containers
            .iter()
            .chain(spec.init_containers.iter().flatten())
        {
            let context = container.security_context.clone().unwrap();
            assert_eq!(context.allow_privilege_escalation, Some(false));
            assert_eq!(context.read_only_root_filesystem, Some(true));
            assert_eq!(context.capabilities.unwrap().drop.unwrap(), ["ALL"]);
        }
        let pod_context = spec.security_context.unwrap();
        assert_eq!(pod_context.run_as_user, Some(65532));
        assert_eq!(pod_context.run_as_non_root, Some(true));
    }

    #[test]
    fn carries_the_labels_the_network_policies_select() {
        let pod = pod(&run(), &config(), &with_tools());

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
        let variables = with_tools();

        let secret = secret(&pod(&run(), &config(), &variables), &run(), &variables);

        assert_eq!(secret.immutable, Some(true));
        assert_eq!(
            secret.string_data.unwrap()["pi.ANTHROPIC_API_KEY"],
            "sk-ant".to_owned()
        );
    }

    #[test]
    fn is_owned_by_its_pod() {
        let mut owner = pod(&run(), &config(), &with_tools());
        owner.metadata.uid = Some("pod-uid".to_owned());

        let secret = secret(&owner, &run(), &Variables::default());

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

        let pod = pod(&run(), &config, &with_tools());

        let spec = pod.spec.unwrap();
        let limits: Vec<_> = spec
            .volumes
            .unwrap()
            .into_iter()
            .map(|v| v.empty_dir.unwrap().size_limit)
            .collect();
        assert_eq!(limits, vec![Some(Quantity("10Gi".into())); 5]);
        for container in &spec.containers {
            assert_eq!(
                container.resources.clone().unwrap().limits.unwrap()["ephemeral-storage"],
                Quantity("10Gi".into())
            );
        }
        assert_eq!(spec.active_deadline_seconds, Some(24 * 3600));
    }
}
