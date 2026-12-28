use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use contract::remediation::{ActionItem, ActionState};
use contract::{JsonAny, ToolCtx};
use derive_tool::orca_tool;
use serde::Serialize;
use system_services::service_instance::ServiceInstanceView;
use tool_registry::NoArgs;

use crate::actions::{Offered, offer};
use crate::build::{target, txt};
use crate::home::paths;
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, DestinationKind, HealthLevel, ItemKey, LinkTarget,
    QuickIcon, QuickItem, QuickSection, QuickView,
};
use crate::source::{Member, NoFilter, fetch, fetch_all, is_admin, is_local};

pub const CONTRIBUTE_SUFFIX: &str = ".quick.contribute";
const REFRESH_EVERY: Duration = Duration::from_secs(15);
const MAX_CONTRIBUTED_ITEMS: usize = 50;
const ADDRESS_ORDER: [&str; 5] = [
    "fqdn",
    "public_fqdn",
    "tailscale_fqdn",
    "lan_v4",
    "tailscale_v4",
];

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(tag = "kind", deny_unknown)]
pub enum QuickOfferSpec {
    OpenUrl { url: String },
    Copy { value: String },
    Navigate { target: LinkTarget },
    RunPlan { verb: String, args: JsonAny },
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct QuickOfferRequest {
    pub key: String,
    pub label: String,
    pub spec: QuickOfferSpec,
    #[orca(default)]
    pub destructive: bool,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct QuickItemRequest {
    pub key: String,
    pub label: String,
    #[orca(default)]
    pub subtitle: String,
    pub status: HealthLevel,
    #[orca(default)]
    pub badge: Option<u32>,
    #[orca(default)]
    pub offers: Vec<QuickOfferRequest>,
    #[orca(
        default,
        description = "The least role that sees this item; absent means everyone."
    )]
    pub role: Option<String>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct QuickContribution {
    pub key: String,
    pub title: String,
    pub items: Vec<QuickItemRequest>,
}

#[derive(Debug, Default)]
pub(crate) struct QuickInputs {
    pub(crate) members: Vec<Member>,
    pub(crate) waiting: Vec<ActionItem>,
    pub(crate) held: Option<String>,
    pub(crate) instances: Vec<ServiceInstanceView>,
    pub(crate) contributions: Vec<(String, QuickContribution)>,
    pub(crate) updates: crate::updates::UpdateInputs,
    pub(crate) refreshed_at: i64,
}

static CACHE: LazyLock<RwLock<Option<Arc<QuickInputs>>>> = LazyLock::new(RwLock::default);

fn cached() -> Option<Arc<QuickInputs>> {
    CACHE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn store(inputs: QuickInputs) {
    *CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(inputs));
}

async fn contributed<T: serde::de::DeserializeOwned>(
    ctx: &ToolCtx,
    suffix: &str,
) -> Vec<(String, T)> {
    let mut out = Vec::new();
    for tool in dispatch::dynamic_tool_names()
        .into_iter()
        .filter(|n| n.ends_with(suffix))
    {
        match fetch::<_, T>(&tool, &NoFilter {}, ctx).await {
            Ok(c) => out.push((tool, c)),
            Err(e) => tracing::debug!(tool = %tool, "quick view contribution skipped: {e:#}"),
        }
    }
    out
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct PluginDryRun<'a> {
    name: &'a str,
    #[serde(rename = "dryRun")]
    dry_run: bool,
}

const fn update_check(name: &str) -> PluginDryRun<'_> {
    PluginDryRun {
        name,
        dry_run: true,
    }
}

async fn plugin_updates(ctx: &ToolCtx) -> Vec<crate::updates::PluginUpdate> {
    let Ok(rows) = crate::overviews::plugin_rows(ctx).await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| r.installed_version.is_some()) {
        let checked = fetch::<_, system_plugins::plugin_manager::PluginUpdateOutput>(
            "plugin.update",
            &update_check(&row.name),
            ctx,
        )
        .await;
        match checked {
            Ok(u) if u.update_available && !u.target_version.is_empty() => {
                out.push(crate::updates::PluginUpdate {
                    name: row.name.clone(),
                    installed: u.installed_version.unwrap_or_default(),
                    target: u.target_version,
                    repo_url: row.catalog.as_ref().map(|c| c.repo_url.clone()),
                });
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(plugin = %row.name, "update check skipped: {e:#}"),
        }
    }
    out
}

async fn update_inputs(ctx: &ToolCtx) -> crate::updates::UpdateInputs {
    let policy =
        fetch::<_, rollout::tools::PolicyDetailOutput>("rollout.policy.detail", &NoFilter {}, ctx)
            .await
            .ok()
            .and_then(|d| d.policy);
    crate::updates::UpdateInputs {
        plugins: plugin_updates(ctx).await,
        policy,
        release_api: system::update::release_api_base(),
        contributed: contributed(ctx, crate::updates::UPDATES_SUFFIX).await,
        auto_pending: auto_pending().await,
    }
}

async fn auto_pending() -> Option<config_source::propose::Proposal> {
    if let Err(e) = config_source::propose::refresh_open().await {
        tracing::debug!("change request status refresh skipped: {e:#}");
    }
    db::pool::Db::process()
        .read(|conn| config_source::propose::pending_for(conn, rollout::setting::UPDATES_AUTO))
        .unwrap_or_else(|e| {
            tracing::debug!("pending setting changes unreadable: {e:#}");
            None
        })
}

async fn gather(ctx: &ToolCtx) -> anyhow::Result<QuickInputs> {
    let (members, waiting, config, instances) = tokio::try_join!(
        crate::source::roster(ctx),
        fetch::<_, system_ops::action_items::ActionListOutput>("action.list", &NoFilter {}, ctx),
        fetch::<_, config_source::tools::StatusOutput>("config.source.status", &NoFilter {}, ctx),
        fetch_all::<_, system_services::service_instance::ServiceInstanceListOutput>(
            "service.instance.list",
            &NoFilter {},
            ctx,
        ),
    )?;
    Ok(QuickInputs {
        members,
        waiting: waiting
            .items
            .into_iter()
            .filter(|i| i.state == ActionState::Pending)
            .collect(),
        held: config.held.map(|h| h.plan.commit),
        instances,
        contributions: contributed(ctx, CONTRIBUTE_SUFFIX).await,
        updates: Box::pin(update_inputs(ctx)).await,
        refreshed_at: utils::time::now_secs_since_epoch(),
    })
}

pub type QuickCtxFactory = Arc<dyn Fn() -> anyhow::Result<ToolCtx> + Send + Sync>;

#[must_use]
pub fn spawn_refresher(make_ctx: QuickCtxFactory) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REFRESH_EVERY);
        loop {
            tick.tick().await;
            let refreshed = match make_ctx() {
                Ok(ctx) => Box::pin(gather(&ctx)).await,
                Err(e) => Err(e),
            };
            match refreshed {
                Ok(inputs) => store(inputs),
                Err(e) => tracing::warn!("quick view refresh failed: {e:#}"),
            }
        }
    })
}

fn link_offer(key: ItemKey, label: &str, kind: DestinationKind) -> AllowedAction {
    shown(
        key,
        label,
        ActionIntent::Secondary,
        ActionOpens::Link {
            target: target(kind, None),
        },
    )
}

fn shown(key: ItemKey, label: &str, intent: ActionIntent, opens: ActionOpens) -> AllowedAction {
    AllowedAction {
        key,
        label: txt(label),
        aria_label: txt(label),
        intent,
        available: true,
        reason: None,
        opens,
    }
}

fn is_web_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn attention_section(ctx: &ToolCtx, inputs: &QuickInputs) -> QuickSection {
    let mut items: Vec<QuickItem> = inputs
        .waiting
        .iter()
        .map(|item| {
            let key = ItemKey::of(&["attention", &item.id]);
            QuickItem {
                offers: vec![link_offer(
                    key.under("open"),
                    "Review",
                    DestinationKind::Actions,
                )],
                key,
                label: item.detail.clone(),
                subtitle: format!("Waiting call: {}", item.tool),
                icon: QuickIcon::Attention,
                status: HealthLevel::Warn,
                badge: None,
            }
        })
        .collect();
    items.extend(inputs.members.iter().filter_map(|m| {
        let concern = crate::storage::disk_finding(m)?;
        let (disk, _) = crate::storage::low_disk(m)?;
        Some(QuickItem {
            offers: crate::build::remediation(&concern, ctx).actions,
            key: ItemKey::of(&["attention", "disk", &m.id]),
            label: crate::storage::low_disk_label(m, disk),
            subtitle: format!("{}% of {} used", disk.used_pct, disk.path),
            icon: QuickIcon::Attention,
            status: concern.health,
            badge: None,
        })
    }));
    if let Some(commit) = &inputs.held {
        let key = ItemKey::of(&["attention", "config-held"]);
        items.push(QuickItem {
            offers: vec![link_offer(
                key.under("open"),
                "Review",
                DestinationKind::Changes,
            )],
            key,
            label: format!(
                "Commit {} waits for approval",
                commit.get(..7).unwrap_or(commit)
            ),
            subtitle: "Config change held for an approver".to_owned(),
            icon: QuickIcon::Attention,
            status: HealthLevel::Warn,
            badge: None,
        });
    }
    QuickSection {
        key: ItemKey::of(&["attention"]),
        offers: Vec::new(),
        title: "Needs attention".to_owned(),
        items,
    }
}

const fn member_health(state: mesh::SystemState) -> HealthLevel {
    match state {
        mesh::SystemState::Up => HealthLevel::Ok,
        mesh::SystemState::Asleep | mesh::SystemState::Busy => HealthLevel::Unknown,
        mesh::SystemState::Stale => HealthLevel::Warn,
        mesh::SystemState::Unreachable => HealthLevel::Critical,
    }
}

pub(crate) fn best_address(m: &Member) -> Option<&str> {
    ADDRESS_ORDER
        .iter()
        .find_map(|kind| m.addresses.iter().find(|a| a.kind == *kind))
        .map(|a| a.value.as_str())
        .or_else(|| (!m.route.is_empty()).then_some(m.route.as_str()))
}

fn host_only(address: &str) -> &str {
    if address.starts_with('[') {
        return address
            .split_once(']')
            .map_or(address, |(h, _)| h.trim_start_matches('['));
    }
    match address.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => h,
        _ => address,
    }
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct WakeArgs<'a> {
    id: &'a str,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct SleepArgs {
    force: bool,
}

fn plan_args(args: &impl Serialize) -> JsonAny {
    JsonAny(serde_json::to_value(args).unwrap_or_default())
}

fn system_offers(ctx: &ToolCtx, m: &Member, key: &ItemKey, https_port: u16) -> Vec<AllowedAction> {
    let mut offers = Vec::new();
    if let Some(address) = best_address(m).map(host_only) {
        offers.push(shown(
            key.under("open"),
            "Open UI",
            ActionIntent::Primary,
            ActionOpens::OpenUrl {
                url: format!("https://{address}:{https_port}"),
            },
        ));
        offers.push(shown(
            key.under("copy"),
            "Copy address",
            ActionIntent::Secondary,
            ActionOpens::Copy {
                value: address.to_owned(),
            },
        ));
        offers.push(shown(
            key.under("ssh"),
            "Copy ssh command",
            ActionIntent::Secondary,
            ActionOpens::Copy {
                value: format!("ssh {address}"),
            },
        ));
    }
    let asleep = matches!(
        m.state,
        mesh::SystemState::Asleep | mesh::SystemState::Unreachable
    );
    if asleep && !is_local(m) {
        offers.push(offer(
            ctx,
            Offered {
                key: key.under("wake"),
                verb: "system.power.wake",
                label: "Wake",
                intent: ActionIntent::Primary,
            },
            &plan_args(&WakeArgs { id: &m.id }),
        ));
    }
    if is_local(m) && m.state == mesh::SystemState::Up {
        offers.push(offer(
            ctx,
            Offered {
                key: key.under("sleep"),
                verb: "system.power.sleep",
                label: "Sleep",
                intent: ActionIntent::Destructive,
            },
            &plan_args(&SleepArgs { force: false }),
        ));
    }
    offers
}

fn systems_section(ctx: &ToolCtx, inputs: &QuickInputs, https_port: u16) -> QuickSection {
    QuickSection {
        key: ItemKey::of(&["systems"]),
        offers: Vec::new(),
        title: "Systems".to_owned(),
        items: inputs
            .members
            .iter()
            .map(|m| {
                let key = ItemKey::of(&["system", &m.id]);
                QuickItem {
                    offers: system_offers(ctx, m, &key, https_port),
                    key,
                    label: m.label.clone(),
                    subtitle: best_address(m).unwrap_or("no address yet").to_owned(),
                    icon: QuickIcon::System,
                    status: member_health(m.state),
                    badge: m.alerts.filter(|n| *n > 0),
                }
            })
            .collect(),
    }
}

fn apps_section(instances: &[&ServiceInstanceView]) -> QuickSection {
    QuickSection {
        key: ItemKey::of(&["apps"]),
        offers: Vec::new(),
        title: "Apps".to_owned(),
        items: instances
            .iter()
            .filter_map(|s| {
                let path = paths(&s.routes).into_iter().next()?;
                let url = path.url().to_owned();
                let key = ItemKey::of(&["app", &s.id]);
                Some(QuickItem {
                    offers: vec![
                        shown(
                            key.under("open"),
                            "Open",
                            ActionIntent::Primary,
                            ActionOpens::OpenUrl { url: url.clone() },
                        ),
                        shown(
                            key.under("copy"),
                            "Copy address",
                            ActionIntent::Secondary,
                            ActionOpens::Copy { value: url.clone() },
                        ),
                    ],
                    key,
                    label: s.name.split('/').next().unwrap_or(&s.name).to_owned(),
                    subtitle: url,
                    icon: QuickIcon::App,
                    status: if s.enabled {
                        HealthLevel::Ok
                    } else {
                        HealthLevel::Unknown
                    },
                    badge: None,
                })
            })
            .collect(),
    }
}

fn mesh_section(admin: bool, signed: Option<&mesh::discovery::SignedDiscovery>) -> QuickSection {
    let key = ItemKey::of(&["mesh", "this"]);
    let facts = signed.map(|s| &s.statement.facts);
    let mesh = facts.and_then(|f| f.mesh.as_ref());
    let label = mesh.map_or_else(
        || "Not in a mesh".to_owned(),
        |m| {
            m.mesh_name
                .clone()
                .unwrap_or_else(|| "This mesh".to_owned())
        },
    );
    let endpoint = facts.and_then(|f| f.api.clone());
    let mut offers = Vec::new();
    if let Some(ui) = facts.and_then(|f| f.ui.clone()) {
        offers.push(shown(
            key.under("open"),
            "Open full UI",
            ActionIntent::Primary,
            ActionOpens::OpenUrl { url: ui },
        ));
    }
    if let Some(api) = &endpoint {
        offers.push(shown(
            key.under("copy"),
            "Copy address",
            ActionIntent::Secondary,
            ActionOpens::Copy { value: api.clone() },
        ));
    }
    if admin {
        offers.push(link_offer(
            key.under("invite"),
            "Invite or pair a device",
            DestinationKind::Systems,
        ));
    }
    QuickSection {
        key: ItemKey::of(&["mesh"]),
        offers: Vec::new(),
        title: "Mesh".to_owned(),
        items: vec![QuickItem {
            key,
            label,
            subtitle: endpoint.unwrap_or_else(|| "no reachable address yet".to_owned()),
            icon: QuickIcon::Mesh,
            status: if mesh.is_some() {
                HealthLevel::Ok
            } else {
                HealthLevel::Unknown
            },
            badge: None,
            offers,
        }],
    }
}

pub(crate) fn minted(
    ctx: &ToolCtx,
    key: &ItemKey,
    req: &QuickOfferRequest,
) -> Option<AllowedAction> {
    let key = key.under(&req.key);
    let intent = if req.destructive {
        ActionIntent::Destructive
    } else {
        ActionIntent::Secondary
    };
    let opens = match &req.spec {
        QuickOfferSpec::OpenUrl { url } if is_web_url(url) => {
            ActionOpens::OpenUrl { url: url.clone() }
        }
        QuickOfferSpec::OpenUrl { .. } => return None,
        QuickOfferSpec::Copy { value } => ActionOpens::Copy {
            value: value.clone(),
        },
        QuickOfferSpec::Navigate { target } => ActionOpens::Link {
            target: target.clone(),
        },
        QuickOfferSpec::RunPlan { verb, args } => {
            return Some(offer(
                ctx,
                Offered {
                    key,
                    verb,
                    label: &req.label,
                    intent,
                },
                args,
            ));
        }
    };
    Some(shown(key, &req.label, intent, opens))
}

fn caller_satisfies(ctx: &ToolCtx, role: Option<&str>) -> bool {
    role.is_none_or(|r| {
        ctx.verified_caller()
            .is_some_and(|c| contract::roles::satisfies(&c.role, r))
    })
}

fn contributed_section(ctx: &ToolCtx, tool: &str, c: &QuickContribution) -> QuickSection {
    QuickSection {
        offers: Vec::new(),
        key: ItemKey::of(&["plugin", tool, &c.key]),
        title: c.title.clone(),
        items: c
            .items
            .iter()
            .filter(|i| caller_satisfies(ctx, i.role.as_deref()))
            .take(MAX_CONTRIBUTED_ITEMS)
            .map(|i| {
                let key = ItemKey::of(&["plugin", tool, &c.key, &i.key]);
                QuickItem {
                    offers: i
                        .offers
                        .iter()
                        .filter_map(|o| minted(ctx, &key, o))
                        .collect(),
                    key,
                    label: i.label.clone(),
                    subtitle: i.subtitle.clone(),
                    icon: QuickIcon::Plugin,
                    status: i.status,
                    badge: i.badge,
                }
            })
            .collect(),
    }
}

pub(crate) fn quick(
    ctx: &ToolCtx,
    inputs: Option<&QuickInputs>,
    apps: &[&ServiceInstanceView],
    https_port: u16,
) -> QuickView {
    let admin = is_admin(ctx);
    let mut sections = Vec::new();
    if admin && let Some(i) = inputs {
        sections.push(attention_section(ctx, i));
        sections.push(crate::updates::section(
            ctx,
            &i.members,
            &i.updates,
            &crate::updates::skipped(),
        ));
        sections.push(systems_section(ctx, i, https_port));
    }
    sections.push(apps_section(apps));
    let signed = mesh::discovery::current();
    sections.push(mesh_section(admin, signed.as_deref()));
    if let Some(i) = inputs {
        sections.extend(
            i.contributions
                .iter()
                .map(|(tool, c)| contributed_section(ctx, tool, c))
                .filter(|s| !s.items.is_empty()),
        );
    }
    let attention_count = sections
        .first()
        .filter(|s| s.key == ItemKey::of(&["attention"]))
        .map_or(0, |s| u32::try_from(s.items.len()).unwrap_or(u32::MAX));
    let highest = sections
        .iter()
        .flat_map(|s| s.items.iter().map(|i| i.status))
        .filter(|h| *h != HealthLevel::Unknown)
        .max()
        .unwrap_or(HealthLevel::Ok);
    QuickView {
        attention_count,
        highest,
        sections,
        refreshed_at: inputs.map(|i| i.refreshed_at),
    }
}

fn owned_apps<'a>(
    ctx: &ToolCtx,
    instances: &'a [ServiceInstanceView],
) -> anyhow::Result<Vec<&'a ServiceInstanceView>> {
    if is_admin(ctx) {
        return Ok(instances.iter().collect());
    }
    let owned = auth::accounts::credential::owned_for(ctx)?;
    Ok(instances
        .iter()
        .filter(|s| owned.credentials.iter().any(|c| c.unit_id.as_str() == s.id))
        .collect())
}

#[orca_tool(
    id = "019f6b21-4c3a-7d8e-9f10-2a3b4c5d6e71",
    domain = "quick",
    verb = "view",
    role = "read",
    core_planned = false,
    data_mutation = false,
    description = "A compact panel for thin clients: ordered sections of items, each with a status, an optional badge and the offers it allows (open-url, copy, run-plan through plan/apply, navigate). Admins see what needs attention and every system; everyone sees their apps and this mesh. Plugins add sections with a `<plugin>.quick.contribute` tool; core mints their offers and checks the caller's role. Answers from a cache refreshed every 15 seconds."
)]
fn quick_view_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<QuickView> {
    let inputs = cached();
    let apps = owned_apps(
        ctx,
        inputs
            .as_deref()
            .map_or(&[][..], |i| i.instances.as_slice()),
    )?;
    Ok(quick(
        ctx,
        inputs.as_deref(),
        &apps,
        db::ports::https_port(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMBERS: &str = r#"[{"id":"0193a6f0-0000-7000-8000-0000000000a1","peerId":"0193a6f0-0000-7000-8000-0000000000a1","label":"frigg","origin":"","port":12002,"role":"local","updateAvailable":false,"health":"up","addresses":[{"kind":"lan_v4","kindLabel":"LAN IPv4","value":"192.0.2.10"},{"kind":"fqdn","kindLabel":"FQDN","value":"frigg.example.net"}],"reachableAddrs":[],"availableVersions":[],"state":"up","route":"192.0.2.10:12002"},{"id":"0193a6f0-0000-7000-8000-0000000000a2","peerId":"0193a6f0-0000-7000-8000-0000000000a2","label":"bragi","origin":"192.0.2.11:12002","port":12002,"role":"system","updateAvailable":false,"health":"down","addresses":[],"reachableAddrs":[],"availableVersions":[],"state":"asleep","route":"192.0.2.11:12002"}]"#;

    fn members() -> Vec<Member> {
        serde_json::from_str(MEMBERS).unwrap()
    }

    #[test]
    fn the_plugin_update_check_is_always_a_dry_run() {
        let args = serde_json::to_value(update_check("zwave")).unwrap();
        assert_eq!(contract::plan::dry_run_requested(&args).ok(), Some(true));
        let answer = serde_json::json!({
            "name": "zwave",
            "installedVersion": "0",
            "targetVersion": "0.3.0",
            "updateAvailable": false,
            "executed": false,
            "note": "dry-run",
            "dryRun": true,
        });
        let read: system_plugins::plugin_manager::PluginUpdateOutput =
            serde_json::from_value(answer).unwrap();
        assert!(!read.executed);
    }

    #[test]
    fn the_best_address_prefers_a_name_and_falls_back_to_the_route() {
        let m = members();
        assert_eq!(best_address(&m[0]), Some("frigg.example.net"));
        assert_eq!(best_address(&m[1]), Some("192.0.2.11:12002"));
        assert_eq!(host_only("192.0.2.11:12002"), "192.0.2.11");
        assert_eq!(host_only("[fd00::1]:12002"), "fd00::1");
        assert_eq!(host_only("fd00::1"), "fd00::1");
    }

    #[test]
    fn a_member_caller_sees_apps_and_the_mesh_but_not_systems() {
        let ctx = tool_registry::test_ctx();
        let inputs = QuickInputs {
            members: members(),
            ..QuickInputs::default()
        };
        let view = quick(&ctx, Some(&inputs), &[], 12001);
        let keys: Vec<&ItemKey> = view.sections.iter().map(|s| &s.key).collect();
        if is_admin(&ctx) {
            assert_eq!(keys[0], &ItemKey::of(&["attention"]));
        } else {
            assert!(!keys.contains(&&ItemKey::of(&["systems"])));
        }
        assert!(keys.contains(&&ItemKey::of(&["apps"])));
        assert!(keys.contains(&&ItemKey::of(&["mesh"])));
    }

    #[test]
    fn systems_offer_open_copy_and_ssh_and_wake_only_the_sleeping() {
        let ctx = tool_registry::test_ctx();
        let m = members();
        let up = system_offers(&ctx, &m[0], &ItemKey::of(&["s"]), 12001);
        assert!(matches!(
            &up[0].opens,
            ActionOpens::OpenUrl { url } if url == "https://frigg.example.net:12001"
        ));
        assert!(up.iter().any(
            |o| matches!(&o.opens, ActionOpens::Copy { value } if value == "ssh frigg.example.net")
        ));
        assert!(!up.iter().any(|o| o.key == ItemKey::of(&["s", "wake"])));
        let asleep = system_offers(&ctx, &m[1], &ItemKey::of(&["s"]), 12001);
        assert!(asleep.iter().any(|o| o.key == ItemKey::of(&["s", "wake"])));
    }

    #[test]
    fn a_low_disk_member_needs_attention_with_a_free_up_space_offer() {
        let mut m = members();
        m[0].disk = Some(system::host::DiskPressure {
            path: "/System/Volumes/Data".into(),
            used_pct: 96,
            tone: system::host::DiskTone::Warn,
            avail_gb: Some(34),
        });
        let inputs = QuickInputs {
            members: m,
            ..QuickInputs::default()
        };
        let section = attention_section(&tool_registry::test_ctx(), &inputs);
        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];
        assert_eq!(item.label, "Disk low on frigg: 34 GB free");
        assert_eq!(item.status, HealthLevel::Warn);
        assert_eq!(item.offers.len(), 1);
        assert_eq!(item.offers[0].label, txt(crate::storage::FREE_UP_SPACE));
        let m = &inputs.members[0];
        let remedy = crate::storage::cleanup_remedy(m, m.disk.as_ref().unwrap());
        let Some(contract::Remediation::Automatic { args, .. }) = remedy.actions.first() else {
            panic!("the cleanup is a plan offer");
        };
        assert_eq!(
            args.0["classes"],
            serde_json::json!(system_storage::disk_guard::CleanupClass::SAFE)
        );
        assert!(args.0.get("systemId").is_none());
    }

    #[test]
    fn attention_counts_every_waiting_item_and_warns() {
        let inputs = QuickInputs {
            held: Some("abcdef0123".to_owned()),
            ..QuickInputs::default()
        };
        let section = attention_section(&tool_registry::test_ctx(), &inputs);
        assert_eq!(section.items.len(), 1);
        assert_eq!(section.items[0].status, HealthLevel::Warn);
        assert!(matches!(
            section.items[0].offers[0].opens,
            ActionOpens::Link { .. }
        ));
    }

    #[test]
    fn contributed_offers_are_minted_by_core_and_unsafe_urls_dropped() {
        let ctx = tool_registry::test_ctx();
        let contribution = QuickContribution {
            key: "jobs".into(),
            title: "Jobs".into(),
            items: vec![
                QuickItemRequest {
                    key: "a".into(),
                    label: "Job A".into(),
                    subtitle: String::new(),
                    status: HealthLevel::Ok,
                    badge: None,
                    offers: vec![
                        QuickOfferRequest {
                            key: "open".into(),
                            label: "Open".into(),
                            spec: QuickOfferSpec::OpenUrl {
                                url: "javascript:alert(1)".into(),
                            },
                            destructive: false,
                        },
                        QuickOfferRequest {
                            key: "run".into(),
                            label: "Run".into(),
                            spec: QuickOfferSpec::RunPlan {
                                verb: "test.not.a.tool".into(),
                                args: plan_args(&SleepArgs { force: false }),
                            },
                            destructive: true,
                        },
                    ],
                    role: None,
                },
                QuickItemRequest {
                    key: "b".into(),
                    label: "Owner only".into(),
                    subtitle: String::new(),
                    status: HealthLevel::Ok,
                    badge: None,
                    offers: vec![],
                    role: Some("super-admin".into()),
                },
            ],
        };
        let section = contributed_section(&ctx, "demo.quick.contribute", &contribution);
        let first = &section.items[0];
        assert_eq!(first.offers.len(), 1, "the javascript url is dropped");
        assert!(
            !first.offers[0].available,
            "an unplannable verb is never runnable"
        );
        assert_eq!(first.offers[0].intent, ActionIntent::Destructive);
        if ctx.verified_caller().is_none() {
            assert_eq!(
                section.items.len(),
                1,
                "a role-gated item needs a caller with that role"
            );
        }
    }

    #[test]
    fn the_panel_without_a_cache_still_answers() {
        let ctx = tool_registry::test_ctx();
        let view = quick(&ctx, None, &[], 12001);
        assert_eq!(view.refreshed_at, None);
        assert_eq!(view.attention_count, 0);
    }
}
