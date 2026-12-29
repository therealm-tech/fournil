//! Where a run's files are inside its containers, as the run image lays them out.

/// The directory the engine's container and the tools container share, at the same path in both:
/// the repository, its workspace, the mirrors and the home of the agent's commands.
pub const ROOT: &str = "/fournil";
pub const WORKSPACE: &str = "/fournil/workspace";
pub const ORIGIN: &str = "/fournil/origin.git";
pub const MIRRORS: &str = "/fournil/mirrors";
/// The home of the agent's commands.
pub const HOME: &str = "/fournil/home";
/// The bundle of the agent's commits, as the tools container makes it.
pub const BUNDLE: &str = "/fournil/bundle";
/// The socket the engine's commands go through to the tools container.
pub const SOCKET: &str = "/fournil/tools.sock";
/// The directory of the engine's container alone: nothing of the agent's commands reaches it.
pub const ENGINE_ROOT: &str = "/fournil-engine";
pub const ENGINE_STATE: &str = "/fournil-engine/state";
pub const ENGINE_HOME: &str = "/fournil-engine/home";
/// The engine's standard input.
pub const STDIN: &str = "/fournil-engine/stdin";
/// Where the run image keeps pi's launcher.
pub const PI: &str = "/usr/local/bin/pi";
/// The relay as the engine's container has it: its first process, and the engine's shell.
/// Nobody but root can read it there, which keeps its processes' variables unreadable too.
pub const RELAY: &str = "/usr/local/bin/fournil-tools";
/// Where the run image keeps the relay for the tools container, which mounts that directory at
/// the same path, read-only.
pub const TOOLS: &str = "/opt/fournil/tools";
pub const TOOLS_RELAY: &str = "/opt/fournil/tools/fournil-tools";
/// The user the run's processes are, which is no user of the host.
pub const USER: u32 = 65532;
