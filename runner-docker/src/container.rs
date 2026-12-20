//! The container of a run: what the agent gets, and all it gets.

use std::collections::{BTreeMap, HashMap};

use bollard::models::{ContainerCreateBody, HostConfig, HostConfigLogConfig, Mount, MountType};
use domain::run::RunId;
use runner_container::paths::{self, ROOT};

use crate::ContainersConfig;

/// The labels of every run container.
pub const NAME_LABEL: (&str, &str) = ("app.kubernetes.io/name", "fournil");
pub const COMPONENT_LABEL: (&str, &str) = ("app.kubernetes.io/component", "run");
pub const MANAGED_BY_LABEL: (&str, &str) = ("app.kubernetes.io/managed-by", "fournil");
/// The instance of fournil that started the container: the only one that removes it.
pub const INSTANCE_LABEL: &str = "fournil.therealm.tech/instance";
pub const RUN_LABEL: &str = "fournil.therealm.tech/run";

/// The label filters of every run container of `instance`.
#[must_use]
pub fn filters(instance: &str) -> HashMap<String, Vec<String>> {
    let labels = [
        NAME_LABEL,
        COMPONENT_LABEL,
        MANAGED_BY_LABEL,
        (INSTANCE_LABEL, instance),
    ]
    .map(|(k, v)| format!("{k}={v}"))
    .to_vec();
    HashMap::from([("label".to_owned(), labels)])
}

/// The container's name, unique to the instance and the run.
#[must_use]
pub fn name(instance: &str, run: &RunId) -> String {
    format!("{instance}-run-{}", run.0)
}

fn labels(instance: &str, run: &RunId) -> HashMap<String, String> {
    [
        NAME_LABEL,
        COMPONENT_LABEL,
        MANAGED_BY_LABEL,
        (INSTANCE_LABEL, instance),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .chain([(RUN_LABEL.to_owned(), run.0.clone())])
    .collect()
}

/// The run's container: one process that waits for fournil to start the engine in it, on the
/// runs' network, with its own environment, an anonymous volume for its files, no privilege,
/// a read-only root filesystem and bounded resources.
#[must_use]
pub fn container(
    run: &RunId,
    config: &ContainersConfig,
    env: &BTreeMap<String, String>,
) -> ContainerCreateBody {
    let user = format!("{0}:{0}", paths::USER);
    let memory = i64::try_from(config.memory).unwrap_or(i64::MAX);
    ContainerCreateBody {
        image: Some(config.image.clone()),
        // The engine runs in execs fournil starts; this keeps the container up meanwhile, and
        // ends it at the deadline, should fournil lose track of the run: the kernel kills every
        // process of the container with its first. As that first process, `sleep` outlives
        // `kill -1`, which stops everything else.
        cmd: Some(vec![
            "sleep".to_owned(),
            config.deadline.as_secs().to_string(),
        ]),
        entrypoint: Some(Vec::new()),
        user: Some(user),
        working_dir: Some(ROOT.to_owned()),
        env: Some(env.iter().map(|(k, v)| format!("{k}={v}")).collect()),
        labels: Some(labels(&config.instance, run)),
        network_disabled: Some(false),
        host_config: Some(HostConfig {
            network_mode: Some(config.network.clone()),
            privileged: Some(false),
            cap_drop: Some(vec!["ALL".to_owned()]),
            security_opt: Some(vec!["no-new-privileges".to_owned()]),
            readonly_rootfs: Some(true),
            ipc_mode: Some("private".to_owned()),
            init: Some(false),
            memory: Some(memory),
            memory_swap: Some(memory),
            nano_cpus: Some(i64::try_from(config.nano_cpus).unwrap_or(i64::MAX)),
            pids_limit: Some(i64::from(config.pids)),
            runtime: config.runtime.clone(),
            auto_remove: Some(true),
            // The first process's output would reach the engine's log, unbounded on the host's
            // disk; fournil reads none of it.
            log_config: Some(HostConfigLogConfig {
                typ: Some("none".to_owned()),
                config: None,
            }),
            mounts: Some(vec![Mount {
                target: Some(ROOT.to_owned()),
                typ: Some(MountType::VOLUME),
                ..Mount::default()
            }]),
            // A tmpfs counts against the container's memory.
            tmpfs: Some(HashMap::from([(
                "/tmp".to_owned(),
                "rw,exec,nosuid,nodev".to_owned(),
            )])),
            ..HostConfig::default()
        }),
        ..ContainerCreateBody::default()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn config() -> ContainersConfig {
        ContainersConfig::new("fournil", "fournil-runs", "fournil-run:test")
    }

    fn run() -> RunId {
        RunId("0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f".into())
    }

    fn host(body: &ContainerCreateBody) -> &HostConfig {
        body.host_config.as_ref().unwrap()
    }

    #[test]
    fn runs_unprivileged_on_a_read_only_root_filesystem() {
        let body = container(&run(), &config(), &BTreeMap::new());

        let host = host(&body);
        assert_eq!(body.user.as_deref(), Some("65532:65532"));
        assert_eq!(host.privileged, Some(false));
        assert_eq!(host.readonly_rootfs, Some(true));
        assert_eq!(host.cap_drop.as_deref(), Some(&["ALL".to_owned()][..]));
        assert_eq!(
            host.security_opt.as_deref(),
            Some(&["no-new-privileges".to_owned()][..])
        );
    }

    #[test]
    fn mounts_nothing_of_the_host() {
        let body = container(&run(), &config(), &BTreeMap::new());

        let host = host(&body);
        assert_eq!(host.binds, None);
        assert_eq!(host.devices, None);
        let mounts = host.mounts.as_ref().unwrap();
        assert!(
            mounts
                .iter()
                .all(|m| m.typ == Some(MountType::VOLUME) && m.source.is_none()),
            "{mounts:?}"
        );
    }

    #[test]
    fn writes_no_log_on_the_host() {
        let body = container(&run(), &config(), &BTreeMap::new());

        let log = host(&body).log_config.as_ref().unwrap();
        assert_eq!(log.typ.as_deref(), Some("none"));
    }

    #[test]
    fn sits_on_the_runs_network_alone() {
        let body = container(&run(), &config(), &BTreeMap::new());

        assert_eq!(host(&body).network_mode.as_deref(), Some("fournil-runs"));
        assert_eq!(body.networking_config, None);
    }

    #[test]
    fn bounds_memory_cpu_processes_and_time() {
        let config = ContainersConfig {
            memory: 2 << 30,
            nano_cpus: 1_500_000_000,
            pids: 512,
            deadline: Duration::from_hours(2),
            ..config()
        };

        let body = container(&run(), &config, &BTreeMap::new());

        let host = host(&body);
        assert_eq!(
            (
                host.memory,
                host.memory_swap,
                host.nano_cpus,
                host.pids_limit
            ),
            (Some(2 << 30), Some(2 << 30), Some(1_500_000_000), Some(512))
        );
        assert_eq!(body.cmd.unwrap(), ["sleep", "7200"]);
    }

    #[test]
    fn runs_with_the_runtime_the_operator_names() {
        let config = ContainersConfig {
            runtime: Some("runsc".to_owned()),
            ..config()
        };

        let body = container(&run(), &config, &BTreeMap::new());

        assert_eq!(host(&body).runtime.as_deref(), Some("runsc"));
    }

    #[test]
    fn carries_the_labels_of_its_instance_and_its_run() {
        let body = container(&run(), &config(), &BTreeMap::new());

        let labels = body.labels.unwrap();
        assert_eq!(labels["fournil.therealm.tech/instance"], "fournil");
        assert_eq!(
            labels["fournil.therealm.tech/run"],
            "0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f"
        );
    }

    #[test]
    fn takes_the_run_s_environment() {
        let env = BTreeMap::from([("ANTHROPIC_API_KEY".to_owned(), "sk-ant".to_owned())]);

        let body = container(&run(), &config(), &env);

        assert_eq!(body.env.unwrap(), ["ANTHROPIC_API_KEY=sk-ant"]);
    }
}
