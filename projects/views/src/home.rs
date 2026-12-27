use auth::accounts::credential::{AccountCredentialArgs, OwnedCredential, OwnedCredentialList};
use contract::{JsonAny, ToolCtx};
use derive_tool::orca_tool;
use media::{MediaProvider, SignInStep};
use system_services::service_instance::ServiceInstanceView;
use tool_registry::NoArgs;
use utils::route::{RouteKind, RouteReach};

use crate::actions::{Offered, offer};
use crate::build::{RowParts, addr, count, fact, facts, row, rows, status, target, txt, word};
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, Block, DestinationKind, HealthLevel, ItemKey,
    RefKind, RichText, Row, SeamPage, StageView, Tone,
};
use crate::source::{NoFilter, fetch, fetch_all, is_admin, subject};

#[derive(Debug, Clone)]
pub(crate) struct AppPath {
    kind: RouteKind,
    url: String,
}

impl AppPath {
    pub(crate) fn url(&self) -> &str {
        &self.url
    }
}

const fn reach_label(reach: RouteReach) -> &'static str {
    match reach {
        RouteReach::Lan => "At home",
        RouteReach::Tailnet => "On your tailnet",
        RouteReach::Remote => "Anywhere",
        RouteReach::Local => "On this machine",
    }
}

#[must_use]
pub(crate) fn paths(routes: &utils::route::Routes) -> Vec<AppPath> {
    let mut out: Vec<AppPath> = routes
        .enabled()
        .filter_map(|r| {
            Some(AppPath {
                kind: r.route_kind()?,
                url: r.url()?,
            })
        })
        .filter(|p| p.kind != RouteKind::Unix)
        .collect();
    out.sort_by_key(|p| p.kind);
    if out.iter().any(|p| p.kind.is_name()) {
        out.retain(|p| p.kind.is_name());
    }
    out
}

fn app_of(s: &ServiceInstanceView) -> &str {
    s.name.split('/').next().unwrap_or(&s.name)
}

fn instance_of<'a>(
    c: &OwnedCredential,
    instances: &'a [ServiceInstanceView],
) -> Option<&'a ServiceInstanceView> {
    instances.iter().find(|s| s.id == c.unit_id.as_str())
}

fn step_text(step: &SignInStep, address: &[crate::model::Segment], username: &str) -> RichText {
    let mut out = Vec::new();
    match step {
        SignInStep::OpenInBrowser => {
            out.push(word("Open "));
            out.extend_from_slice(address);
            out.push(word(" in a browser."));
        }
        SignInStep::OpenApp { app } => {
            out.push(word(&format!("Open the {app} app, or a browser.")));
        }
        SignInStep::AddServer => {
            out.push(word("Add a server with the address "));
            out.extend_from_slice(address);
            out.push(word("."));
        }
        SignInStep::SignInAsAccount => {
            out.push(word(&format!("Sign in as {username}.")));
        }
        SignInStep::SignInWithServiceAccount { service } => {
            out.push(word(&format!("Sign in with your {service} account.")));
        }
        SignInStep::ChooseServer => {
            out.push(word("Choose this server from the server list."));
        }
        SignInStep::AddCatalog { path } => {
            out.push(word("For an e-reader, add the catalog "));
            out.extend_from_slice(address);
            out.push(word(&format!("{path}.")));
        }
    }
    out
}

fn steps(
    provider: Option<&MediaProvider>,
    default: Option<&AppPath>,
    username: &str,
) -> Vec<StageView> {
    let address = default.map_or_else(|| vec![word("the app's address")], |p| vec![addr(&p.url)]);
    let declared = provider.map(|p| p.sign_in.clone()).unwrap_or_default();
    let plan = if declared.is_empty() {
        vec![SignInStep::OpenInBrowser, SignInStep::SignInAsAccount]
    } else {
        declared
    };
    plan.iter()
        .zip(1..)
        .map(|(step, n): (&SignInStep, usize)| StageView {
            title: txt(&format!("Step {n}")),
            detail: step_text(step, &address, username),
        })
        .collect()
}

fn path_rows(key: &ItemKey, found: &[AppPath]) -> Vec<Row> {
    found
        .iter()
        .zip(0..)
        .map(|(p, i): (&AppPath, usize)| {
            let mut badges = vec![status(p.kind.label(), Tone::Info)];
            if i == 0 {
                badges.push(status("try this first", Tone::Success));
            }
            row(
                key.under(p.kind.as_str()),
                txt(reach_label(p.kind.reach())),
                vec![addr(&p.url)],
                RowParts {
                    badges,
                    ..RowParts::default()
                },
            )
        })
        .collect()
}

fn credential_actions(c: &OwnedCredential, app: &str, ctx: &ToolCtx) -> Vec<AllowedAction> {
    let Some(account) = crate::source::v7(c.account_id.as_str()) else {
        return Vec::new();
    };
    let key = ItemKey::of(&[c.account_id.as_str()]);
    let reveal = AllowedAction {
        key: key.under("reveal"),
        label: txt("Show password"),
        aria_label: txt(&format!("Show your {app} password")),
        intent: ActionIntent::Secondary,
        available: c.enabled,
        reason: (!c.enabled).then(|| txt("This account is turned off.")),
        opens: ActionOpens::Reveal { account },
    };
    let rotate_label = "Change password";
    let rotate = if c.managed {
        serde_json::to_value(AccountCredentialArgs {
            account_id: c.account_id.clone(),
        })
        .map(|args| {
            offer(
                ctx,
                Offered {
                    key: key.under("rotate"),
                    verb: "account.credential.rotate",
                    label: rotate_label,
                    intent: ActionIntent::Primary,
                },
                &JsonAny(args),
            )
        })
        .ok()
    } else {
        None
    };
    let rotate = rotate.unwrap_or_else(|| AllowedAction {
        key: key.under("rotate"),
        label: txt(rotate_label),
        aria_label: txt(&format!("Change your {app} password")),
        intent: ActionIntent::Primary,
        available: false,
        reason: Some(txt(&format!(
            "{app} keeps this password itself; change it in {app}."
        ))),
        opens: ActionOpens::Steps {
            reason: format!("{app} keeps this password itself."),
            steps: Vec::new(),
        },
    });
    vec![reveal, rotate]
}

#[must_use]
pub(crate) fn credentials(
    owned: &OwnedCredentialList,
    instances: &[ServiceInstanceView],
    providers: &[MediaProvider],
    ctx: &ToolCtx,
) -> SeamPage {
    let mut out = crate::build::page(
        "Your apps",
        "How to sign in to each app, and the ways to reach it",
        Vec::new(),
        "",
    );
    out.headline = txt(&count(owned.credentials.len(), "app", "apps"));
    out.blocks = owned
        .credentials
        .iter()
        .flat_map(|c| {
            let service = instance_of(c, instances);
            let name = service.map_or(c.provider.as_str(), app_of);
            let provider = providers.iter().find(|p| p.name == c.provider);
            let found = service.map(|s| paths(&s.routes)).unwrap_or_default();
            let key = ItemKey::of(&[c.account_id.as_str()]);
            [
                Block::Stages {
                    key: key.under("sign-in"),
                    title: format!("Sign in to {name}"),
                    stages: steps(provider, found.first(), &c.username),
                    actions: credential_actions(c, name, ctx),
                },
                rows(
                    &format!("{}:paths", c.account_id),
                    &format!("Ways to reach {name}"),
                    path_rows(&key, &found),
                    "This app has no address yet",
                ),
            ]
        })
        .collect();
    out
}

#[derive(Debug, Default)]
pub(crate) struct AdminInputs {
    pub(crate) members: Vec<crate::source::Member>,
    pub(crate) waiting: Vec<contract::remediation::ActionItem>,
    pub(crate) held: Option<String>,
}

fn needs_you(admin: &AdminInputs, ctx: &ToolCtx) -> Block {
    let mut items: Vec<Row> = admin
        .waiting
        .iter()
        .map(|item| {
            row(
                ItemKey::of(&["approval", &item.id]),
                txt(&item.detail),
                vec![word("Waiting call: "), word(&item.tool)],
                RowParts {
                    status: Some(status("waiting for you", Tone::Warning)),
                    link: Some(target(DestinationKind::Actions, None)),
                    ..RowParts::default()
                },
            )
        })
        .collect();
    items.extend(admin.members.iter().filter_map(|m| {
        let concern = crate::storage::disk_finding(m)?;
        let (disk, _) = crate::storage::low_disk(m)?;
        Some(row(
            ItemKey::of(&["disk", &m.id]),
            txt(&crate::storage::low_disk_label(m, disk)),
            txt(&format!("{}% of {} used", disk.used_pct, disk.path)),
            RowParts {
                status: Some(status("low disk", Tone::Warning)),
                actions: crate::build::remediation(&concern, ctx).actions,
                ..RowParts::default()
            },
        ))
    }));
    if let Some(commit) = &admin.held {
        items.push(row(
            ItemKey::of(&["config", "held"]),
            txt(&format!(
                "Commit {} waits for approval",
                commit.get(..7).unwrap_or(commit)
            )),
            txt("Config change held for an approver"),
            RowParts {
                status: Some(status("held", Tone::Warning)),
                link: Some(target(DestinationKind::Changes, None)),
                ..RowParts::default()
            },
        ));
    }
    rows("approvals", "Needs you", items, "Nothing waits for you")
}

fn fleet(members: &[crate::source::Member]) -> Block {
    let up = members
        .iter()
        .filter(|m| m.state == mesh::SystemState::Up)
        .count();
    facts(
        "fleet",
        "Fleet",
        vec![fact(
            "systems",
            "Systems answering",
            txt(&format!("{up} of {}", members.len())),
        )],
    )
}

#[must_use]
pub(crate) fn home(
    owned: &OwnedCredentialList,
    instances: &[ServiceInstanceView],
    admin: Option<&AdminInputs>,
    ctx: &ToolCtx,
) -> SeamPage {
    let apps: Vec<Row> = owned
        .credentials
        .iter()
        .map(|c| {
            let service = instance_of(c, instances);
            let name = service.map_or(c.provider.as_str(), app_of);
            let app = service.and_then(|s| subject(RefKind::App, &s.id, name));
            row(
                ItemKey::of(&[c.account_id.as_str()]),
                vec![crate::build::named(app.as_ref(), name)],
                txt(&format!("Signed in as {}", c.username)),
                RowParts {
                    link: Some(target(DestinationKind::Apps, None)),
                    ..RowParts::default()
                },
            )
        })
        .collect();
    let app_count = apps.len();
    let mut out = crate::build::page("Home", "Your apps", Vec::new(), "");
    out.headline = txt(&count(app_count, "app", "apps"));
    out.blocks = vec![rows(
        "apps",
        "Your apps",
        apps,
        "No apps are set up for you yet",
    )];
    if let Some(a) = admin {
        let waiting = a.waiting.len()
            + usize::from(a.held.is_some())
            + a.members
                .iter()
                .filter(|m| crate::storage::low_disk(m).is_some())
                .count();
        if waiting > 0 {
            out.health = HealthLevel::Warn;
            out.headline = txt(&format!(
                "{} · {} waiting for you",
                count(app_count, "app", "apps"),
                waiting
            ));
        }
        out.blocks.insert(0, needs_you(a, ctx));
        out.blocks.push(fleet(&a.members));
    }
    out
}

async fn instances(ctx: &ToolCtx) -> anyhow::Result<Vec<ServiceInstanceView>> {
    fetch_all::<_, system_services::service_instance::ServiceInstanceListOutput>(
        "service.instance.list",
        &NoFilter {},
        ctx,
    )
    .await
}

#[orca_tool(
    id = "019b578a-4dc6-7409-94a8-d40f573798c1",
    domain = "account.credential",
    verb = "overview",
    role = "read",
    local_only = true,
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "media.list"],
    description = "For the signed-in person: each app login that is theirs, how to sign in to it, every way they can reach it ranked, and the reveal and change-password actions. Never carries a credential value."
)]
async fn account_credential_overview_verb(
    _args: NoArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<SeamPage> {
    let owned = auth::accounts::credential::owned_for(ctx)?;
    let (instances, providers) = tokio::try_join!(
        instances(ctx),
        fetch_all::<_, system_ops::media_tools::MediaListOutput>("media.list", &NoFilter {}, ctx),
    )?;
    Ok(credentials(&owned, &instances, &providers, ctx))
}

#[orca_tool(
    id = "019b580d-878c-72f0-a835-7874540ba254",
    domain = "home",
    verb = "view",
    role = "read",
    local_only = true,
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.list", "action.list", "config.source.status"],
    description = "The one home for everyone: the person's own apps, and for admins what waits for their approval and how many systems answer."
)]
async fn home_view_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    let owned = auth::accounts::credential::owned_for(ctx)?;
    if !is_admin(ctx) {
        return Ok(home(&owned, &instances(ctx).await?, None, ctx));
    }
    let (instances, members, waiting, config) = tokio::try_join!(
        instances(ctx),
        crate::source::roster(ctx),
        fetch::<_, system_ops::action_items::ActionListOutput>("action.list", &NoFilter {}, ctx),
        fetch::<_, config_source::tools::StatusOutput>("config.source.status", &NoFilter {}, ctx),
    )?;
    let admin = AdminInputs {
        members,
        waiting: waiting.items,
        held: config.held.map(|h| h.plan.commit),
    };
    Ok(home(&owned, &instances, Some(&admin), ctx))
}

#[cfg(test)]
mod tests {
    use auth::accounts::credential::OwnedCredentialList;
    use system_services::service_instance::ServiceInstanceView;

    const INSTANCES: &str = r#"[{"id":"0193a6f0-0000-7000-8000-0000000000d1","name":"jellyfin/frigg-ct110","host":"frigg","runtime":"lxc","method":"lxc","routes":[{"kind":"lan_v4","scheme":"http","value":"192.0.2.31","port":8096,"enabled":true}],"enabled":true,"endpoints":[]},{"id":"0193a6f0-0000-7000-8000-0000000000d2","name":"jellyfin/other","host":"thor","runtime":"lxc","method":"lxc","routes":[],"enabled":true,"endpoints":[]}]"#;

    const OWNED: &str = r#"{"credentials":[{"accountId":"0193a6f0-0000-7000-8000-0000000000e1","unitId":"0193a6f0-0000-7000-8000-0000000000d1","username":"maria","provider":"jellyfin","managed":false,"enabled":true}]}"#;

    #[test]
    fn credentials_cover_the_persons_apps_and_their_routes() {
        let instances: Vec<ServiceInstanceView> = serde_json::from_str(INSTANCES).unwrap();
        let owned: OwnedCredentialList = serde_json::from_str(OWNED).unwrap();
        let page = super::credentials(&owned, &instances, &[], &tool_registry::test_ctx());
        assert_eq!(page.blocks.len(), 2);
        let crate::model::Block::Stages {
            actions, stages, ..
        } = &page.blocks[0]
        else {
            panic!("sign-in steps come first");
        };
        assert!(matches!(
            actions[0].opens,
            crate::model::ActionOpens::Reveal { .. }
        ));
        assert!(!actions[1].available);
        assert_eq!(stages.len(), 2);
        assert_eq!(
            super::paths(&instances[0].routes)[0].url,
            "http://192.0.2.31:8096"
        );
    }

    #[test]
    fn an_app_is_matched_by_its_unit_only() {
        let instances: Vec<ServiceInstanceView> = serde_json::from_str(INSTANCES).unwrap();
        let mut owned: OwnedCredentialList = serde_json::from_str(OWNED).unwrap();
        owned.credentials[0].unit_id = utils::id::new().parse().unwrap();
        let page = super::credentials(&owned, &instances, &[], &tool_registry::test_ctx());
        let crate::model::Block::Rows { rows, .. } = &page.blocks[1] else {
            panic!("ways to reach come second");
        };
        assert!(rows.is_empty());
    }

    #[test]
    fn a_name_outranks_a_tailnet_name_and_hides_bare_addresses() {
        let routes: utils::route::Routes = serde_json::from_str(r#"[{"kind":"lan_v4","value":"192.0.2.31","scheme":"http","enabled":true},{"kind":"tailscale_fqdn","scheme":"https","value":"jf.tail0000.ts.net","enabled":true},{"kind":"fqdn","scheme":"https","value":"jellyfin.example.net","enabled":true}]"#).unwrap();
        let ranked = super::paths(&routes);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].url, "https://jellyfin.example.net");
    }

    #[test]
    fn only_an_admin_home_carries_approvals_and_warns_while_they_wait() {
        let instances: Vec<ServiceInstanceView> = serde_json::from_str(INSTANCES).unwrap();
        let owned: OwnedCredentialList = serde_json::from_str(OWNED).unwrap();
        let ctx = tool_registry::test_ctx();
        let member = super::home(&owned, &instances, None, &ctx);
        assert_eq!(member.blocks.len(), 1);
        assert_eq!(member.headline, crate::build::txt("1 app"));
        let admin = super::AdminInputs {
            held: Some("abcdef0123".to_owned()),
            ..super::AdminInputs::default()
        };
        let page = super::home(&owned, &instances, Some(&admin), &ctx);
        assert_eq!(page.health, crate::model::HealthLevel::Warn);
        let crate::model::Block::Rows { key, rows, .. } = &page.blocks[0] else {
            panic!("approvals come first");
        };
        assert_eq!(key, &crate::model::ItemKey::of(&["approvals"]));
        assert_eq!(rows.len(), 1);
    }
}
