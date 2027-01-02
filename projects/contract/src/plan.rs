use crate::json_any::JsonAny;
use crate::risk::Risk;
use utils::json::JsonRpcValue;

#[orca_macros::object(
    eq,
    description = "One thing a verb would do. `target` is the addressable thing being changed (a host, a container, a datastore path), `action` what would happen to it."
)]
pub struct PlannedChange {
    #[orca(
        description = "What would be changed — a host, unit, container, path. Addressable, so an operator can tell two otherwise-identical changes apart."
    )]
    pub target: String,
    #[orca(description = "What would happen to it: `create`, `delete`, `overwrite`, `restart`, …")]
    pub action: String,
    #[orca(
        optional,
        description = "Optional specifics: old → new, sizes, counts."
    )]
    pub detail: Option<String>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "The fields an edit changes, with their values before and after."
    )]
    pub fields: Vec<FieldChange>,
}

#[orca_macros::object(
    eq,
    description = "One field an edit changes. A secret field says only that it changes."
)]
pub struct FieldChange {
    #[orca(description = "Dotted path of the field, as the API spells it.")]
    pub field: String,
    #[orca(optional, description = "The value now; absent when unset or unknown.")]
    pub before: Option<JsonAny>,
    #[orca(
        optional,
        description = "The value after; absent when the edit clears it."
    )]
    pub after: Option<JsonAny>,
    #[orca(
        default,
        skip_if = "std::ops::Not::not",
        description = "The field holds a secret, so neither value is shown."
    )]
    pub secret: bool,
}

impl FieldChange {
    #[must_use]
    pub fn new(field: String, before: Option<JsonRpcValue>, after: Option<JsonRpcValue>) -> Self {
        let shown = |value: JsonRpcValue| JsonAny(scrub::redact_json(value));
        Self {
            field,
            before: before.map(shown),
            after: after.map(shown),
            secret: false,
        }
    }

    #[must_use]
    pub const fn secret(field: String) -> Self {
        Self {
            field,
            before: None,
            after: None,
            secret: true,
        }
    }
}

impl PlannedChange {
    pub fn new(target: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            action: action.into(),
            detail: None,
            fields: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_fields(mut self, fields: Vec<FieldChange>) -> Self {
        self.fields = fields;
        self
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

#[orca_macros::object(
    eq,
    default,
    description = "What the operator must do before `activities.patch` runs the plan."
)]
#[orca(tag = "kind")]
pub enum Confirmation {
    #[default]
    #[orca(description = "A plain confirm.")]
    Click,
    #[orca(
        description = "Type `phrase` exactly and pass it to `activities.patch` as `confirmation`. The server compares; a client never does. `activities.patch` enforces it, and refusals; calling the verb directly without `dryRun` does not."
    )]
    Typed { phrase: String },
}

#[orca_macros::object(
    eq,
    description = "Why part of a plan cannot be applied. A plan with refusals can be shown but `activities.patch` refuses it."
)]
pub struct PlanRefusal {
    #[orca(description = "The target the refusal is about.")]
    pub item: String,
    pub reason: String,
}

#[orca_macros::object(
    omit_empty,
    description = "What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run.\n\n`dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes."
)]
pub struct ExecutionPlan {
    #[orca(description = "Always `true`. Nothing was changed.")]
    pub dry_run: bool,
    #[orca(description = "Canonical `<domain>.<verb>` name of the tool that was planned.")]
    pub tool: String,
    #[orca(description = "One-line human summary of the intent.")]
    pub summary: String,
    #[orca(
        default,
        description = "The changes this verb would make. **Empty means \"this verb has not implemented plan detail yet\"**, NOT \"nothing would change\" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them."
    )]
    pub changes: Vec<PlannedChange>,
    #[orca(
        description = "Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself."
    )]
    pub detailed: bool,
    #[orca(
        description = "The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for."
    )]
    pub inputs: JsonAny,
    #[orca(description = "How to actually apply it.")]
    pub how_to_execute: String,
    #[orca(
        optional,
        description = "Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call."
    )]
    pub plan_id: Option<utils::id::Id>,
    #[orca(default)]
    pub risk: Risk,
    #[orca(default)]
    pub confirmation: Confirmation,
    #[orca(
        optional,
        description = "When `activities.patch` starts answering `plan_expired`."
    )]
    pub expires_at: Option<utils::time::Timestamp>,
    #[orca(default)]
    pub refusals: Vec<PlanRefusal>,
    #[orca(
        default,
        description = "The api-surface ops applying the plan may call."
    )]
    pub reaches: Vec<String>,
    #[orca(
        optional,
        description = "The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args."
    )]
    pub replay: Option<JsonAny>,
    #[orca(
        optional,
        description = "Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since."
    )]
    pub revision: Option<String>,
}

impl ExecutionPlan {
    #[must_use]
    pub fn generic(tool: &str, inputs: JsonAny) -> Self {
        Self {
            dry_run: true,
            tool: tool.to_owned(),
            summary: format!("{tool} would run with the inputs below; nothing was changed"),
            changes: Vec::new(),
            detailed: false,
            inputs: scrub::redact_json(inputs.0).into(),
            how_to_execute: format!(
                "pass `planId` to `activities.patch`, or re-invoke {tool} without `dryRun`"
            ),
            plan_id: None,
            risk: Risk::default(),
            confirmation: Confirmation::default(),
            expires_at: None,
            refusals: Vec::new(),
            reaches: Vec::new(),
            replay: None,
            revision: None,
        }
    }

    #[must_use]
    pub fn replaying(mut self, args: JsonAny) -> Self {
        self.replay = Some(args);
        self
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

pub const DRY_RUN_FIELD: &str = "dryRun";

pub const APPLY_CONFIRMED_FIELD: &str = "applyConfirmed";

const REMOVED_EXECUTE_FIELD: &str = "execute";

pub fn dry_run_requested(args: &JsonRpcValue) -> Result<bool, crate::OrcaError> {
    refuse_non_canonical_switches(args)?;
    match args.get(DRY_RUN_FIELD) {
        None => Ok(false),
        Some(JsonRpcValue::Bool(b)) => Ok(*b),
        Some(other) => Err(crate::OrcaError::invalid(format!(
            "{DRY_RUN_FIELD} must be a boolean, got {other}"
        ))
        .with_code(crate::ErrorCode::ArgsInvalid)
        .with_field(DRY_RUN_FIELD)),
    }
}

pub fn refuse_non_canonical_switches(args: &JsonRpcValue) -> Result<(), crate::OrcaError> {
    let Some(obj) = args.as_object() else {
        return Ok(());
    };
    let Some((key, message)) = obj
        .keys()
        .find_map(|key| switch_refusal(key).map(|message| (key, message)))
    else {
        return Ok(());
    };
    Err(crate::OrcaError::invalid(message)
        .with_code(crate::ErrorCode::ArgsSwitchSpelling)
        .with_field(key.clone()))
}

fn switch_refusal(key: &str) -> Option<String> {
    let folded = switch_fold(key);
    if folded == switch_fold(REMOVED_EXECUTE_FIELD) {
        return Some(format!(
            "`{key}` was removed: changes apply by default; pass `{DRY_RUN_FIELD}: true` to preview"
        ));
    }
    if folded == switch_fold(APPLY_CONFIRMED_FIELD) {
        return Some(format!("`{key}` is set by core, not the caller"));
    }
    (key != DRY_RUN_FIELD && folded == switch_fold(DRY_RUN_FIELD))
        .then(|| format!("`{key}` is not a recognised switch; spell it `{DRY_RUN_FIELD}`"))
}

fn switch_fold(key: &str) -> String {
    key.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(key: &str, value: bool) -> crate::OrcaError {
        let err = dry_run_requested(&serde_json::json!({ key: value })).expect_err(key);
        assert_eq!(
            err.code,
            Some(crate::ErrorCode::ArgsSwitchSpelling),
            "{key}"
        );
        assert_eq!(err.field.as_deref(), Some(key));
        err
    }

    #[test]
    fn every_misspelled_dry_run_is_refused_naming_the_canonical_key() {
        for key in ["dry_run", "DRY_RUN", "dry-run", "DryRun", "dryrun"] {
            for value in [true, false] {
                let err = refusal(key, value);
                assert!(err.message.contains("spell it `dryRun`"), "{err}");
            }
        }
    }

    #[test]
    fn every_spelling_of_execute_is_refused_as_removed() {
        for key in ["execute", "Execute", "EXECUTE", "_execute", "execute-"] {
            for value in [true, false] {
                let err = refusal(key, value);
                assert_eq!(
                    err.message,
                    format!(
                        "`{key}` was removed: changes apply by default; pass `dryRun: true` to preview"
                    )
                );
            }
        }
    }

    #[test]
    fn a_caller_cannot_claim_core_confirmation() {
        for key in [APPLY_CONFIRMED_FIELD, "apply_confirmed"] {
            assert!(refusal(key, true).message.contains("set by core"));
        }
    }

    #[test]
    fn dry_run_is_read() {
        assert!(dry_run_requested(&serde_json::json!({ DRY_RUN_FIELD: true })).unwrap());
        assert!(!dry_run_requested(&serde_json::json!({ DRY_RUN_FIELD: false })).unwrap());
        assert!(!dry_run_requested(&serde_json::json!({ "n": 1 })).unwrap());
        assert!(dry_run_requested(&serde_json::json!({ DRY_RUN_FIELD: "yes" })).is_err());
    }

    #[test]
    fn generic_plan_is_honest_about_having_no_detail() {
        let p = ExecutionPlan::generic("shares.patch", JsonAny::default());
        assert!(p.dry_run);
        assert!(!p.detailed, "generic plan must not claim to be detailed");
        assert!(
            p.changes.is_empty(),
            "generic plan must not invent changes it cannot know"
        );
        assert!(p.how_to_execute.contains(DRY_RUN_FIELD));
    }

    #[test]
    fn plan_never_echoes_a_secret_but_keeps_the_key() {
        let inputs = serde_json::json!({
            "name": "canary.probe",
            "backend": "inline",
            "value": "CANARY-VALUE-12345",
        });
        let p = ExecutionPlan::generic("secrets.create", inputs.into());
        let text = serde_json::to_string(&p).expect("serialize plan");
        assert!(
            !text.contains("CANARY-VALUE-12345"),
            "secret echoed in plan: {text}"
        );
        assert!(text.contains("\"value\""), "key was dropped: {text}");
        assert_eq!(p.inputs.0["value"], scrub::REDACTED);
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
        let p = ExecutionPlan::generic("shares.create", inputs.into());
        let text = serde_json::to_string(&p).expect("serialize plan");
        assert!(
            !text.contains("CANARY-VALUE-12345"),
            "nested secret echoed in plan: {text}"
        );
        assert_eq!(p.inputs.0["host"], "ct/107");
        assert_eq!(p.inputs.0["shares"][0]["path"], "/mnt/a");
        assert_eq!(p.inputs.0["shares"][1]["path"], "/mnt/b");
    }

    #[test]
    fn redaction_survives_attaching_change_detail() {
        let inputs = serde_json::json!({ "token": "CANARY-VALUE-12345" });
        let p = ExecutionPlan::generic("secrets.patch", inputs.into()).detailed(
            "would replace 1 secret",
            vec![PlannedChange::new("secret", "overwrite")],
        );
        let text = serde_json::to_string(&p).expect("serialize plan");
        assert!(!text.contains("CANARY-VALUE-12345"), "{text}");
    }

    #[test]
    fn detailed_plan_flips_the_flag_and_keeps_changes() {
        let p = ExecutionPlan::generic("shares.patch", JsonAny::default()).detailed(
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
        let p = ExecutionPlan::generic("shares.delete", JsonAny::default());
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("\"dryRun\":true"), "got {json}");
        let back: ExecutionPlan = serde_json::from_str(&json).unwrap();
        assert!(back.dry_run);
        assert!(!back.detailed);
    }
}
