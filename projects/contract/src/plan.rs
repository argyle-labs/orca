//! The dry-run plan an execute-gated tool returns when invoked with
//! `dryRun: true`.
//!
//! A dry run must describe what the verb would change and change nothing. This
//! is the shape that description takes, so every surface (REST, MCP, CLI, peacock) renders one
//! thing rather than each verb inventing its own "would have" payload.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::json_any::JsonAny;
use crate::risk::Risk;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One thing a verb would do. `target` is the addressable thing being changed (a host, a container, a datastore path), `action` what would happen to it."
)]
pub struct PlannedChange {
    #[schemars(
        description = "What would be changed — a host, unit, container, path. Addressable, so an operator can tell two otherwise-identical changes apart."
    )]
    pub target: String,
    #[schemars(
        description = "What would happen to it: `create`, `delete`, `overwrite`, `restart`, …"
    )]
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Optional specifics: old → new, sizes, counts.")]
    pub detail: Option<String>,
}

impl PlannedChange {
    pub fn new(target: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            action: action.into(),
            detail: None,
        }
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[schemars(description = "What the operator must do before `plan.apply` runs the plan.")]
pub enum Confirmation {
    #[default]
    #[schemars(description = "A plain confirm.")]
    Click,
    #[schemars(
        description = "Type `phrase` exactly and pass it to `plan.apply` as `confirmation`. The server compares; a client never does. `plan.apply` enforces it, and refusals; calling the verb directly without `dryRun` does not."
    )]
    Typed { phrase: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Why part of a plan cannot be applied. A plan with refusals can be shown but `plan.apply` refuses it."
)]
pub struct PlanRefusal {
    #[schemars(description = "The target the refusal is about.")]
    pub item: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run.\n\n`dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes."
)]
pub struct ExecutionPlan {
    #[schemars(description = "Always `true`. Nothing was changed.")]
    pub dry_run: bool,
    #[schemars(description = "Canonical `<domain>.<verb>` name of the tool that was planned.")]
    pub tool: String,
    #[schemars(description = "One-line human summary of the intent.")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "The changes this verb would make. **Empty means \"this verb has not implemented plan detail yet\"**, NOT \"nothing would change\" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them."
    )]
    pub changes: Vec<PlannedChange>,
    #[schemars(
        description = "Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself."
    )]
    pub detailed: bool,
    #[schemars(
        description = "The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for."
    )]
    pub inputs: JsonAny,
    #[schemars(description = "How to actually apply it.")]
    pub how_to_execute: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Pass to `plan.apply` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call."
    )]
    pub plan_id: Option<utils::id::Id>,
    #[serde(default)]
    pub risk: Risk,
    #[serde(default)]
    pub confirmation: Confirmation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Unix milliseconds after which `plan.apply` answers `plan_expired`.")]
    pub expires_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<PlanRefusal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The api-surface ops applying the plan may call.")]
    pub reaches: Vec<String>,
}

impl ExecutionPlan {
    /// The generic plan used when a gated verb has not implemented its own.
    /// Deliberately honest: `detailed: false` and no invented changes.
    ///
    /// `inputs` is redacted here, because this is the one constructor every
    /// gated verb's dry-run funnels through. Echoing args verbatim printed
    /// `secrets.upsert.value`, `spec.update.token`, `model.create.apiKey` and
    /// friends straight to stdout and into anything that logged the plan; a
    /// per-verb fix would have leaked again on the next verb added.
    #[must_use]
    pub fn generic(tool: &str, inputs: JsonAny) -> Self {
        Self {
            dry_run: true,
            tool: tool.to_owned(),
            summary: format!("{tool} would run with the inputs below; nothing was changed"),
            changes: Vec::new(),
            detailed: false,
            inputs: utils::scrub::redact_json(inputs.0).into(),
            how_to_execute: format!(
                "pass `planId` to `plan.apply`, or re-invoke {tool} without `dryRun`"
            ),
            plan_id: None,
            risk: Risk::default(),
            confirmation: Confirmation::default(),
            expires_at_ms: None,
            refusals: Vec::new(),
            reaches: Vec::new(),
        }
    }

    #[must_use]
    pub fn refuse(mut self, item: impl Into<String>, reason: impl Into<String>) -> Self {
        self.refusals.push(PlanRefusal {
            item: item.into(),
            reason: reason.into(),
        });
        self
    }

    #[must_use]
    pub fn detailed(mut self, summary: impl Into<String>, changes: Vec<PlannedChange>) -> Self {
        self.summary = summary.into();
        self.changes = changes;
        self.detailed = true;
        self
    }
}

/// Execute opt-in field, accepted and ignored; [`DRY_RUN_FIELD`] is the opt-in.
pub const EXECUTE_FIELD: &str = "execute";

/// Field name of the universal dry-run opt-in, in wire (camelCase) form. Gated
/// verbs execute by default; `dryRun: true` returns an [`ExecutionPlan`].
pub const DRY_RUN_FIELD: &str = "dryRun";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_plan_is_honest_about_having_no_detail() {
        let p = ExecutionPlan::generic("backup.run", JsonAny::default());
        assert!(p.dry_run);
        assert!(!p.detailed, "generic plan must not claim to be detailed");
        assert!(
            p.changes.is_empty(),
            "generic plan must not invent changes it cannot know"
        );
        assert!(p.how_to_execute.contains(DRY_RUN_FIELD));
        assert!(!p.how_to_execute.contains("execute: true"));
    }

    /// The measured defect: `printf 'CANARY-VALUE-12345' | orca secrets upsert
    /// … --value-stdin` printed the literal secret in the dry-run output.
    #[test]
    fn plan_never_echoes_a_secret_but_keeps_the_key() {
        let inputs = serde_json::json!({
            "name": "canary.probe",
            "backend": "inline",
            "value": "CANARY-VALUE-12345",
        });
        let p = ExecutionPlan::generic("secrets.upsert", inputs.into());
        let text = serde_json::to_string(&p).expect("serialize plan");
        assert!(
            !text.contains("CANARY-VALUE-12345"),
            "secret echoed in plan: {text}"
        );
        // The key must survive — a dry-run that drops the field lies about
        // which inputs would be written.
        assert!(text.contains("\"value\""), "key was dropped: {text}");
        assert_eq!(p.inputs.0["value"], utils::scrub::REDACTED);
        assert_eq!(p.inputs.0["name"], "canary.probe");
        assert_eq!(p.inputs.0["backend"], "inline");
    }

    #[test]
    fn plan_redacts_secrets_nested_in_objects_and_arrays() {
        let inputs = serde_json::json!({
            "host": "ct/107",
            "auth": { "apiKey": "CANARY-VALUE-12345" },
            "shares": [
                { "path": "/mnt/a", "password": "CANARY-VALUE-12345" },
                { "path": "/mnt/b", "nested": { "refresh_token": "CANARY-VALUE-12345" } },
            ],
        });
        let p = ExecutionPlan::generic("storage.share.create", inputs.into());
        let text = serde_json::to_string(&p).expect("serialize plan");
        assert!(
            !text.contains("CANARY-VALUE-12345"),
            "nested secret echoed in plan: {text}"
        );
        // Control: the addressing fields an operator confirms against are intact.
        assert_eq!(p.inputs.0["host"], "ct/107");
        assert_eq!(p.inputs.0["shares"][0]["path"], "/mnt/a");
        assert_eq!(p.inputs.0["shares"][1]["path"], "/mnt/b");
    }

    #[test]
    fn redaction_survives_attaching_change_detail() {
        // `detailed()` must not reconstruct `inputs` from the raw args.
        let inputs = serde_json::json!({ "token": "CANARY-VALUE-12345" });
        let p = ExecutionPlan::generic("spec.update", inputs.into()).detailed(
            "would replace 1 spec",
            vec![PlannedChange::new("spec", "overwrite")],
        );
        let text = serde_json::to_string(&p).expect("serialize plan");
        assert!(!text.contains("CANARY-VALUE-12345"), "{text}");
    }

    #[test]
    fn detailed_plan_flips_the_flag_and_keeps_changes() {
        let p = ExecutionPlan::generic("backup.restore", JsonAny::default()).detailed(
            "would overwrite 2 paths",
            vec![
                PlannedChange::new("ct/107:/config", "overwrite").with_detail("4669 files"),
                PlannedChange::new("ct/107:/data", "overwrite"),
            ],
        );
        assert!(p.detailed);
        assert_eq!(p.changes.len(), 2);
        assert_eq!(p.changes[0].detail.as_deref(), Some("4669 files"));
        assert_eq!(p.summary, "would overwrite 2 paths");
    }

    #[test]
    fn plan_round_trips_and_keeps_dry_run_visible() {
        // dryRun must survive serialization: it is the one field a caller that
        // cannot distinguish response shapes structurally branches on.
        let p = ExecutionPlan::generic("storage.share.delete", JsonAny::default());
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("\"dryRun\":true"), "got {json}");
        let back: ExecutionPlan = serde_json::from_str(&json).unwrap();
        assert!(back.dry_run);
        assert!(!back.detailed);
    }
}
