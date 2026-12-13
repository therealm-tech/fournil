//! `fournil mcp`: ticket creation for the user's own agent, over MCP on stdio.

use domain::config::OperatorConfig;
use mcp::{ServeError, TicketServer};

use crate::forges::{Forges, ForgesError};

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error(transparent)]
    Forges(#[from] ForgesError),
    #[error(transparent)]
    Serve(#[from] ServeError),
}

/// Serves until the client closes the session. Logs go to stderr: stdout carries the session.
///
/// # Errors
///
/// A forge credential that cannot be read, or a session that fails.
pub async fn serve(config: &OperatorConfig) -> Result<(), McpError> {
    let forges = Forges::from_config(config)?;
    mcp::serve_stdio(TicketServer::new(forges, config)).await?;
    Ok(())
}
