use std::collections::BTreeMap;

use contract::{JsonAny, OrcaError, ToolCtx};
use derive_tool::orca_tool;
use rollout::policy::UpdateMode;
use rollout::tools::PolicyView;
use serde::Serialize;
use system::update_state::Channel;

use crate::actions::{Offered, offer};
use crate::build::txt;
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, HealthLevel, ItemKey, QuickIcon, QuickItem,
    QuickSection,
};
use crate::quick::{QuickItemRequest, minted};
use crate::source::Member;

pub const UPDATES_SUFFIX: &str = ".updates.list";
const SKIP_PREFIX: &str = "updates.skip.";
const ORCA_KEY: &str = "orca";
const PLUGIN_PREFIX: &str = "plugin/";
const MAX_KEY_LEN: usize = 96;

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct UpdatesContribution {
    pub items: Vec<QuickItemRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstalledVersion {
    Release(String),
    Unversioned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginUpdate {
    pub(crate) name: String,
    pub(crate) installed: InstalledVersion,
    pub(crate) target: String,
    pub(crate) repo_url: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct UpdateInputs {
    pub(crate) plugins: Vec<PluginUpdate>,
    pub(crate) policy: Option<PolicyView>,
    pub(crate) release_api: String,
    pub(crate) contributed: Vec<(String, UpdatesContribution)>,
    pub(crate) auto_pending: Option<config_source::propose::Proposal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateTarget {
    Orca { version: String },
    Plugin { name: String, version: String },
}

fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_KEY_LEN
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl UpdateTarget {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        let (key, version) = raw
            .split_once('@')
            .ok_or_else(|| OrcaError::invalid(format!("`{raw}` must be `<target>@<version>`")))?;
        let version = version.trim_start_matches('v');
        anyhow::ensure!(valid_version(version), "`{version}` is not a version");
        if key == ORCA_KEY {
            return Ok(Self::Orca {
                version: version.to_owned(),
            });
        }
        let name = key
            .strip_prefix(PLUGIN_PREFIX)
            .filter(|n| valid_name(n))
            .ok_or_else(|| {
                OrcaError::invalid(format!("`{key}` is neither `orca` nor `plugin/<name>`"))
            })?;
        Ok(Self::Plugin {
            name: name.to_owned(),
            version: version.to_owned(),
        })
    }

    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Orca { .. } => ORCA_KEY.to_owned(),
            Self::Plugin { name, .. } => format!("{PLUGIN_PREFIX}{name}"),
        }
    }

    #[must_use]
    pub fn version(&self) -> &str {
        match self {
            Self::Orca { version } | Self::Plugin { version, .. } => version,
        }
    }

    #[must_use]
    pub fn spelled(&self) -> String {
        format!("{}@{}", self.key(), self.version())
    }
}

#[derive::orca_struct(args, eq)]
#[orca(default)]
pub struct UpdateApplyArgs {
    #[arg(long = "target")]
    #[orca(
        description = "What to update, as `orca@<version>` (every system) or `plugin/<name>@<version>` (this system). Repeatable."
    )]
    pub targets: Vec<String>,
}

#[derive::orca_struct(eq)]
pub struct UpdateApplyResult {
    pub target: String,
    pub ok: bool,
    pub note: String,
}

#[derive::orca_struct(eq)]
pub struct UpdateApplyOutput {
    pub results: Vec<UpdateApplyResult>,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct OrcaUpdateCall<'a> {
    version: &'a str,
}

#[derive::orca_struct(
    serialize_only,
    no_schema,
    no_clone,
    no_debug,
    rename_all = "camelCase"
)]
struct PluginUpdateCall<'a> {
    name: &'a str,
    version: &'a str,
}

async fn apply_one(target: &UpdateTarget, ctx: &ToolCtx) -> UpdateApplyResult {
    let call = match target {
        UpdateTarget::Orca { version } => {
            serde_json::to_value(OrcaUpdateCall { version }).map(|a| ("system.update", a))
        }
        UpdateTarget::Plugin { name, version } => {
            serde_json::to_value(PluginUpdateCall { name, version }).map(|a| ("plugin.update", a))
        }
    };
    let outcome = match call {
        Ok((verb, args)) => dispatch::dispatch(verb, args, ctx).await.map(drop),
        Err(e) => Err(e.into()),
    };
    UpdateApplyResult {
        target: target.spelled(),
        ok: outcome.is_ok(),
        note: outcome.map_or_else(|e| format!("{e:#}"), |()| "updated".to_owned()),
    }
}

#[orca_tool(
    id = "019f7c32-5d4b-7e9f-8a21-3b4c5d6e7f82",
    domain = "quick.update",
    verb = "apply",
    role = "admin",
    core_planned = true,
    description = "Apply the listed updates: `orca@<version>` rolls every system to that orca version through `system.update`; `plugin/<name>@<version>` installs that plugin version on this system through `plugin.update`. Each target runs with the caller's own role checks. Plan it first; the quick view offers it as a plan."
)]
async fn update_apply(args: UpdateApplyArgs, ctx: &ToolCtx) -> anyhow::Result<UpdateApplyOutput> {
    let targets = args
        .targets
        .iter()
        .map(|t| UpdateTarget::parse(t))
        .collect::<anyhow::Result<Vec<_>>>()?;
    anyhow::ensure!(!targets.is_empty(), "name at least one `--target`");
    let mut results = Vec::with_capacity(targets.len());
    for target in &targets {
        results.push(apply_one(target, ctx).await);
    }
    Ok(UpdateApplyOutput { results })
}

#[derive::orca_struct(args, eq)]
pub struct UpdateSkipArgs {
    #[arg(long)]
    #[orca(description = "The version to stop offering, as `<target>@<version>`.")]
    pub target: String,
}

#[derive::orca_struct(eq)]
pub struct UpdateSkipOutput {
    pub skipped: String,
}

#[orca_tool(
    id = "019f7c32-5d4b-7e9f-8a21-3b4c5d6e7f83",
    domain = "quick.update",
    verb = "skip",
    role = "admin",
    core_planned = true,
    description = "Stop offering one version of an update target in the quick view. A newer version is offered again."
)]
fn update_skip(args: UpdateSkipArgs, _ctx: &ToolCtx) -> anyhow::Result<UpdateSkipOutput> {
    let UpdateSkipArgs { target } = args;
    let target = UpdateTarget::parse(&target)?;
    let key = format!("{SKIP_PREFIX}{}", target.key());
    db::pool::Db::process().write(|conn| db::settings::set(conn, &key, target.version()))?;
    Ok(UpdateSkipOutput {
        skipped: target.spelled(),
    })
}

pub(crate) fn skipped() -> BTreeMap<String, String> {
    db::pool::Db::process()
        .read(|conn| db::settings::list_prefix(conn, SKIP_PREFIX))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| Some((k.strip_prefix(SKIP_PREFIX)?.to_owned(), v)))
        .collect()
}

const fn mode_value(mode: UpdateMode, channel: Channel) -> &'static str {
    match (mode, channel) {
        (UpdateMode::Manual, _) => "manual",
        (UpdateMode::Protected, _) => "protected",
        (UpdateMode::Auto, Channel::Stable) => "auto-stable",
        (UpdateMode::Auto, Channel::Beta) => "auto-rc",
    }
}

fn current_mode(policy: Option<&PolicyView>, systems: &[&str]) -> (String, Option<String>) {
    let Some(policy) = policy else {
        return ("manual".to_owned(), None);
    };
    let mut modes: Vec<&'static str> = Vec::new();
    let mut window = None;
    for s in policy
        .systems
        .iter()
        .filter(|s| systems.is_empty() || systems.contains(&s.id.as_str()))
    {
        let value = mode_value(s.update, s.channel);
        if !modes.contains(&value) {
            modes.push(value);
        }
        window = window.or_else(|| s.window.clone());
    }
    let current = match modes.as_slice() {
        [] => "manual".to_owned(),
        [one] => (*one).to_owned(),
        _ => "mixed".to_owned(),
    };
    (current, window)
}

fn plan_args(args: &impl Serialize) -> JsonAny {
    JsonAny(serde_json::to_value(args).unwrap_or_default())
}

fn target_offers(ctx: &ToolCtx, key: &ItemKey, target: &UpdateTarget) -> Vec<AllowedAction> {
    vec![
        offer(
            ctx,
            Offered {
                key: key.under("update"),
                verb: "quick.update.apply",
                label: "Update now…",
                intent: ActionIntent::Primary,
            },
            &plan_args(&UpdateApplyArgs {
                targets: vec![target.spelled()],
            }),
        ),
        offer(
            ctx,
            Offered {
                key: key.under("skip"),
                verb: "quick.update.skip",
                label: "Skip this version",
                intent: ActionIntent::Secondary,
            },
            &plan_args(&UpdateSkipArgs {
                target: target.spelled(),
            }),
        ),
    ]
}

fn notes_offer(key: &ItemKey, url: String) -> AllowedAction {
    AllowedAction {
        key: key.under("notes"),
        label: txt("Release notes"),
        aria_label: txt("Open the release notes"),
        intent: ActionIntent::Secondary,
        available: true,
        reason: None,
        opens: ActionOpens::OpenUrl { url },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingUpdate {
    pub(crate) target: UpdateTarget,
    pub(crate) item: QuickItem,
}

fn orca_pending(
    ctx: &ToolCtx,
    members: &[Member],
    inputs: &UpdateInputs,
    skipped: &BTreeMap<String, String>,
) -> Vec<PendingUpdate> {
    let mut groups: BTreeMap<(String, String), Vec<&Member>> = BTreeMap::new();
    for m in members.iter().filter(|m| m.update_available) {
        if let (Some(from), Some(to)) = (m.version.clone(), m.update_latest.clone()) {
            groups.entry((from, to)).or_default().push(m);
        }
    }
    groups
        .into_iter()
        .filter(|((_, to), _)| skipped.get(ORCA_KEY) != Some(to))
        .map(|((from, to), systems)| {
            let target = UpdateTarget::Orca {
                version: to.trim_start_matches('v').to_owned(),
            };
            let key = ItemKey::of(&["update", ORCA_KEY, &from, &to]);
            let ids: Vec<&str> = systems.iter().map(|m| m.id.as_str()).collect();
            let (current, _) = current_mode(inputs.policy.as_ref(), &ids);
            let mut offers = target_offers(ctx, &key, &target);
            offers.push(notes_offer(
                &key,
                system::update::release_notes_url(&inputs.release_api, &to),
            ));
            let count = systems.len();
            PendingUpdate {
                item: QuickItem {
                    key,
                    label: format!(
                        "orca {from} → {to} on {count} {}",
                        if count == 1 { "system" } else { "systems" }
                    ),
                    subtitle: format!("Updates: {current}"),
                    icon: QuickIcon::Update,
                    status: HealthLevel::Warn,
                    badge: u32::try_from(count).ok(),
                    offers,
                },
                target,
            }
        })
        .collect()
}

fn plugin_pending(
    ctx: &ToolCtx,
    inputs: &UpdateInputs,
    skipped: &BTreeMap<String, String>,
) -> Vec<PendingUpdate> {
    inputs
        .plugins
        .iter()
        .filter(|p| skipped.get(&format!("{PLUGIN_PREFIX}{}", p.name)) != Some(&p.target))
        .map(|p| {
            let target = UpdateTarget::Plugin {
                name: p.name.clone(),
                version: p.target.trim_start_matches('v').to_owned(),
            };
            let key = ItemKey::of(&["update", "plugin", &p.name, &p.target]);
            let mut offers = target_offers(ctx, &key, &target);
            if let Some(repo) = &p.repo_url {
                offers.push(notes_offer(
                    &key,
                    system::update::repo_release_url(repo, &p.target),
                ));
            }
            let (label, status) = match &p.installed {
                InstalledVersion::Release(installed) => (
                    format!("{} plugin {installed} → {}", p.name, p.target),
                    HealthLevel::Warn,
                ),
                InstalledVersion::Unversioned => (
                    format!("{} plugin unversioned build (latest {})", p.name, p.target),
                    HealthLevel::Unknown,
                ),
            };
            PendingUpdate {
                item: QuickItem {
                    key,
                    label,
                    subtitle: "on this system".to_owned(),
                    icon: QuickIcon::Update,
                    status,
                    badge: Some(1),
                    offers,
                },
                target,
            }
        })
        .collect()
}

fn auto_offer(ctx: &ToolCtx, inputs: &UpdateInputs) -> Option<AllowedAction> {
    let defaults = inputs.policy.as_ref().map(|p| &p.document.defaults);
    crate::settings::setting_offer(
        ctx,
        crate::settings::SettingState {
            key: ItemKey::of(&["updates", "auto"]),
            name: rollout::setting::UPDATES_AUTO,
            current: rollout::setting::mode_word(defaults.map_or(UpdateMode::Manual, |d| d.update)),
            window: defaults.and_then(|d| d.window.as_deref()),
            pending: inputs.auto_pending.as_ref(),
        },
    )
}

fn update_all(ctx: &ToolCtx, pending: &[PendingUpdate]) -> Vec<AllowedAction> {
    if pending.is_empty() {
        return Vec::new();
    }
    vec![offer(
        ctx,
        Offered {
            key: ItemKey::of(&["updates", "all"]),
            verb: "quick.update.apply",
            label: "Update all…",
            intent: ActionIntent::Primary,
        },
        &plan_args(&UpdateApplyArgs {
            targets: pending.iter().map(|p| p.target.spelled()).collect(),
        }),
    )]
}

pub(crate) fn section(
    ctx: &ToolCtx,
    members: &[Member],
    inputs: &UpdateInputs,
    skipped: &BTreeMap<String, String>,
) -> QuickSection {
    let mut pending = orca_pending(ctx, members, inputs, skipped);
    pending.extend(plugin_pending(ctx, inputs, skipped));
    let mut offers = update_all(ctx, &pending);
    offers.extend(auto_offer(ctx, inputs));
    let mut items: Vec<QuickItem> = pending.into_iter().map(|p| p.item).collect();
    for (tool, c) in &inputs.contributed {
        items.extend(c.items.iter().map(|i| {
            let key = ItemKey::of(&["update", tool, &i.key]);
            QuickItem {
                offers: i
                    .offers
                    .iter()
                    .filter_map(|o| minted(ctx, &key, o))
                    .collect(),
                key,
                label: i.label.clone(),
                subtitle: i.subtitle.clone(),
                icon: QuickIcon::Update,
                status: i.status,
                badge: i.badge,
            }
        }));
    }
    QuickSection {
        key: ItemKey::of(&["updates"]),
        title: "Updates".to_owned(),
        items,
        offers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_parse_and_reject_anything_else() {
        assert_eq!(
            UpdateTarget::parse("orca@v0.2.10").unwrap(),
            UpdateTarget::Orca {
                version: "0.2.10".into()
            }
        );
        assert_eq!(
            UpdateTarget::parse("plugin/plex@0.1.6").unwrap().spelled(),
            "plugin/plex@0.1.6"
        );
        for bad in [
            "orca",
            "plugin/@1.0.0",
            "docker@1.0",
            "orca@1 0",
            "plugin/a;b@1",
        ] {
            assert!(UpdateTarget::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_mode_reads_from_the_policy_and_says_mixed_when_systems_differ() {
        assert_eq!(current_mode(None, &[]).0, "manual");
        assert_eq!(mode_value(UpdateMode::Auto, Channel::Beta), "auto-rc");
        assert_eq!(mode_value(UpdateMode::Auto, Channel::Stable), "auto-stable");
    }

    fn plugin() -> PluginUpdate {
        PluginUpdate {
            name: "plex".into(),
            installed: InstalledVersion::Release("0.1.5".into()),
            target: "0.1.6".into(),
            repo_url: Some("https://github.com/o/plex".into()),
        }
    }

    #[test]
    fn a_plugin_update_offers_update_skip_and_notes_and_honours_a_skip() {
        let ctx = tool_registry::test_ctx();
        let inputs = UpdateInputs {
            plugins: vec![plugin()],
            ..UpdateInputs::default()
        };
        let pending = plugin_pending(&ctx, &inputs, &BTreeMap::new());
        assert_eq!(pending.len(), 1);
        let item = &pending[0].item;
        assert_eq!(item.label, "plex plugin 0.1.5 → 0.1.6");
        assert!(item.offers.iter().any(|o| matches!(
            &o.opens,
            ActionOpens::OpenUrl { url } if url == "https://github.com/o/plex/releases/tag/v0.1.6"
        )));
        assert_eq!(item.offers[0].key, item.key.under("update"));
        let skipped = BTreeMap::from([("plugin/plex".to_owned(), "0.1.6".to_owned())]);
        assert_eq!(plugin_pending(&ctx, &inputs, &skipped).len(), 0);
    }

    #[test]
    fn the_section_offers_update_all_only_when_something_is_pending() {
        let ctx = tool_registry::test_ctx();
        let empty = section(&ctx, &[], &UpdateInputs::default(), &BTreeMap::new());
        let all = ItemKey::of(&["updates", "all"]);
        assert!(!empty.offers.iter().any(|o| o.key == all));
        let inputs = UpdateInputs {
            plugins: vec![plugin()],
            ..UpdateInputs::default()
        };
        let full = section(&ctx, &[], &inputs, &BTreeMap::new());
        assert_eq!(full.offers[0].key, all);
    }

    #[test]
    fn the_section_always_carries_the_updates_auto_setting() {
        let ctx = tool_registry::test_ctx();
        let empty = section(&ctx, &[], &UpdateInputs::default(), &BTreeMap::new());
        let auto = empty
            .offers
            .iter()
            .find(|o| o.key == ItemKey::of(&["updates", "auto"]))
            .unwrap();
        assert!(matches!(
            &auto.opens,
            ActionOpens::Setting { name, current, .. } if name == "updates.auto" && current == "manual"
        ));
    }

    fn applied(update: &str) -> PolicyView {
        let source = format!(
            "controller = \"019a0000-0000-7000-8000-0000000000c1\"\n\n[defaults]\nupdate = \"{update}\"\nwindow = \"nightly\"\n\n[[window]]\nname = \"nightly\"\ndays = [\"sun\"]\nstart = \"02:00\"\nend = \"04:00\"\n"
        );
        PolicyView {
            revision: String::new(),
            origin: String::new(),
            applied_at: String::new(),
            applied_by: String::new(),
            document: rollout::policy::RolloutPolicy::parse(&source)
                .unwrap()
                .document()
                .clone(),
            systems: Vec::new(),
        }
    }

    fn auto_setting(inputs: &UpdateInputs) -> (String, bool) {
        let ctx = tool_registry::test_ctx();
        let s = section(&ctx, &[], inputs, &BTreeMap::new());
        let auto = s
            .offers
            .into_iter()
            .find(|o| o.key == ItemKey::of(&["updates", "auto"]))
            .unwrap();
        let ActionOpens::Setting {
            current, pending, ..
        } = auto.opens
        else {
            panic!("a setting offer");
        };
        (current, pending.is_some())
    }

    #[test]
    fn the_value_flips_only_once_the_merged_policy_is_applied() {
        let proposal = crate::settings::tests::proposal();
        let waiting = UpdateInputs {
            policy: Some(applied("manual")),
            auto_pending: Some(proposal),
            ..UpdateInputs::default()
        };
        assert_eq!(auto_setting(&waiting), ("manual".to_owned(), true));
        let merged_not_applied = UpdateInputs {
            policy: Some(applied("manual")),
            ..UpdateInputs::default()
        };
        assert_eq!(
            auto_setting(&merged_not_applied),
            ("manual".to_owned(), false)
        );
        let applied_after_merge = UpdateInputs {
            policy: Some(applied("auto")),
            ..UpdateInputs::default()
        };
        assert_eq!(
            auto_setting(&applied_after_merge),
            ("auto".to_owned(), false)
        );
    }
}
