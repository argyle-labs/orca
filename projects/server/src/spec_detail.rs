use derive_tool::orca_tool;

#[derive::orca_struct(verbatim, no_clone)]
pub struct SpecDetailReport {
    #[orca(description = "Orca's own OpenAPI JSON document, pretty-printed.")]
    pub spec: String,
}

#[derive::orca_struct(
    args,
    copy,
    eq,
    default,
    description = "Which spec surface `spec.detail` reports. `openapi` (default) dumps orca's own OpenAPI JSON; `graphql` parses a registered `<repo>.graphql` SDL."
)]
pub enum SpecDetailFormat {
    #[default]
    Openapi,
    Graphql,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct SpecDetailArgs {
    #[arg(long, value_enum, default_value = "openapi")]
    #[orca(default)]
    #[orca(description = "Which spec surface to report. Defaults to `openapi`.")]
    pub format: SpecDetailFormat,
    #[arg(long)]
    #[orca(default)]
    #[orca(description = "`format=graphql`: the repo whose `<repo>.graphql` schema to parse.")]
    pub repo: Option<String>,
}

#[derive::orca_struct(
    verbatim,
    no_clone,
    description = "`spec.detail` payload — one variant per `format`."
)]
#[orca(untagged)]
pub enum SpecDetailOutput {
    Openapi(SpecDetailReport),
    Graphql(spec::GraphQlInfoData),
}

#[orca_tool(
    id = "1db2aa28-5b56-7871-96fe-47a67d3fd2a0",
    domain = "spec",
    verb = "detail",
    description = "Detail for a spec surface. `format=openapi` (default) dumps orca's own OpenAPI JSON document (used by build pipelines that don't want to spin up the HTTP server); `format=graphql` parses a registered `<repo>.graphql` SDL into a structured types/queries/mutations view."
)]
fn spec_detail(args: SpecDetailArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SpecDetailOutput> {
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
            Ok(SpecDetailOutput::Graphql(spec::graphql_detail(
                &spec::SpecsDir::for_ctx(ctx),
                &repo,
            )?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ToolCtx;

    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct SpecShape {
        openapi: String,
        paths: std::collections::BTreeMap<String, Option<serde::de::IgnoredAny>>,
    }

    use contract::config::{Config, Model};
    use contract::config::{DevMode, Ports};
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
            env: contract::config::OrcaEnv::default(),
            dev_mode: DevMode::Off,
        }))
    }

    #[tokio::test]
    async fn spec_detail_returns_valid_json_openapi_doc() {
        let ctx = empty_ctx();
        let out = spec_detail(SpecDetailArgs::default(), &ctx).unwrap();
        let SpecDetailOutput::Openapi(report) = out else {
            panic!("default format should be openapi");
        };
        let v: SpecShape = serde_json::from_str(&report.spec).unwrap();
        assert!(!v.openapi.is_empty(), "missing openapi field");
        assert!(!v.paths.is_empty(), "missing paths field");
    }
}
