//! `namespace.spec.detail` (formerly `LifecycleService::spec_dump`). Dumps
//! orca's own OpenAPI JSON. Lives in the server crate because the spec is
//! built from `crate::serve::openapi::orca_spec_json()`.

use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SpecDetailReport {
    #[schemars(description = "Orca's own OpenAPI JSON document, pretty-printed.")]
    pub spec: String,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which spec surface `spec.detail` reports. `openapi` (default) dumps orca's own OpenAPI JSON; `graphql` parses a registered `<repo>.graphql` SDL."
)]
pub enum SpecDetailFormat {
    #[default]
    Openapi,
    Graphql,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct SpecDetailArgs {
    #[arg(long, value_enum, default_value = "openapi")]
    #[serde(default)]
    #[orca(description = "Which spec surface to report. Defaults to `openapi`.")]
    pub format: SpecDetailFormat,
    #[arg(long)]
    #[serde(default)]
    #[orca(description = "`format=graphql`: the repo whose `<repo>.graphql` schema to parse.")]
    pub repo: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "`spec.detail` payload — one variant per `format`.")]
pub enum SpecDetailOutput {
    Openapi(SpecDetailReport),
    Graphql(spec::GraphQlInfoData),
}

#[orca_tool(
    domain = "spec",
    verb = "detail",
    description = "Detail for a spec surface. `format=openapi` (default) dumps orca's own OpenAPI JSON document (used by build pipelines that don't want to spin up the HTTP server); `format=graphql` parses a registered `<repo>.graphql` SDL into a structured types/queries/mutations view."
)]
async fn spec_detail(
    args: SpecDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SpecDetailOutput> {
    match args.format {
        SpecDetailFormat::Openapi => {
            let spec = crate::serve::openapi::orca_spec_json();
            Ok(SpecDetailOutput::Openapi(SpecDetailReport {
                spec: serde_json::to_string_pretty(&spec)?,
            }))
        }
        SpecDetailFormat::Graphql => {
            let repo = args
                .repo
                .ok_or_else(|| anyhow::anyhow!("`repo` is required for format=graphql"))?;
            Ok(SpecDetailOutput::Graphql(
                spec::graphql_detail(&repo).await?,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ToolCtx;
    use contract::config::Ports;
    use contract::config::{Config, Model};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn empty_ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/orca-spec-detail-test.db"),
            ports: Ports::default(),
        }))
    }

    #[tokio::test]
    async fn spec_detail_returns_valid_json_openapi_doc() {
        let ctx = empty_ctx();
        let out = spec_detail(SpecDetailArgs::default(), &ctx).await.unwrap();
        let SpecDetailOutput::Openapi(report) = out else {
            panic!("default format should be openapi");
        };
        #[derive(serde::Deserialize)]
        struct Shape {
            openapi: String,
            paths: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
        }
        let v: Shape = serde_json::from_str(&report.spec).unwrap();
        assert!(!v.openapi.is_empty(), "missing openapi field");
        assert!(!v.paths.is_empty(), "missing paths field");
    }
}
