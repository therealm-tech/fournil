//! Runs an agent's commands in a container apart from its engine's. The engine takes the client
//! for its shell; the client forwards each command, and nothing of its own environment, over a
//! Unix socket the two containers share, to a server that runs it with `bash -c`.

mod client;
mod init;
mod kill;
mod prepare;
mod protocol;
mod server;

pub use client::{UNAVAILABLE, run};
pub use init::{hold, init};
pub use kill::kill_all;
pub use prepare::prepare;
pub use server::serve;
