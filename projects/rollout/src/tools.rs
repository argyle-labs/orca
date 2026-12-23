use std::path::Path;

use anyhow::{Context, Result};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system::update_state::Channel;

use crate::policy::{POLICY_FILE, PolicyDocument, RolloutPolicy, UpdateMode};
use crate::store::{self, AppliedPolicy, PolicyActor};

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
        description = "The ring it rolls in: `canary`, a named ring, or `fleet` for systems in no ring."
    )]
    pub ring: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The maintenance window that gates it; absent means any time.")]
    pub window: Option<String>,
}

#[derive::orca_struct(args)]
#[derive(Debug)]
pub struct PolicyApplyArgs {
    #[arg(long)]
    #[orca(
        description = "Path to the meerkat checkout root (the dir containing `config/`). The policy is read from `config/_fleet/rollout.toml`."
    )]
    pub repo: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PolicyApplyOutcome {
    #[schemars(description = "Dry run: the document is valid and would be applied.")]
    Validated,
    #[schemars(description = "The document is now the applied policy.")]
    Applied,
    #[schemars(description = "The applied policy already has this revision.")]
    Unchanged,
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
}

#[orca_tool(
    id = "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a",
    domain = "rollout.policy",
    verb = "detail",
    description = "Show the applied fleet update policy: the meerkat document, its revision, who applied it, and what it means for every system (update mode, channel, ring, maintenance window). Read-only."
)]
fn rollout_policy_detail(
    _args: PolicyDetailArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PolicyDetailOutput> {
    let Some(applied) = db::pool::Db::process().read(store::load_policy)? else {
        return Ok(PolicyDetailOutput {
            policy: None,
            note: Some(
                "no rollout policy applied; write config/_fleet/rollout.toml in meerkat and run `orca rollout policy apply --repo <checkout>`"
                    .to_owned(),
            ),
        });
    };
    let roster = roster();
    Ok(PolicyDetailOutput {
        policy: Some(policy_view(&applied, &roster)),
        note: None,
    })
}

#[orca_tool(
    id = "01a2a399-c9fc-7657-ae21-c232e0ff7bae",
    domain = "rollout.policy",
    verb = "apply",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "[MUTATES STATE] Validate and apply the fleet update policy from a meerkat checkout (`config/_fleet/rollout.toml`). Every problem in the document is reported at once and nothing is applied unless it is all valid. The applying operator's authority is what automatic rolls act with. `dryRun` validates without applying."
)]
fn rollout_policy_apply(
    args: PolicyApplyArgs,
    ctx: &contract::ToolCtx,
) -> Result<PolicyApplyOutput> {
    let PolicyApplyArgs { repo } = args;
    let path = config_source::fleet_docs::fleet_document_path(Path::new(&repo), POLICY_FILE);
    let source = std::fs::read_to_string(&path)
        .with_context(|| format!("read rollout policy {}", path.display()))?;
    let origin = path.display().to_string();
    let policy = RolloutPolicy::parse(&source)?;
    let db = db::pool::Db::process();
    let previous_revision = db
        .read(store::load_policy)
        .ok()
        .flatten()
        .map(|p| p.policy.revision().to_owned());
    let outcome = if ctx.dry_run() {
        PolicyApplyOutcome::Validated
    } else if previous_revision.as_deref() == Some(policy.revision()) {
        PolicyApplyOutcome::Unchanged
    } else {
        let caller = ctx.caller().context(
            "applying a rollout policy needs an authenticated operator: automatic rolls act with the applier's authority",
        )?;
        let actor = PolicyActor {
            user_id: caller.user_id,
            username: caller.username,
        };
        db.write(|conn| store::save_policy(conn, &source, &origin, &actor))?;
        PolicyApplyOutcome::Applied
    };
    Ok(PolicyApplyOutput {
        outcome,
        revision: policy.revision().to_owned(),
        previous_revision,
        origin,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RosterEntry {
    pub id: String,
    pub host: String,
}

fn roster() -> Vec<RosterEntry> {
    mesh::fleet_targets::fleet_targets()
        .map(|targets| {
            targets
                .into_iter()
                .map(|t| RosterEntry {
                    id: t.peer_id,
                    host: t.host,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn policy_view(applied: &AppliedPolicy, roster: &[RosterEntry]) -> PolicyView {
    let policy = &applied.policy;
    let doc = policy.document();
    let mut ids: Vec<system::system_id::SystemId> =
        roster.iter().filter_map(|r| r.id.parse().ok()).collect();
    let named = doc
        .rings
        .iter()
        .flat_map(|r| r.systems.iter())
        .chain(doc.canary.iter().flat_map(|c| c.systems.iter()))
        .chain(doc.systems.iter().map(|s| &s.id))
        .chain(doc.plugins.iter().flat_map(|p| p.systems.iter()));
    for id in named {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let order: Vec<&str> = policy.rings().iter().map(|r| r.name).collect();
    let mut systems: Vec<SystemPolicyView> = ids
        .iter()
        .map(|id| {
            let eff = policy.effective(id);
            SystemPolicyView {
                id: id.to_string(),
                host: roster
                    .iter()
                    .find(|r| r.id == id.as_str())
                    .map(|r| r.host.clone()),
                update: eff.update,
                channel: eff.channel,
                ring: eff.ring.to_owned(),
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
