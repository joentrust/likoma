mod engine;
mod server;

use anyhow::{Context, Result};
use engine::Engine;
use rmcp::{ServiceExt, transport::stdio};
use server::{Attach, PdfServer};

pub(crate) fn serve(endpoint: Option<String>) -> Result<()> {
    let attach = match endpoint {
        Some(endpoint) => Some(Attach {
            endpoint,
            token: std::env::var(crate::bridge::TOKEN_VARIABLE).with_context(|| {
                format!("{} must be set to attach", crate::bridge::TOKEN_VARIABLE)
            })?,
        }),
        None => None,
    };
    let engine = Engine::start()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .context("Could not start the MCP runtime")?;
    runtime.block_on(async move {
        let service = PdfServer::new(engine, attach)
            .serve(stdio())
            .await
            .context("Could not start the MCP server")?;
        service
            .waiting()
            .await
            .context("The MCP server stopped with an error")?;
        Ok(())
    })
}
