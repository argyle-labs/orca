use anyhow::Result;
use derive_tool::orca_tool;
use system::release_source::ReleaseSource;

#[derive::orca_struct(no_clone)]
pub struct ReleaseSources {
    #[orca(
        description = "Release sources in the order they are tried; a failing one falls through to the next."
    )]
    pub sources: Vec<ReleaseSource>,
}

#[derive::orca_struct(args, copy, eq, default, verbatim)]
pub struct ReleaseSourceListArgs {}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct ReleaseSourceSetArgs {
    #[arg(value_name = "SOURCE", required = true)]
    #[orca(description = "Sources in try order, each `gitea[=URL]` or `github[=URL]`.")]
    pub sources: Vec<ReleaseSource>,
}

fn current() -> Result<ReleaseSources> {
    Ok(ReleaseSources {
        sources: system::release_source::configured()?,
    })
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a34",
    domain = "system",
    verb = "update.source.list",
    description = "List the ordered release sources every system lists and downloads updates from."
)]
pub(crate) fn update_source_list(
    _args: ReleaseSourceListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ReleaseSources> {
    current()
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a35",
    domain = "system",
    verb = "update.source.set",
    description = "Set the ordered release sources, replicated to every system. Updates try each in order and fall through to the next on error; a failed source is skipped for 60 s."
)]
pub(crate) fn update_source_set(
    args: ReleaseSourceSetArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ReleaseSources> {
    if args.sources.is_empty() {
        return Err(crate::commands::invalid_args(
            "give at least one release source",
        ));
    }
    system::release_source::set(args.sources)?;
    current()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sources_set_then_list_in_order() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            tmp.path(),
        )));
        db::with_db_path(tmp.path().join("orca.db"), async {
            let order: Vec<ReleaseSource> =
                vec!["github".parse().unwrap(), "gitea".parse().unwrap()];
            let set = update_source_set(
                ReleaseSourceSetArgs {
                    sources: order.clone(),
                },
                &ctx,
            )
            .unwrap();
            assert_eq!(set.sources, order);
            let listed = update_source_list(ReleaseSourceListArgs {}, &ctx).unwrap();
            assert_eq!(listed.sources, order);
            assert!(update_source_set(ReleaseSourceSetArgs::default(), &ctx).is_err());
        })
        .await;
    }
}
