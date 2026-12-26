use crate::{OrcaToolDef, ToolCtx};
use anyhow::Result;
use async_trait::async_trait;

#[async_trait]
pub trait OrcaTool: OrcaToolDef {
    async fn run(args: Self::Args, ctx: &ToolCtx) -> Result<Self::Output>;
}
