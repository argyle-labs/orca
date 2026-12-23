use std::path::Path;

use anyhow::{Context, Result};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system::system_id::SystemId;
use system::update_state::Channel;

use crate::policy::{POLICY_FILE, PolicyDocument, RolloutPolicy, UpdateMode};
use crate::roster::{self, RosterEntry};
use crate::store::{self, AppliedPolicy, PolicyActor};

const HANDOVER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct PolicyDetailArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PolicyDetailOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The applied policy. Absent until one is applied from meerkat.")]
    pub policy: Option<PolicyView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why there is no policy, when there is none.")]
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PolicyView {
    #[schemars(
        description = "sha256 of the applied document; every plan and audit entry records it."
    )]
    pub revision: String,
    #[schemars(description = "Where the document was applied from.")]
    pub origin: String,
    pub applied_at: String,
    #[schemars(
        description = "The operator who applied it. Automatic rolls act with their authority."
    )]
    pub applied_by: String,
    pub document: PolicyDocument,
    #[schemars(
        description = "What the policy means for every system in the fleet roster and every system it names, in roll order."
    )]
    pub systems: Vec<SystemPolicyView>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SystemPolicyView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The system's hostname from the fleet roster; absent when the policy names a system the roster does not know."
    )]
    pub host: Option<String>,
    pub update: UpdateMode,
    pub channel: Channel,
    #[schemars(
        description = "The ring it rolls in: `canary`, a named ring, `fleet` for systems in no ring, or `controller` for the controller, which always rolls last on its own."
    )]
    pub ring: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The UTC maintenance window that gates it; absent means it never updates automatically."
    )]
    pub window: Option<String>,
}

#[derive::orca_struct(args)]
#[derive(Debug)]
pub struct PolicyApplyArgs {
    #[arg(long)]
    #[orca(
        description = "Path to the meerkat checkout root (the dir containing `config/`). The policy is read once from `config/_fleet/rollout.toml`."
    )]
    pub repo: String,
    #[arg(long)]
    #[orca(
        description = "The sha256 revision that was reviewed (from a dry run). When given, the apply is refused unless the document on disk is exactly that revision."
    )]
    pub revision: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PolicyApplyOutcome {
    #[schemars(description = "Dry run: the document is valid and would be applied.")]
    Validated,
    #[schemars(description = "The document is now the applied policy.")]
    Applied,
    #[schemars(
        description = "The applied policy already has this revision; the applying operator is recorded as its authority."
    )]
    Unchanged,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PolicyChangeKind {
    Added,
    Removed,
    Changed,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One difference between the applied policy and the document being applied."
)]
pub struct PolicyChange {
    #[schemars(
        description = "`controller`, `defaults`, `canary`, `window`, `ring`, `system` or `plugin`."
    )]
    pub section: String,
    #[schemars(
        description = "The window, ring or plugin name, or the system id; empty for a single section."
    )]
    pub item: String,
    pub change: PolicyChangeKind,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoverOutcome {
    #[schemars(description = "The system held a policy naming another controller and dropped it.")]
    Retired,
    #[schemars(description = "The system holds no rollout policy.")]
    NotHeld,
    #[schemars(description = "The system already holds a policy naming this controller.")]
    Kept,
    #[schemars(description = "The system could not be reached; it may still hold a stale policy.")]
    Unreachable,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandoverResult {
    pub host: String,
    pub outcome: HandoverOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PolicyApplyOutput {
    pub outcome: PolicyApplyOutcome,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_revision: Option<String>,
    #[schemars(description = "The file the policy was read from.")]
    pub origin: String,
    #[schemars(
        description = "What changes relative to the applied policy; everything is `added` on a first apply."
    )]
    pub changes: Vec<PolicyChange>,
    #[schemars(
        description = "Every other system asked to drop a policy naming a different controller, so only one controller ever rolls."
    )]
    pub handover: Vec<HandoverResult>,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct PolicyRetireArgs {
    #[arg(long)]
    #[orca(description = "The id of the system that is now the controller.")]
    pub controller: uuid::Uuid,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRetireOutput {
    pub outcome: HandoverOutcome,
}

#[orca_tool(
    id = "01a2a548-1b36-7bd7-b984-4776ebfac2db",
    domain = "rollout.policy",
    verb = "detail",
    description = "Show the applied fleet update policy: the meerkat document, its revision, who applied it, and what it means for every system (update mode, channel, ring, UTC maintenance window). Read-only."
)]
fn rollout_policy_detail(
    _args: PolicyDetailArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PolicyDetailOutput> {
    let Some(applied) = db::pool::Db::process().read(store::load_policy)? else {
        return Ok(PolicyDetailOutput {
            policy: None,
            note: Some(
                "no rollout policy applied; write config/_fleet/rollout.toml in meerkat and run `orca rollout policy apply --repo <checkout>` on the controller"
                    .to_owned(),
            ),
        });
    };
    Ok(PolicyDetailOutput {
        policy: Some(policy_view(&applied, &roster::fleet_roster())),
        note: None,
    })
}

#[orca_tool(
    id = "01a2a548-1b3a-7f10-9b1f-b9597d0da168",
    domain = "rollout.policy",
    verb = "apply",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "[MUTATES STATE] Validate and apply the fleet update policy from a meerkat checkout (`config/_fleet/rollout.toml`), on the controller it names. Every problem in the document is reported at once and nothing is applied unless it is all valid. Returns the revision and what changes; pass that revision back as `--revision` to apply exactly what was reviewed. The applying operator's authority is what automatic rolls act with, so re-applying an unchanged document renews it. Other systems holding a policy for a different controller drop it. `dryRun` validates and diffs without applying."
)]
async fn rollout_policy_apply(
    args: PolicyApplyArgs,
    ctx: &contract::ToolCtx,
) -> Result<PolicyApplyOutput> {
    let PolicyApplyArgs { repo, revision } = args;
    let path = config_source::fleet_docs::fleet_document_path(Path::new(&repo), POLICY_FILE);
    let source = std::fs::read_to_string(&path)
        .with_context(|| format!("read rollout policy {}", path.display()))?;
    let origin = path.display().to_string();
    let policy = RolloutPolicy::parse(&source)?;
    if let Some(reviewed) = revision.as_deref()
        && reviewed != policy.revision()
    {
        anyhow::bail!(
            "the document at {origin} is revision {}, not the reviewed {reviewed}; review it again",
            policy.revision()
        );
    }
    let previous = db::pool::Db::process()
        .read(store::load_policy)
        .ok()
        .flatten();
    let changes = diff(
        previous.as_ref().map(|p| p.policy.document()),
        policy.document(),
    );
    let previous_revision = previous.as_ref().map(|p| p.policy.revision().to_owned());
    let mut out = PolicyApplyOutput {
        outcome: PolicyApplyOutcome::Validated,
        revision: policy.revision().to_owned(),
        previous_revision,
        origin,
        changes,
        handover: Vec::new(),
    };
    if ctx.dry_run() {
        return Ok(out);
    }
    let local = system::host_identity::try_machine_id().unwrap_or_default();
    anyhow::ensure!(
        policy.document().controller.as_str() == local,
        "this system ({local}) is not the controller the policy names ({}); apply it there",
        policy.document().controller
    );
    let caller = ctx.caller().context(
        "applying a rollout policy needs an authenticated operator: automatic rolls act with the applier's authority",
    )?;
    let actor = PolicyActor {
        user_id: caller.user_id,
        username: caller.username,
    };
    db::pool::Db::process().write(|conn| store::save_policy(conn, &source, &out.origin, &actor))?;
    out.outcome = if out.previous_revision.as_deref() == Some(policy.revision()) {
        PolicyApplyOutcome::Unchanged
    } else {
        PolicyApplyOutcome::Applied
    };
    out.handover = hand_over(&policy.document().controller, ctx).await;
    Ok(out)
}

#[orca_tool(
    id = "01a2a548-1b3f-7292-b04b-ddd62bb2fc4f",
    domain = "rollout.policy",
    verb = "retire",
    role = "admin",
    description = "[MUTATES STATE] Drop this system's rollout policy unless it names `controller`. Sent by `rollout.policy.apply` to every other system when a controller is named, so a former controller stops rolling."
)]
fn rollout_policy_retire(
    args: PolicyRetireArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PolicyRetireOutput> {
    let PolicyRetireArgs { controller } = args;
    let controller: SystemId = controller.to_string().parse()?;
    let outcome = db::pool::Db::process().write(|conn| store::retire_policy(conn, &controller))?;
    Ok(PolicyRetireOutput { outcome })
}

async fn hand_over(controller: &SystemId, ctx: &contract::ToolCtx) -> Vec<HandoverResult> {
    let Ok(targets) = mesh::fleet_targets::fleet_targets() else {
        return Vec::new();
    };
    let calls = targets.iter().filter(|t| !t.is_local).map(|t| async move {
        let Ok(controller) = uuid::Uuid::parse_str(controller.as_str()) else {
            return HandoverResult {
                host: t.host.clone(),
                outcome: HandoverOutcome::Unreachable,
                detail: Some(format!("controller id {controller} is not a UUID")),
            };
        };
        let args = PolicyRetireArgs { controller };
        let call = system_lifecycle::fleet_update::dispatch_at::<RolloutPolicyRetire>(t, args, ctx);
        let (outcome, detail) = match tokio::time::timeout(HANDOVER_TIMEOUT, call).await {
            Ok(Ok(out)) => (out.outcome, None),
            Ok(Err(e)) => (HandoverOutcome::Unreachable, Some(format!("{e:#}"))),
            Err(_) => (
                HandoverOutcome::Unreachable,
                Some(format!("no answer within {}s", HANDOVER_TIMEOUT.as_secs())),
            ),
        };
        HandoverResult {
            host: t.host.clone(),
            outcome,
            detail,
        }
    });
    futures::future::join_all(calls).await
}

fn keyed_changes<T: PartialEq>(
    section: &str,
    before: &[T],
    after: &[T],
    key: impl Fn(&T) -> String,
) -> Vec<PolicyChange> {
    let change = |item: String, change| PolicyChange {
        section: section.to_owned(),
        item,
        change,
    };
    let mut out = Vec::new();
    for b in before {
        match after.iter().find(|a| key(a) == key(b)) {
            None => out.push(change(key(b), PolicyChangeKind::Removed)),
            Some(a) if a != b => out.push(change(key(b), PolicyChangeKind::Changed)),
            Some(_) => {}
        }
    }
    for a in after
        .iter()
        .filter(|a| !before.iter().any(|b| key(b) == key(a)))
    {
        out.push(change(key(a), PolicyChangeKind::Added));
    }
    out
}

#[must_use]
pub fn diff(before: Option<&PolicyDocument>, after: &PolicyDocument) -> Vec<PolicyChange> {
    let empty = PolicyDocument {
        controller: after.controller.clone(),
        defaults: crate::policy::FleetDefaults::default(),
        windows: Vec::new(),
        canary: None,
        rings: Vec::new(),
        systems: Vec::new(),
        plugins: Vec::new(),
    };
    let first = before.is_none();
    let b = before.unwrap_or(&empty);
    let mut out = Vec::new();
    if first || b.controller != after.controller {
        out.push(PolicyChange {
            section: "controller".to_owned(),
            item: after.controller.to_string(),
            change: if first {
                PolicyChangeKind::Added
            } else {
                PolicyChangeKind::Changed
            },
        });
    }
    if first || b.defaults != after.defaults {
        out.push(PolicyChange {
            section: "defaults".to_owned(),
            item: String::new(),
            change: if first {
                PolicyChangeKind::Added
            } else {
                PolicyChangeKind::Changed
            },
        });
    }
    let canary = |d: &PolicyDocument| d.canary.iter().cloned().collect::<Vec<_>>();
    out.extend(keyed_changes("canary", &canary(b), &canary(after), |_| {
        String::new()
    }));
    out.extend(keyed_changes("window", &b.windows, &after.windows, |w| {
        w.name.clone()
    }));
    out.extend(keyed_changes("ring", &b.rings, &after.rings, |r| {
        r.name.clone()
    }));
    out.extend(keyed_changes("system", &b.systems, &after.systems, |s| {
        s.id.to_string()
    }));
    out.extend(keyed_changes("plugin", &b.plugins, &after.plugins, |p| {
        p.name.clone()
    }));
    out
}

pub(crate) fn policy_view(applied: &AppliedPolicy, roster: &[RosterEntry]) -> PolicyView {
    let policy = &applied.policy;
    let doc = policy.document();
    let mut ids: Vec<SystemId> = roster.iter().map(|r| r.id.clone()).collect();
    for id in policy.named_systems() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let mut order: Vec<&str> = policy.rings().iter().map(|r| r.name).collect();
    order.push(crate::policy::FLEET_RING);
    order.push(crate::policy::CONTROLLER_RING);
    let mut systems: Vec<SystemPolicyView> = ids
        .iter()
        .map(|id| {
            let eff = policy.effective(id);
            let ring = if id == &doc.controller {
                crate::policy::CONTROLLER_RING
            } else {
                eff.ring
            };
            SystemPolicyView {
                id: id.to_string(),
                host: roster.iter().find(|r| &r.id == id).map(|r| r.host.clone()),
                update: eff.update,
                channel: eff.channel,
                ring: ring.to_owned(),
                window: eff.window.map(|w| w.name.clone()),
            }
        })
        .collect();
    systems.sort_by_key(|s| {
        (
            order
                .iter()
                .position(|r| *r == s.ring)
                .unwrap_or(order.len()),
            s.host.clone().unwrap_or_default(),
        )
    });
    PolicyView {
        revision: policy.revision().to_owned(),
        origin: applied.origin.clone(),
        applied_at: applied.applied_at.clone(),
        applied_by: applied.actor.username.clone(),
        document: doc.clone(),
        systems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a";
    const NAS: &str = "01a2a399-c9ff-7c4f-acc3-6f0aba71b0b7";

    fn doc(extra: &str) -> PolicyDocument {
        RolloutPolicy::parse(&format!("controller = \"{CONTROLLER}\"\n{extra}"))
            .unwrap()
            .document()
            .clone()
    }

    #[test]
    fn a_first_apply_lists_everything_as_added() {
        let after = doc(&format!(
            "[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\n"
        ));
        let changes = diff(None, &after);
        let sections: Vec<(&str, PolicyChangeKind)> = changes
            .iter()
            .map(|c| (c.section.as_str(), c.change))
            .collect();
        assert!(sections.contains(&("controller", PolicyChangeKind::Added)));
        assert!(sections.contains(&("ring", PolicyChangeKind::Added)));
    }

    #[test]
    fn a_reapply_lists_only_what_changed() {
        let before = doc(&format!(
            "[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\n"
        ));
        let after = doc(&format!(
            "[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\nsoakMinutes = 30\n[[ring]]\nname = \"late\"\nsystems = [\"{CONTROLLER}\"]\n"
        ));
        let changes = diff(Some(&before), &after);
        assert_eq!(
            changes,
            vec![
                PolicyChange {
                    section: "ring".to_owned(),
                    item: "servers".to_owned(),
                    change: PolicyChangeKind::Changed,
                },
                PolicyChange {
                    section: "ring".to_owned(),
                    item: "late".to_owned(),
                    change: PolicyChangeKind::Added,
                },
            ]
        );
        assert!(diff(Some(&after), &after).is_empty());
    }
}
