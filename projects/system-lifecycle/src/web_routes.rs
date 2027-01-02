use anyhow::Result;

#[orca::object(
    aliases = snake,
    description = "One registered web-route path and who serves it. Surfaces contested paths so the user can see e.g. \"path `/` is served by peacock, contested by otherui\".",
)]
pub struct WebRouteStatus {
    #[orca(description = "The exact route path.")]
    pub path: String,
    #[orca(description = "Provider currently serving it (the active owner).")]
    pub active_owner: String,
    #[orca(
        description = "Other providers that also claimed this exact path, set aside non-fatally until the user chooses. Empty when the path is uncontested."
    )]
    pub contenders: Vec<String>,
}

#[orca::object(
    verbatim,
    description = "Result of the `web` tool: the full route table plus, when a selection was made, which path/owner was applied."
)]
pub struct WebRouteReport {
    #[orca(description = "Every registered exact path and its active owner + contenders.")]
    pub routes: Vec<WebRouteStatus>,
    #[orca(description = "Set when this call assigned an owner (`path` was provided).")]
    pub selected: Option<WebRouteStatus>,
    #[orca(description = "Human-readable notes (e.g. why a selection was refused).")]
    pub notes: Vec<String>,
}

pub(crate) fn apply(
    path: Option<&str>,
    owner: Option<&str>,
    dry_run: bool,
) -> Result<WebRouteReport> {
    let mut notes: Vec<String> = Vec::new();
    let mut selected: Option<WebRouteStatus> = None;
    if let Some(path) = path.map(str::trim).filter(|s| !s.is_empty()) {
        match owner.map(str::trim).filter(|s| !s.is_empty()) {
            None => notes.push("`webOwner` is required alongside `webPath`".into()),
            Some(owner) => match contract::web::set_owner(path, owner) {
                Ok(()) if dry_run => {
                    selected =
                        web_route_table()
                            .into_iter()
                            .find(|r| r.path == path)
                            .map(|route| WebRouteStatus {
                                active_owner: owner.to_owned(),
                                ..route
                            });
                    notes.push(format!("path '{path}' would be served by '{owner}'"));
                }
                Ok(()) => {
                    db::pool::Db::process().write(|_| {
                        settings::set(
                            &format!("{}{path}", contract::web::WEB_OWNER_SETTING_PREFIX),
                            owner,
                        )
                    })?;
                    selected = web_route_table().into_iter().find(|r| r.path == path);
                    notes.push(format!("path '{path}' now served by '{owner}' (persisted)"));
                }
                Err(e) => notes.push(format!("selection refused: {e}")),
            },
        }
    }
    Ok(WebRouteReport {
        routes: web_route_table(),
        selected,
        notes,
    })
}

fn web_route_table() -> Vec<WebRouteStatus> {
    let conflicts = contract::web::conflicts();
    let mut table: Vec<WebRouteStatus> = contract::web::providers()
        .into_iter()
        .map(|p| {
            let path = p.route().prefix.clone();
            let contenders = conflicts
                .iter()
                .find(|c| c.path == path)
                .map(|c| c.contenders.clone())
                .unwrap_or_default();
            WebRouteStatus {
                active_owner: contract::web::active_owner(&path)
                    .unwrap_or_else(|| p.name().to_owned()),
                path,
                contenders,
            }
        })
        .collect();
    table.sort_by(|a, b| a.path.cmp(&b.path));
    table.dedup_by(|a, b| a.path == b.path);
    table
}
