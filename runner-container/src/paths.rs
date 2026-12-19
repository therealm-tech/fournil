//! Where a run's files are inside its container, as the run image lays it out.

/// The only writable directory of the container, beside `/tmp`.
pub const ROOT: &str = "/fournil";
pub const WORKSPACE: &str = "/fournil/workspace";
pub const ORIGIN: &str = "/fournil/origin.git";
pub const MIRRORS: &str = "/fournil/mirrors";
pub const ENGINE_STATE: &str = "/fournil/engine";
pub const HOME: &str = "/fournil/home";
/// The engine's standard input.
pub const STDIN: &str = "/fournil/stdin";
/// The bundle of the agent's commits, as the container makes it.
pub const BUNDLE: &str = "/fournil/bundle";
/// Where the run image keeps pi's launcher.
pub const PI: &str = "/usr/local/bin/pi";
/// The user the run's processes are, which is no user of the host.
pub const USER: u32 = 65532;
