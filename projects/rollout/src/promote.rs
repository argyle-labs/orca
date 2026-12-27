use anyhow::{Context, Result};
use contract::release_host::{ForgeRelease, ReleaseHost, ReleaseState, SetPrerelease};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive::orca_struct(args)]
#[derive(Debug, Clone)]
pub struct ReleasePromoteArgs {
    #[arg(long)]
    #[schemars(description = "Plain version to promote, e.g. `0.3.1` (leading `v` optional).")]
    pub version: String,
    #[arg(long, value_delimiter = ',')]
    #[serde(default)]
    #[schemars(
        description = "Plugin names whose release of the same version is promoted alongside orca."
    )]
    pub plugins: Vec<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Release host to use. Omit when exactly one is registered.")]
    pub host: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PromoteAction {
    #[schemars(description = "The prerelease flag is cleared; the release ships to stable.")]
    Promote,
    #[schemars(description = "Already stable; nothing changes.")]
    AlreadyStable,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PromoteStep {
    pub artifact: String,
    pub repo_url: String,
    pub tag: String,
    pub action: PromoteAction,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePromoteOutput {
    pub tag: String,
    pub host: String,
    #[schemars(description = "`true` when the steps were applied; `false` for a dry run.")]
    pub applied: bool,
    pub steps: Vec<PromoteStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PromoteTarget {
    artifact: String,
    repo_url: String,
}

fn plain_tag(version: &str) -> Result<String> {
    let v = version.trim().trim_start_matches('v');
    let parts: Vec<&str> = v.split('.').collect();
    let plain = parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        });
    anyhow::ensure!(
        plain,
        contract::OrcaError::invalid(format!("'{version}' is not a plain version X.Y.Z"))
    );
    Ok(format!("v{v}"))
}

fn plan_step(target: &PromoteTarget, state: &ReleaseState) -> Result<PromoteStep> {
    anyhow::ensure!(
        !state.draft,
        "{} {} is an unpublished draft; publish it to beta first",
        target.artifact,
        state.release.tag
    );
    anyhow::ensure!(
        state.assets > 0,
        "{} {} has no assets; its release build has not finished",
        target.artifact,
        state.release.tag
    );
    Ok(PromoteStep {
        artifact: target.artifact.clone(),
        repo_url: target.repo_url.clone(),
        tag: state.release.tag.clone(),
        action: if state.prerelease {
            PromoteAction::Promote
        } else {
            PromoteAction::AlreadyStable
        },
    })
}

async fn promote(
    host: &dyn ReleaseHost,
    tag: &str,
    targets: &[PromoteTarget],
    dry_run: bool,
) -> Result<Vec<PromoteStep>> {
    let mut steps = Vec::with_capacity(targets.len());
    for target in targets {
        let release = ForgeRelease {
            repo_url: target.repo_url.clone(),
            tag: tag.to_owned(),
        };
        let state = host
            .release(release)
            .await
            .with_context(|| format!("read {} {tag}", target.artifact))?;
        steps.push(plan_step(target, &state)?);
    }
    if dry_run {
        return Ok(steps);
    }
    for step in steps.iter().filter(|s| s.action == PromoteAction::Promote) {
        host.set_prerelease(SetPrerelease {
            release: ForgeRelease {
                repo_url: step.repo_url.clone(),
                tag: step.tag.clone(),
            },
            prerelease: false,
        })
        .await
        .with_context(|| format!("promote {} {}", step.artifact, step.tag))?;
    }
    Ok(steps)
}

async fn targets(ctx: &contract::ToolCtx, plugins: &[String]) -> Result<Vec<PromoteTarget>> {
    let mut out = vec![PromoteTarget {
        artifact: "orca".to_owned(),
        repo_url: contract::config::APP_REPO_URL.to_owned(),
    }];
    for name in plugins {
        let entry = system_plugins::plugin_manager::catalog_entry(ctx, name)
            .await
            .with_context(|| format!("plugin `{name}` is not in the plugin registry"))?;
        out.push(PromoteTarget {
            artifact: name.clone(),
            repo_url: entry.repo_url,
        });
    }
    Ok(out)
}

#[orca_tool(
    id = "019b5c3e-6a41-7d2e-9f0b-3c8e1a4d7b62",
    domain = "release",
    verb = "promote",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Promote one plain version from beta to stable by clearing the prerelease flag on its orca release and on the same version of each named plugin, through the registered release host. Nothing rebuilds: stable gets the assets beta already has. Every release must be published with assets before anything changes. `dryRun` returns the plan without changing anything."
)]
async fn release_promote(
    args: ReleasePromoteArgs,
    ctx: &contract::ToolCtx,
) -> Result<ReleasePromoteOutput> {
    let ReleasePromoteArgs {
        version,
        plugins,
        host,
    } = args;
    let tag = plain_tag(&version)?;
    let host = contract::release_host::select_host(host.as_deref())?;
    let targets = targets(ctx, &plugins).await?;
    let steps = promote(host.as_ref(), &tag, &targets, ctx.dry_run()).await?;
    Ok(ReleasePromoteOutput {
        tag,
        host: host.name().to_owned(),
        applied: !ctx.dry_run(),
        steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeHost {
        states: Mutex<Vec<ReleaseState>>,
        flipped: Mutex<Vec<String>>,
    }

    impl FakeHost {
        fn with(states: &[(&str, bool, bool, u32)]) -> Self {
            Self {
                states: Mutex::new(
                    states
                        .iter()
                        .map(|(repo, prerelease, draft, assets)| ReleaseState {
                            release: ForgeRelease {
                                repo_url: (*repo).to_owned(),
                                tag: "v0.3.1".to_owned(),
                            },
                            prerelease: *prerelease,
                            draft: *draft,
                            assets: *assets,
                        })
                        .collect(),
                ),
                flipped: Mutex::default(),
            }
        }
    }

    impl ReleaseHost for FakeHost {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn release(&self, release: ForgeRelease) -> contract::BoxFuture<'_, Result<ReleaseState>> {
            let found = self
                .states
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.release.repo_url == release.repo_url)
                .cloned();
            Box::pin(async move { found.context("no such release") })
        }

        fn set_prerelease(
            &self,
            request: SetPrerelease,
        ) -> contract::BoxFuture<'_, Result<ReleaseState>> {
            self.flipped
                .lock()
                .unwrap()
                .push(request.release.repo_url.clone());
            Box::pin(async move {
                Ok(ReleaseState {
                    release: request.release,
                    prerelease: request.prerelease,
                    draft: false,
                    assets: 1,
                })
            })
        }
    }

    fn targets(repos: &[&str]) -> Vec<PromoteTarget> {
        repos
            .iter()
            .map(|r| PromoteTarget {
                artifact: (*r).to_owned(),
                repo_url: (*r).to_owned(),
            })
            .collect()
    }

    #[tokio::test]
    async fn a_dry_run_plans_without_flipping_anything() {
        let host = FakeHost::with(&[("orca", true, false, 3), ("caddy", false, false, 3)]);
        let steps = promote(&host, "v0.3.1", &targets(&["orca", "caddy"]), true)
            .await
            .unwrap();
        assert_eq!(
            steps.iter().map(|s| s.action).collect::<Vec<_>>(),
            [PromoteAction::Promote, PromoteAction::AlreadyStable]
        );
        assert!(host.flipped.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn apply_flips_only_the_prereleases() {
        let host = FakeHost::with(&[("orca", true, false, 3), ("caddy", false, false, 3)]);
        promote(&host, "v0.3.1", &targets(&["orca", "caddy"]), false)
            .await
            .unwrap();
        assert_eq!(*host.flipped.lock().unwrap(), ["orca"]);
    }

    #[tokio::test]
    async fn a_draft_or_asset_less_release_blocks_the_whole_promotion() {
        for blocker in [("caddy", true, true, 3), ("caddy", true, false, 0)] {
            let host = FakeHost::with(&[("orca", true, false, 3), blocker]);
            let err = promote(&host, "v0.3.1", &targets(&["orca", "caddy"]), false)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("caddy"), "{err}");
            assert!(host.flipped.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn only_plain_versions_are_promoted() {
        assert_eq!(plain_tag("0.3.1").unwrap(), "v0.3.1");
        assert_eq!(plain_tag("v10.0.0").unwrap(), "v10.0.0");
        for bad in ["0.3.1-rc.2", "0.3", "01.2.3", "v", "0.3.x"] {
            assert!(plain_tag(bad).is_err(), "{bad}");
        }
    }
}
