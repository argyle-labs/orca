use std::sync::Arc;
use std::time::Duration;

pub use contract::owner::{Answers, answers_for};

pub const OWNER_SEARCH_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Locally,
    On(String),
    Missing { unreachable: Vec<String> },
    Ambiguous { systems: Vec<String> },
}

#[must_use]
pub fn held_locally(rows: &[crate::Container], id: &str) -> bool {
    let id = id.trim();
    rows.iter()
        .any(|c| c.id.eq_ignore_ascii_case(id) || c.name.eq_ignore_ascii_case(id))
}

async fn mesh(ctx: &contract::ToolCtx) -> Option<Vec<contract::PeerRef>> {
    let svc = ctx.service::<Arc<dyn contract::RemoteExec>>().ok()?;
    Some(svc.peers().await.unwrap_or_default())
}

async fn containers_on(
    peer: &str,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<Vec<crate::Container>> {
    Ok(every_page_on(peer, ctx).await?.rows)
}

pub const MAX_PAGES_PER_SYSTEM: usize = 50;

#[derive(Debug, Default)]
pub struct SystemContainers {
    pub rows: Vec<crate::Container>,
    pub truncated: bool,
}

async fn every_page_on(peer: &str, ctx: &contract::ToolCtx) -> anyhow::Result<SystemContainers> {
    let mut rows = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES_PER_SYSTEM {
        let page = page_on(peer, cursor.take(), ctx).await?;
        rows.extend(page.containers);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => {
                return Ok(SystemContainers {
                    rows,
                    truncated: false,
                });
            }
        }
    }
    Ok(SystemContainers {
        rows,
        truncated: true,
    })
}

async fn page_on(
    peer: &str,
    cursor: Option<String>,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<crate::ContainersListOutput> {
    if ctx.relay_stops_here() {
        return Err(contract::mesh_relay::RelayedFanOut.into());
    }
    let svc = ctx.service::<Arc<dyn contract::RemoteExec>>()?;
    let args = serde_json::json!({
        "all": true,
        "limit": contract::paging::MAX_LIMIT,
        "cursor": cursor,
    });
    let value = tokio::time::timeout(
        Duration::from_secs(OWNER_SEARCH_TIMEOUT_SECS),
        svc.exec(
            peer,
            <crate::ContainersList as contract::OrcaToolDef>::NAME,
            args,
            contract::RemoteCallOrigin {
                caller: ctx.relay_caller(),
                correlation_id: ctx.correlation_id().map(str::to_owned),
            },
        ),
    )
    .await
    .map_err(|_| {
        contract::OrcaError::new(
            contract::ErrorKind::Timeout,
            format!("did not answer within {OWNER_SEARCH_TIMEOUT_SECS}s"),
        )
    })??;
    Ok(serde_json::from_value(value)?)
}

fn refusal_message(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<contract::OrcaError>()
        .filter(|oe| {
            matches!(
                oe.kind,
                contract::ErrorKind::Forbidden | contract::ErrorKind::Unauthorized
            )
        })
        .map(|oe| oe.message.as_str())
}

#[must_use]
pub fn system_error(name: &str, e: &anyhow::Error) -> String {
    let detail = format!("{e:#}");
    if let Some(fan_out) = e.downcast_ref::<contract::mesh_relay::RelayedFanOut>() {
        return format!("{name}: {fan_out}");
    }
    if let Some(message) = refusal_message(e) {
        return contract::refusal::deny(name, message);
    }
    e.downcast_ref::<contract::OrcaError>().map_or_else(
        || {
            tracing::warn!(system = name, error = %detail, "system could not be asked");
            format!("{name}: unreachable")
        },
        |oe| {
            tracing::warn!(system = name, error = %detail, "system could not be asked");
            format!("{name}: {}", oe.kind.as_str())
        },
    )
}

#[must_use]
pub fn classify(mut hits: Vec<String>, unreachable: Vec<String>) -> Found {
    hits.sort();
    hits.dedup();
    match hits.len() {
        0 => Found::Missing { unreachable },
        1 => Found::On(hits.remove(0)),
        _ => Found::Ambiguous { systems: hits },
    }
}

pub async fn find(id: &str, local_rows: &[crate::Container], ctx: &contract::ToolCtx) -> Found {
    if held_locally(local_rows, id) {
        return Found::Locally;
    }
    let peers: Vec<contract::PeerRef> = mesh(ctx)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.is_local)
        .collect();
    if peers.is_empty() {
        return Found::Missing {
            unreachable: Vec::new(),
        };
    }
    let mut set = tokio::task::JoinSet::new();
    for p in peers {
        let ctx = ctx.clone();
        let id = id.trim().to_owned();
        set.spawn(async move {
            match containers_on(&p.id, &ctx).await {
                Ok(rows) => (held_locally(&rows, &id)).then_some(Ok(p.id)),
                Err(e) => Some(Err(system_error(&p.name, &e))),
            }
        });
    }
    let mut hits = Vec::new();
    let mut unreachable = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Some(Ok(peer_id))) => hits.push(peer_id),
            Ok(Some(Err(why))) => unreachable.push(why),
            Ok(None) => {}
            Err(e) => unreachable.push(format!("search task failed: {e}")),
        }
    }
    unreachable.sort();
    classify(hits, unreachable)
}

#[must_use]
pub fn unresolved(id: &str, found: &Found) -> anyhow::Error {
    match found {
        Found::Missing { unreachable } if unreachable.is_empty() => {
            anyhow::anyhow!("no container `{id}` on any system in the mesh")
        }
        Found::Missing { unreachable } => anyhow::anyhow!(
            "no container `{id}` on any system that could be searched; \
             NOT searched: {}",
            unreachable.join("; ")
        ),
        Found::Ambiguous { systems } => anyhow::anyhow!(
            "`{id}` names a container on more than one system ({}) — \
             container ids are unique only within a host. Narrow it with \
             `--system <id>`.",
            systems.join(", ")
        ),
        Found::Locally => anyhow::anyhow!("container `{id}` is on this system"),
        Found::On(s) => anyhow::anyhow!("container `{id}` is on system `{s}`"),
    }
}

pub async fn resolve_system(sel: &str, ctx: &contract::ToolCtx) -> anyhow::Result<Answers> {
    let sel = sel.trim();
    let Some(peers) = mesh(ctx).await else {
        return Ok(Answers::Locally);
    };
    if peers.is_empty() {
        anyhow::bail!(
            "cannot resolve system `{sel}`: the mesh roster came back empty,              so whether `{sel}` is this system or another one is unknown"
        );
    }
    let matched: Vec<&contract::PeerRef> = peers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(sel) || p.name.eq_ignore_ascii_case(sel))
        .collect();
    match matched.as_slice() {
        [] => anyhow::bail!(
            "no system `{sel}` in the mesh (known: {})",
            peers
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        [p] if p.is_local => Ok(Answers::Locally),
        [p] => Ok(Answers::Owner(p.id.clone())),
        many => anyhow::bail!(
            "`{sel}` names {} systems — address it by machine id instead",
            many.len()
        ),
    }
}

pub async fn list_on(peer: &str, ctx: &contract::ToolCtx) -> anyhow::Result<SystemContainers> {
    every_page_on(peer, ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_error_crosses_back_as_its_class_only() {
        let forbidden = anyhow::anyhow!("answered by peer p at a")
            .context(contract::OrcaError::forbidden("requires role admin"));
        let shown = system_error("alpha", &forbidden);
        assert!(shown.starts_with("alpha: permission denied"), "{shown}");
        assert!(!shown.contains("role"), "{shown}");
        assert_eq!(refusal_message(&forbidden), Some("requires role admin"));

        let internal = anyhow::Error::new(contract::OrcaError::new(
            contract::ErrorKind::Internal,
            "needs the admin role; token=abc",
        ));
        assert_eq!(system_error("alpha", &internal), "alpha: internal");

        let untyped = anyhow::anyhow!("forbidden: requires role admin");
        assert_eq!(system_error("alpha", &untyped), "alpha: unreachable");

        let timeout = anyhow::Error::new(contract::OrcaError::new(
            contract::ErrorKind::Timeout,
            "did not answer within 5s",
        ));
        assert_eq!(system_error("alpha", &timeout), "alpha: timeout");
    }

    #[test]
    fn a_relayed_fan_out_names_why_it_stopped() {
        let stopped = anyhow::Error::new(contract::mesh_relay::RelayedFanOut);
        assert_eq!(
            system_error("alpha", &stopped),
            "alpha: a relayed call cannot fan out further; run it on the originating host"
        );
    }

    fn row(id: &str, name: &str) -> crate::Container {
        crate::Container {
            id: id.to_owned(),
            name: name.to_owned(),
            runtime: crate::RuntimeKind::Docker,
            host: "testhost".to_owned(),
            state: crate::ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: crate::RestartPolicy::No,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    #[test]
    fn a_container_is_addressable_by_id_or_by_name() {
        let rows = vec![row("abc123", "sonarr")];
        assert!(held_locally(&rows, "abc123"));
        assert!(held_locally(&rows, "sonarr"));
        assert!(held_locally(&rows, "Sonarr"));
        assert!(!held_locally(&rows, "radarr"));
    }

    #[test]
    fn nothing_found_and_nothing_unreachable_is_a_real_absence() {
        assert_eq!(
            classify(Vec::new(), Vec::new()),
            Found::Missing {
                unreachable: Vec::new()
            }
        );
    }

    #[test]
    fn nothing_found_with_a_system_unsearched_carries_the_gap() {
        let found = classify(Vec::new(), vec!["node-12: timed out".into()]);
        let Found::Missing { unreachable } = &found else {
            panic!("expected Missing, got {found:?}");
        };
        assert_eq!(unreachable, &["node-12: timed out".to_owned()]);
        let msg = unresolved("abc", &found).to_string();
        assert!(msg.contains("NOT searched"), "{msg}");
        assert!(msg.contains("node-12"), "{msg}");
    }

    #[test]
    fn a_hit_stands_even_when_another_system_could_not_be_asked() {
        assert_eq!(
            classify(vec!["node-11".into()], vec!["node-12: down".into()]),
            Found::On("node-11".into())
        );
    }

    #[test]
    fn the_same_id_on_two_systems_is_refused_not_guessed() {
        let found = classify(vec!["node-14".into(), "node-13".into()], Vec::new());
        assert_eq!(
            found,
            Found::Ambiguous {
                systems: vec!["node-13".into(), "node-14".into()]
            }
        );
        let msg = unresolved("101", &found).to_string();
        assert!(msg.contains("more than one system"), "{msg}");
        assert!(msg.contains("--system"), "{msg}");
    }

    #[test]
    fn one_system_reporting_twice_is_one_hit_not_an_ambiguity() {
        assert_eq!(
            classify(vec!["node-11".into(), "node-11".into()], Vec::new()),
            Found::On("node-11".into())
        );
    }
}
