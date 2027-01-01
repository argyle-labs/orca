use anyhow::Result;
use contract::api::Mutation;
use contract::paging::Page;
use serde_json::json;
use utils::json::JsonRpcValue as Value;

use crate::systems::MeshRosterEntry;
use crate::{MeshListOutput, MeshMember};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reply {
    AsIs,
    Applied,
    Detail,
    Roster,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LegacyArgs {
    Pass,
    Keyless,
    Tier(&'static str),
}

struct Legacy {
    name: &'static str,
    action: Option<&'static str>,
    tool: &'static str,
    args: LegacyArgs,
    reply: Reply,
}

const fn legacy(
    name: &'static str,
    action: Option<&'static str>,
    tool: &'static str,
    args: LegacyArgs,
    reply: Reply,
) -> Legacy {
    Legacy {
        name,
        action,
        tool,
        args,
        reply,
    }
}

const LEGACY: &[Legacy] = &[
    legacy(
        "system.mesh.delete",
        Some("kick"),
        "systems.delete",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.delete",
        Some("leave"),
        "systems.delete",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.delete",
        Some("forget"),
        "systems.forget.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "pki.create",
        None,
        "certs.create",
        LegacyArgs::Keyless,
        Reply::Applied,
    ),
    legacy(
        "pki.list",
        None,
        "certs.list",
        LegacyArgs::Keyless,
        Reply::AsIs,
    ),
    legacy(
        "plugin.list",
        None,
        "plugins.list",
        LegacyArgs::Keyless,
        Reply::AsIs,
    ),
    legacy(
        "plugin.update",
        None,
        "plugins.updates.create",
        LegacyArgs::Keyless,
        Reply::Applied,
    ),
    legacy(
        "plugin.data.detail",
        None,
        "plugins.data.list",
        LegacyArgs::Keyless,
        Reply::AsIs,
    ),
    legacy(
        "namespace.use",
        None,
        "sessions.patch",
        LegacyArgs::Keyless,
        Reply::Applied,
    ),
    legacy(
        "account.credential.reveal",
        None,
        "users.credentials.list",
        LegacyArgs::Pass,
        Reply::AsIs,
    ),
    legacy(
        "account.credential.rotate",
        None,
        "users.credentials.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.list",
        None,
        "systems.roster.list",
        LegacyArgs::Pass,
        Reply::Roster,
    ),
    legacy(
        "system.detail",
        None,
        "systems.get",
        LegacyArgs::Pass,
        Reply::Detail,
    ),
    legacy(
        "system.update",
        None,
        "systems.update.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.join",
        Some("join"),
        "systems.create",
        LegacyArgs::Keyless,
        Reply::Applied,
    ),
    legacy(
        "system.join",
        Some("accept"),
        "systems.accept.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("settings"),
        "systems.grant.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("sync"),
        "systems.sync.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("recover"),
        "systems.recover.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("cancel_offer"),
        "systems.cancel_offer.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("unpin"),
        "systems.unpin.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("join_token"),
        "systems.join_token.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("rejoin"),
        "systems.rejoin.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.update",
        Some("require_bound"),
        "systems.require_bound.create",
        LegacyArgs::Pass,
        Reply::Applied,
    ),
    legacy(
        "system.mesh.tier.update",
        Some("promote"),
        "systems.patch",
        LegacyArgs::Tier("secure"),
        Reply::Applied,
    ),
    legacy(
        "system.mesh.tier.update",
        Some("demote"),
        "systems.patch",
        LegacyArgs::Tier("insecure"),
        Reply::Applied,
    ),
    legacy(
        "system.mesh.neighbour.list",
        None,
        "workloads.list",
        LegacyArgs::Keyless,
        Reply::AsIs,
    ),
];

const DEFAULT_ACTION: &[(&str, &str)] = &[
    ("system.join", "join"),
    ("system.mesh.update", "settings"),
    ("system.mesh.tier.update", "promote"),
    ("system.mesh.delete", "kick"),
];

pub(crate) struct Translated {
    pub tool: &'static str,
    pub args: Value,
    pub reply: Reply,
}

pub(crate) fn translate(tool: &str, args: &Value) -> Option<Translated> {
    let action = args.get("action").and_then(Value::as_str).or_else(|| {
        DEFAULT_ACTION
            .iter()
            .find(|(name, _)| *name == tool)
            .map(|(_, action)| *action)
    });
    let entry = LEGACY
        .iter()
        .find(|l| l.name == tool && (l.action.is_none() || l.action == action))?;
    let mut args = args.clone();
    if let Some(map) = args.as_object_mut() {
        map.remove("action");
        if let LegacyArgs::Tier(tier) = entry.args {
            map.insert("tier".into(), json!(tier));
        }
        if entry.args != LegacyArgs::Keyless && !map.contains_key("id") {
            map.insert(
                "id".into(),
                json!(system::host_identity::machine_id().to_owned()),
            );
        }
    }
    Some(Translated {
        tool: entry.tool,
        args,
        reply: entry.reply,
    })
}

pub(crate) fn reply(reply: Reply, result: Value) -> Result<Value> {
    match reply {
        Reply::AsIs => Ok(result),
        Reply::Applied => match serde_json::from_value::<Mutation<Value>>(result)? {
            Mutation::Applied { value } => Ok(value),
            Mutation::Plan { plan } => Ok(serde_json::to_value(plan)?),
            Mutation::Unknown => anyhow::bail!("the action answered an unknown result"),
        },
        Reply::Detail => {
            let system: crate::MeshInstance = serde_json::from_value(result)?;
            Ok(json!({
                "version": system.version.unwrap_or_default(),
                "target": system.target.unwrap_or_default(),
                "frontend": "",
                "mode": system.mode,
                "channel": system.channel,
                "pinnedTo": system.pinned_to,
                "topology": system.system.unwrap_or_default(),
                "disk": system.disk,
                "alerts": system.alerts.unwrap_or_default(),
                "daemon": {
                    "running": system.running.unwrap_or_default(),
                    "uptimeSeconds": system.uptime_secs,
                },
            }))
        }
        Reply::Roster => {
            let page: Page<MeshRosterEntry> = serde_json::from_value(result)?;
            let mesh = page.items.iter().find_map(|e| e.mesh.clone());
            let mut members: Vec<MeshMember> = page
                .items
                .into_iter()
                .map(|e| MeshMember::Joined(Box::new(e.peer)))
                .collect();
            members.sort_by_key(crate::member_sort_key);
            Ok(serde_json::to_value(MeshListOutput {
                members,
                next_cursor: page.next_cursor,
                total: page.total,
                mesh,
                snapshot_at: None,
            })?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_legacy_name_maps_to_one_new_action() {
        for name in [
            "system.list",
            "system.detail",
            "system.update",
            "system.join",
            "system.mesh.update",
            "system.mesh.tier.update",
            "system.mesh.neighbour.list",
            "plugin.list",
            "plugin.update",
            "plugin.data.detail",
            "pki.create",
            "pki.list",
        ] {
            assert!(translate(name, &json!({ "id": "x" })).is_some(), "{name}");
        }
        assert!(translate("systems.list", &json!({})).is_none());
    }

    #[test]
    fn actions_select_their_own_new_tool() {
        let t = translate(
            "system.mesh.update",
            &json!({ "action": "recover", "id": "p" }),
        )
        .unwrap();
        assert_eq!(t.tool, "systems.recover.create");
        assert_eq!(t.args, json!({ "id": "p" }));
        let t = translate("system.mesh.tier.update", &json!({ "id": "p" })).unwrap();
        assert_eq!(t.tool, "systems.patch");
        assert_eq!(t.args, json!({ "id": "p", "tier": "secure" }));
        let t = translate("system.join", &json!({ "id": "c", "code": "abc" })).unwrap();
        assert_eq!(t.tool, "systems.create");
    }

    #[test]
    fn an_applied_reply_unwraps_to_the_old_shape() {
        let wire = serde_json::to_value(Mutation::Applied {
            value: json!({ "secure": true }),
        })
        .unwrap();
        assert_eq!(
            reply(Reply::Applied, wire).unwrap(),
            json!({ "secure": true })
        );
    }
}
