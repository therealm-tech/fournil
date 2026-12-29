//! The containers of a run: what its engine and its agent's commands get, and all they get.

use std::collections::{BTreeMap, HashMap};

use bollard::models::{
    ContainerCreateBody, HealthConfig, HostConfig, HostConfigLogConfig, Mount, MountType,
    MountVolumeOptions, VolumeCreateRequest,
};
use domain::run::RunId;
use runner_container::paths::{self, ENGINE_ROOT, ROOT, TOOLS};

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

/// The name of the tools container of the run whose engine's container is `name`.
#[must_use]
pub fn tools_name(name: &str) -> String {
    format!("{name}-tools")
}

/// The volume the two containers of the run share, and the one that holds the relay for its tools
/// container.
#[must_use]
pub fn volumes(name: &str) -> [String; 2] {
    [format!("{name}-files"), format!("{name}-relay")]
}

/// A volume named `name` of the run, removed with it.
#[must_use]
pub fn volume(name: &str, instance: &str, run: &RunId) -> VolumeCreateRequest {
    VolumeCreateRequest {
        name: Some(name.to_owned()),
        labels: Some(labels(instance, run)),
        ..VolumeCreateRequest::default()
    }
}

fn mount(target: &str, volume: Option<&String>, read_only: bool) -> Mount {
    Mount {
        target: Some(target.to_owned()),
        source: volume.cloned(),
        typ: Some(MountType::VOLUME),
        read_only: Some(read_only),
        ..Mount::default()
    }
}

fn variables(env: &BTreeMap<String, String>) -> Vec<String> {
    env.iter().map(|(k, v)| format!("{k}={v}")).collect()
}

/// The container of the run's engine: one process that waits for fournil to start the engine next
/// to it, on the runs' network, with its own environment, no privilege, a read-only root
/// filesystem and bounded resources. Its state is in an anonymous volume of its own; with
/// `tools`, a tools container goes with it, and takes most of the memory
/// and the CPU.
#[must_use]
pub fn engine(
    run: &RunId,
    config: &ContainersConfig,
    env: &BTreeMap<String, String>,
    tools: bool,
) -> ContainerCreateBody {
    let [files, relay] = volumes(&name(&config.instance, run));
    let mut mounts = vec![
        mount(ROOT, Some(&files), false),
        mount(ENGINE_ROOT, None, false),
    ];
    if tools {
        // Docker fills an empty volume with what the image holds there.
        mounts.push(mount(TOOLS, Some(&relay), true));
    }
    let memory = if tools {
        config.memory.min(runner_container::ENGINE_MEMORY)
    } else {
        config.memory
    };
    let nano_cpus = if tools {
        let most = u64::from(runner_container::ENGINE_CPUS) * 1_000_000_000;
        config.nano_cpus.min(most)
    } else {
        config.nano_cpus
    };
    let config = &ContainersConfig {
        memory,
        nano_cpus,
        ..config.clone()
    };
    ContainerCreateBody {
        image: Some(config.image.clone()),
        cmd: Some(runner_container::engine_command(config.deadline)),
        env: Some(variables(env)),
        ..confined(run, config, config.network.clone(), mounts)
    }
}

/// The container where the agent's commands run, from the tools image: as confined as the
/// engine's, whose network it shares and whose processes and variables it does not see.
#[must_use]
pub fn tools(
    run: &RunId,
    config: &ContainersConfig,
    env: &BTreeMap<String, String>,
) -> ContainerCreateBody {
    let engine = name(&config.instance, run);
    let [files, relay] = volumes(&engine);
    // An empty volume takes the owner of the directory it is mounted on, and what the image holds
    // there: neither is for a repository's image to decide.
    let untouched = |mount: Mount| Mount {
        volume_options: Some(MountVolumeOptions {
            no_copy: Some(true),
            ..MountVolumeOptions::default()
        }),
        ..mount
    };
    let mounts = vec![
        untouched(mount(ROOT, Some(&files), false)),
        untouched(mount(TOOLS, Some(&relay), true)),
    ];
    let network = format!("container:{engine}");
    ContainerCreateBody {
        image: Some(config.tools_image.clone()),
        cmd: Some(runner_container::tools_command(config.deadline)),
        env: Some(variables(env)),
        ..confined(run, config, network, mounts)
    }
}

/// What every container of a run is, whatever runs in it.
fn confined(
    run: &RunId,
    config: &ContainersConfig,
    network: String,
    mounts: Vec<Mount>,
) -> ContainerCreateBody {
    let user = format!("{0}:{0}", paths::USER);
    let memory = i64::try_from(config.memory).unwrap_or(i64::MAX);
    ContainerCreateBody {
        // The first process ends at the deadline, should fournil lose track of the run: the kernel
        // kills every process of the container with it.
        entrypoint: Some(Vec::new()),
        user: Some(user),
        working_dir: Some(ROOT.to_owned()),
        labels: Some(labels(&config.instance, run)),
        network_disabled: Some(false),
        // The engine would run the image's own again and again.
        healthcheck: Some(HealthConfig {
            test: Some(vec!["NONE".to_owned()]),
            ..HealthConfig::default()
        }),
        host_config: Some(HostConfig {
            network_mode: Some(network),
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
            mounts: Some(mounts),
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
        ContainersConfig::new(
            "fournil",
            "fournil-runs",
            "fournil-run:test",
            "fournil-tools:test",
        )
    }

    fn run() -> RunId {
        RunId("0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f".into())
    }

    /// The engine's container and the tools container of a run.
    fn both(config: &ContainersConfig) -> [ContainerCreateBody; 2] {
        let env = BTreeMap::new();
        [
            engine(&run(), config, &env, true),
            tools(&run(), config, &env),
        ]
    }

    fn host(body: &ContainerCreateBody) -> &HostConfig {
        body.host_config.as_ref().unwrap()
    }

    #[test]
    fn runs_unprivileged_on_a_read_only_root_filesystem() {
        let bodies = both(&config());

        for body in &bodies {
            let host = host(body);
            assert_eq!(body.user.as_deref(), Some("65532:65532"));
            assert_eq!(host.privileged, Some(false));
            assert_eq!(host.readonly_rootfs, Some(true));
            assert_eq!(host.cap_drop.as_deref(), Some(&["ALL".to_owned()][..]));
            assert_eq!(
                host.security_opt.as_deref(),
                Some(&["no-new-privileges".to_owned()][..])
            );
        }
    }

    #[test]
    fn mounts_nothing_of_the_host() {
        let bodies = both(&config());

        for body in &bodies {
            let host = host(body);
            assert_eq!(host.binds, None);
            assert_eq!(host.devices, None);
            let mounts = host.mounts.as_ref().unwrap();
            assert!(
                mounts.iter().all(|m| m.typ == Some(MountType::VOLUME)),
                "{mounts:?}"
            );
        }
    }

    #[test]
    fn shares_the_run_s_files_with_its_tools_and_not_the_engine_s() {
        let [engine, tools] = both(&config());

        let mounted = |body: &ContainerCreateBody| -> Vec<_> {
            let mounts = host(body).mounts.clone().unwrap();
            mounts
                .into_iter()
                .map(|m| (m.target.unwrap(), m.source, m.read_only.unwrap()))
                .collect()
        };
        let name = name("fournil", &run());
        let files = ("/fournil".to_owned(), Some(format!("{name}-files")), false);
        let relay = (TOOLS.to_owned(), Some(format!("{name}-relay")), true);
        let own = ("/fournil-engine".to_owned(), None, false);
        assert_eq!(mounted(&engine), [files.clone(), own, relay.clone()]);
        assert_eq!(mounted(&tools), [files, relay]);
    }

    #[test]
    fn writes_no_log_on_the_host() {
        let bodies = both(&config());

        for body in &bodies {
            let log = host(body).log_config.as_ref().unwrap();
            assert_eq!(log.typ.as_deref(), Some("none"));
        }
    }

    #[test]
    fn sits_on_the_runs_network_alone() {
        let [engine, tools] = both(&config());

        assert_eq!(host(&engine).network_mode.as_deref(), Some("fournil-runs"));
        assert_eq!(
            host(&tools).network_mode.as_deref(),
            Some("container:fournil-run-0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f")
        );
        assert_eq!(
            (engine.networking_config, tools.networking_config),
            (None, None)
        );
    }

    #[test]
    fn runs_no_health_check_of_an_image() {
        for body in both(&config()) {
            assert_eq!(body.healthcheck.unwrap().test.unwrap(), ["NONE"]);
        }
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

        let [engine, tools] = both(&config);

        for (body, memory, cpus) in [
            (engine, 1 << 30, 1_000_000_000),
            (tools, 2 << 30, 1_500_000_000),
        ] {
            let host = host(&body);
            assert_eq!(
                (
                    host.memory,
                    host.memory_swap,
                    host.nano_cpus,
                    host.pids_limit
                ),
                (Some(memory), Some(memory), Some(cpus), Some(512))
            );
            assert_eq!(body.cmd.unwrap().last().unwrap(), "7200");
        }
    }

    #[test]
    fn gives_an_engine_without_tools_all_the_memory_and_cpu() {
        let body = engine(&run(), &config(), &BTreeMap::new(), false);

        let host = host(&body);
        assert_eq!(
            (host.memory, host.nano_cpus),
            (Some(4 << 30), Some(2_000_000_000))
        );
    }

    #[test]
    fn runs_with_the_runtime_the_operator_names() {
        let config = ContainersConfig {
            runtime: Some("runsc".to_owned()),
            ..config()
        };

        let bodies = both(&config);

        for body in &bodies {
            assert_eq!(host(body).runtime.as_deref(), Some("runsc"));
        }
    }

    #[test]
    fn carries_the_labels_of_its_instance_and_its_run() {
        let bodies = both(&config());

        for body in bodies {
            let labels = body.labels.unwrap();
            assert_eq!(labels["fournil.therealm.tech/instance"], "fournil");
            assert_eq!(
                labels["fournil.therealm.tech/run"],
                "0195f3e4-7b4a-7c2e-9d10-3a5b6c7d8e9f"
            );
        }
    }

    #[test]
    fn takes_the_run_s_environment() {
        let env = BTreeMap::from([("ANTHROPIC_API_KEY".to_owned(), "sk-ant".to_owned())]);

        let body = engine(&run(), &config(), &env, true);

        assert_eq!(body.env.unwrap(), ["ANTHROPIC_API_KEY=sk-ant"]);
    }
}
