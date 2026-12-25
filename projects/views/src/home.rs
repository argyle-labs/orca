use derive_tool::orca_tool;
use uuid::Uuid;

use crate::actions::{PlanAction, plan};
use crate::args::NoViewArgs;
use crate::build::{
    RowParts, addr, breakdown, fact, facts, id_of, link, of_ref, page, reference, row, rows, slice,
    status, target, txt, word,
};
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, Block, DestinationKind, RefKind, Row, SeamPage,
    StageView, Tone, Wording,
};
use crate::source::{
    ActionItems, ConfigStatus, Nothing, OwnedApp, OwnedCredentials, ServiceInstance,
    ServiceInstances, SourceRoute, Topology, fetch, is_admin,
};
use crate::topology::claims;

const MEDIA_APPS: [&str; 7] = [
    "plex",
    "jellyfin",
    "calibre-web",
    "audiobookshelf",
    "navidrome",
    "komga",
    "immich",
];

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct Paging {
    limit: u32,
}

const PAGE: Paging = Paging { limit: 500 };

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CredentialArgs {
    account_id: Uuid,
}

fn app_of(s: &ServiceInstance) -> &str {
    s.name.split('/').next().unwrap_or(&s.name)
}

fn url(r: &SourceRoute) -> String {
    let scheme = r
        .scheme
        .as_deref()
        .map_or_else(String::new, |s| format!("{s}://"));
    let port = r.port.map_or_else(String::new, |p| format!(":{p}"));
    format!(
        "{scheme}{}{port}{}",
        r.value,
        r.path.as_deref().unwrap_or("")
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reachability {
    Lan,
    Tailnet,
    Remote,
}

impl Reachability {
    const fn label(self) -> &'static str {
        match self {
            Self::Lan => "LAN",
            Self::Tailnet => "tailnet",
            Self::Remote => "remote",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AppPath {
    rank: u8,
    reach: Reachability,
    url: String,
    kind: String,
}

fn classify(r: &SourceRoute) -> Option<(u8, Reachability)> {
    match r.kind.as_str() {
        "fqdn" => Some((0, Reachability::Lan)),
        "public_fqdn" => Some((1, Reachability::Remote)),
        "tailscale_fqdn" => Some((2, Reachability::Tailnet)),
        "lan" | "lan_v4" | "lan_v6" => Some((10, Reachability::Lan)),
        "tailscale_v4" | "tailscale_v6" => Some((11, Reachability::Tailnet)),
        _ => None,
    }
}

#[must_use]
pub(crate) fn paths(routes: &[SourceRoute]) -> Vec<AppPath> {
    let mut out: Vec<AppPath> = routes
        .iter()
        .filter(|r| r.enabled.unwrap_or(true))
        .filter_map(|r| {
            classify(r).map(|(rank, reach)| AppPath {
                rank,
                reach,
                url: url(r),
                kind: r.kind.clone(),
            })
        })
        .collect();
    out.sort_by_key(|p| p.rank);
    if out.iter().any(|p| p.rank < 10) {
        out.retain(|p| p.rank < 10);
    }
    out
}

#[must_use]
pub(crate) fn primary(routes: &[SourceRoute]) -> Option<String> {
    paths(routes).into_iter().next().map(|p| p.url)
}

fn steps(app: &str, default: Option<&AppPath>, username: &str) -> Vec<StageView> {
    let address = default.map_or_else(|| "its address".to_owned(), |p| p.url.clone());
    let lines: Vec<String> = match app {
        "plex" => vec![
            format!("Open {address} in a browser, or the Plex app on your TV, phone or computer."),
            "Sign in with your Plex account.".to_owned(),
            "Choose this server from the server list.".to_owned(),
        ],
        "jellyfin" => vec![
            "Open the Jellyfin app, or a browser.".to_owned(),
            format!("Add a server with the address {address}."),
            format!("Sign in as {username}."),
        ],
        "audiobookshelf" => vec![
            "Open the Audiobookshelf app, or a browser.".to_owned(),
            format!("Enter the server address {address}."),
            format!("Sign in as {username}."),
        ],
        "calibre-web" => vec![
            format!("Open {address} in a browser."),
            format!("Sign in as {username}."),
            format!("For an e-reader, add the OPDS catalog {address}/opds."),
        ],
        _ => vec![
            format!("Open {address} in a browser."),
            format!("Sign in as {username}."),
        ],
    };
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| StageView {
            id: id_of(&format!("step:{app}:{i}")),
            title: txt(&format!("Step {}", i + 1)),
            status: status("to do", Tone::Neutral),
            detail: txt(line),
        })
        .collect()
}

fn media(instances: &ServiceInstances) -> Vec<&ServiceInstance> {
    instances
        .endpoints
        .iter()
        .filter(|s| s.enabled && MEDIA_APPS.contains(&app_of(s)))
        .collect()
}

fn app_for<'a>(c: &OwnedApp, instances: &'a ServiceInstances) -> Option<&'a ServiceInstance> {
    instances
        .endpoints
        .iter()
        .find(|s| s.id == c.unit_id)
        .or_else(|| instances.endpoints.iter().find(|s| app_of(s) == c.provider))
}

fn path_rows(key: &str, found: &[AppPath]) -> Vec<Row> {
    found
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut badges = vec![status(p.reach.label(), Tone::Info)];
            if i == 0 {
                badges.push(status("default", Tone::Success));
            }
            row(
                &format!("{key}:path:{}", p.kind),
                txt(p.reach.label()),
                vec![addr(&p.url)],
                RowParts {
                    badges,
                    ..RowParts::default()
                },
            )
        })
        .collect()
}

fn credential_actions(
    c: &OwnedApp,
    account: Uuid,
    app: &str,
    ctx: &contract::ToolCtx,
) -> Vec<AllowedAction> {
    let reveal = AllowedAction {
        id: format!("{account}:reveal"),
        label: txt("Show password"),
        aria_label: txt(&format!("Show your {app} password")),
        intent: ActionIntent::Secondary,
        available: c.enabled,
        reason: (!c.enabled).then(|| txt("This account is disabled.")),
        opens: ActionOpens::Reveal { account },
    };
    let aria = txt(&format!("Change your {app} password"));
    let rotate = if c.managed {
        plan(
            ctx,
            PlanAction {
                verb: "account.credential.rotate",
                label: "Change password",
                aria: aria.clone(),
                intent: ActionIntent::Primary,
            },
            &CredentialArgs {
                account_id: account,
            },
        )
    } else {
        None
    };
    let rotate = rotate.unwrap_or_else(|| AllowedAction {
        id: format!("{account}:rotate"),
        label: txt("Change password"),
        aria_label: aria,
        intent: ActionIntent::Primary,
        available: false,
        reason: Some(txt(
            "orca does not manage this account inside the app, so it cannot change the password there.",
        )),
        opens: ActionOpens::Plan,
    });
    vec![reveal, rotate]
}

#[must_use]
pub(crate) fn credentials(
    owned: &OwnedCredentials,
    instances: &ServiceInstances,
    ctx: &contract::ToolCtx,
) -> SeamPage {
    let mut out = page(
        "Your apps",
        "How to sign in to each app, and the ways to reach it",
        Vec::new(),
        "",
    );
    out.headline = txt(&match owned.credentials.len() {
        1 => "1 app".to_owned(),
        n => format!("{n} apps"),
    });
    out.blocks = owned
        .credentials
        .iter()
        .flat_map(|c| {
            let service = app_for(c, instances);
            let name = service.map_or(c.provider.as_str(), app_of);
            let found = service.map(|s| paths(&s.routes)).unwrap_or_default();
            let account = id_of(&c.account_id);
            [
                Block::Stages {
                    id: format!("sign-in-{account}"),
                    title: format!("Sign in to {name}"),
                    stages: steps(name, found.first(), &c.username),
                    actions: credential_actions(c, account, name, ctx),
                },
                rows(
                    &format!("paths-{account}"),
                    &format!("Ways to reach {name}"),
                    path_rows(&c.account_id, &found),
                    "This app has no route yet",
                ),
            ]
        })
        .collect();
    out
}

#[derive(Debug, Default)]
pub(crate) struct AdminInputs {
    pub(crate) topology: Option<Topology>,
    pub(crate) actions: Option<ActionItems>,
    pub(crate) config: Option<ConfigStatus>,
}

fn needs_you(admin: &AdminInputs) -> Block {
    let mut items: Vec<Row> = admin
        .actions
        .iter()
        .flat_map(|a| &a.items)
        .map(|item| {
            row(
                &format!("action:{}", item.id),
                txt(&item.detail),
                vec![word("Blocked call: "), addr(&item.tool)],
                RowParts {
                    status: Some(status("waiting for you", Tone::Warning)),
                    link: Some(target(DestinationKind::Actions, None)),
                    ..RowParts::default()
                },
            )
        })
        .collect();
    if let Some(held) = admin.config.as_ref().and_then(|c| c.held.as_ref()) {
        items.push(row(
            "config:held",
            txt(&format!(
                "Commit {} waits for approval",
                held.plan.commit.get(..7).unwrap_or(&held.plan.commit)
            )),
            txt(&format!("{} changes", held.plan.changes.len())),
            RowParts {
                status: Some(status("held", Tone::Warning)),
                link: Some(target(DestinationKind::Changes, None)),
                ..RowParts::default()
            },
        ));
    }
    rows("approvals", "Needs you", items, "Nothing waits for you")
}

fn fleet_blocks(topology: &Topology) -> Vec<Block> {
    let all = claims(topology);
    let running = all
        .iter()
        .filter(|(c, _)| c.state.as_deref() == Some("running"))
        .count();
    let systems: usize = topology.clusters.iter().map(|c| c.roots.len()).sum();
    vec![
        facts(
            "fleet",
            "Fleet",
            vec![fact("systems", "Systems", txt(&systems.to_string()))],
        ),
        breakdown(
            "workloads",
            "Workloads",
            vec![
                slice("running", "Running", running, Tone::Success),
                slice("other", "Not running", all.len() - running, Tone::Neutral),
            ],
        ),
    ]
}

#[must_use]
pub(crate) fn home(instances: &ServiceInstances, admin: Option<&AdminInputs>) -> SeamPage {
    let apps: Vec<Row> = media(instances)
        .iter()
        .map(|s| {
            let app = reference(RefKind::App, &s.id, app_of(s));
            row(
                &format!("home:{}", s.id),
                vec![of_ref(&app)],
                Wording::new(),
                RowParts {
                    link: Some(target(DestinationKind::Apps, None)),
                    ..RowParts::default()
                },
            )
        })
        .collect();
    let mut out = page("Home", "Your apps", Vec::new(), "");
    out.headline = txt(&format!("{} apps", apps.len()));
    out.blocks = vec![rows("apps", "Apps", apps, "No apps are set up yet")];
    out.actions = vec![link(
        "home:apps",
        "How to sign in",
        txt("How to sign in to your apps"),
        target(DestinationKind::Apps, None),
    )];
    if let Some(a) = admin {
        out.blocks.insert(0, needs_you(a));
        if let Some(t) = &a.topology {
            out.blocks.extend(fleet_blocks(t));
        }
    }
    out
}

#[orca_tool(
    id = "019b578a-4dc6-7409-94a8-d40f573798c1",
    domain = "account",
    verb = "credentials",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["account.credential.list", "service.instance.list"],
    description = "For the signed-in person: each app account that is theirs, how to sign in to it, every route they can reach it on, and the reveal and change-password actions. Never carries a credential value."
)]
async fn account_credentials_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    let owned: OwnedCredentials = fetch("account.credential.list", &Nothing {}, ctx).await?;
    let instances: ServiceInstances = fetch("service.instance.list", &PAGE, ctx).await?;
    Ok(credentials(&owned, &instances, ctx))
}

#[orca_tool(
    id = "019b580d-878c-72f0-a835-7874540ba254",
    domain = "home",
    verb = "view",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.topology", "action.list", "config.source.status"],
    description = "The one home for everyone: the person's apps, and for admins what waits for their approval and the fleet at a glance."
)]
async fn home_view_verb(_args: NoViewArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    let instances: ServiceInstances = fetch("service.instance.list", &PAGE, ctx).await?;
    if !is_admin(ctx) {
        return Ok(home(&instances, None));
    }
    let admin = AdminInputs {
        topology: Some(fetch("system.topology", &Nothing {}, ctx).await?),
        actions: Some(fetch("action.list", &Nothing {}, ctx).await?),
        config: Some(fetch("config.source.status", &Nothing {}, ctx).await?),
    };
    Ok(home(&instances, Some(&admin)))
}

#[cfg(test)]
mod tests {
    use crate::source::{ActionItems, OwnedCredentials, ServiceInstances};

    const SAMPLE: &str = r#"{"endpoints":[{"id":"0193a6f0-0000-7000-8000-0000000000d1","name":"jellyfin/frigg-ct110","host":"frigg","runtime":"lxc","routes":[{"kind":"lan","scheme":"http","value":"192.0.2.31","port":8096,"enabled":true}],"enabled":true},{"id":"0193a6f0-0000-7000-8000-0000000000d2","name":"adguard/loki-ct101","enabled":true,"routes":[]}]}"#;

    const OWNED: &str = r#"{"credentials":[{"accountId":"0193a6f0-0000-7000-8000-0000000000e1","unitId":"0193a6f0-0000-7000-8000-0000000000d1","username":"maria","provider":"jellyfin","managed":false,"enabled":true}]}"#;

    #[test]
    fn credentials_cover_the_persons_apps_and_their_routes() {
        let instances: ServiceInstances = serde_json::from_str(SAMPLE).unwrap();
        let owned: OwnedCredentials = serde_json::from_str(OWNED).unwrap();
        let page = super::credentials(&owned, &instances, &tool_registry::test_ctx());
        assert_eq!(page.blocks.len(), 2);
        let crate::model::Block::Stages { actions, .. } = &page.blocks[0] else {
            panic!("sign-in steps come first");
        };
        assert!(matches!(
            actions[0].opens,
            crate::model::ActionOpens::Reveal { .. }
        ));
        assert!(!actions[1].available);
        assert_eq!(
            super::url(&instances.endpoints[0].routes[0]),
            "http://192.0.2.31:8096"
        );
    }

    #[test]
    fn a_name_outranks_a_tailnet_name_and_hides_bare_addresses() {
        let routes: Vec<crate::source::SourceRoute> = serde_json::from_str(r#"[{"kind":"lan_v4","value":"192.0.2.31","enabled":true},{"kind":"tailscale_fqdn","value":"jf.tail0000.ts.net","enabled":true},{"kind":"fqdn","scheme":"https","value":"jellyfin.example.net","enabled":true}]"#).unwrap();
        let ranked = super::paths(&routes);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].url, "https://jellyfin.example.net");
        let bare: Vec<crate::source::SourceRoute> =
            serde_json::from_str(r#"[{"kind":"lan_v4","value":"192.0.2.31","enabled":true}]"#)
                .unwrap();
        assert_eq!(super::paths(&bare).len(), 1);
    }

    #[test]
    fn only_an_admin_home_carries_approvals() {
        let instances: ServiceInstances = serde_json::from_str(SAMPLE).unwrap();
        assert_eq!(super::home(&instances, None).blocks.len(), 1);
        let admin = super::AdminInputs {
            actions: Some(
                serde_json::from_str::<ActionItems>(
                    r#"{"items":[{"id":"a1","tool":"storage.mount.create","detail":"Approve the NFS export"}]}"#,
                )
                .unwrap(),
            ),
            ..super::AdminInputs::default()
        };
        let page = super::home(&instances, Some(&admin));
        let crate::model::Block::Rows { id, rows, .. } = &page.blocks[0] else {
            panic!("approvals come first");
        };
        assert_eq!(id, "approvals");
        assert_eq!(rows.len(), 1);
    }
}
