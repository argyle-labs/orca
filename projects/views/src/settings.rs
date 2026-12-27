use contract::{JsonAny, OrcaError, ToolCtx};
use derive_tool::orca_tool;
use rollout::policy::UpdateMode;
use rollout::setting::{MODES, UPDATES_AUTO, mode_word, parse_mode};

use crate::args::SettingPlanArgs;
use crate::build::txt;
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, ItemKey, PlanView, SettingChoice, SettingPending,
};

#[derive(Debug, Clone, Copy)]
pub struct DeclaredSetting {
    pub name: &'static str,
    pub verb: &'static str,
    pub choices: fn() -> Vec<SettingChoice>,
    pub args: fn(&ToolCtx, &str) -> anyhow::Result<JsonAny>,
}

const PROPOSE_VERB: &str = "config.source.propose";

const fn mode_label(mode: UpdateMode) -> &'static str {
    match mode {
        UpdateMode::Manual => "Manual",
        UpdateMode::Auto => "Automatic, in each system's maintenance window",
        UpdateMode::Protected => "Never, not even when forced",
    }
}

fn update_choices() -> Vec<SettingChoice> {
    MODES
        .into_iter()
        .map(|m| SettingChoice::new(mode_word(m), mode_label(m)))
        .collect()
}

fn update_args(ctx: &ToolCtx, value: &str) -> anyhow::Result<JsonAny> {
    let mode = parse_mode(value).ok_or_else(|| {
        OrcaError::invalid(format!("`{value}` is not a choice of {UPDATES_AUTO}"))
    })?;
    let args = rollout::setting::propose_update_mode(ctx, mode)?;
    Ok(JsonAny(serde_json::to_value(args)?))
}

pub const SETTINGS: &[DeclaredSetting] = &[DeclaredSetting {
    name: UPDATES_AUTO,
    verb: PROPOSE_VERB,
    choices: update_choices,
    args: update_args,
}];

#[must_use]
pub fn declared(name: &str) -> Option<&'static DeclaredSetting> {
    SETTINGS.iter().find(|s| s.name == name)
}

#[derive(Debug)]
pub(crate) struct SettingState<'a> {
    pub(crate) key: ItemKey,
    pub(crate) name: &'a str,
    pub(crate) current: &'a str,
    pub(crate) window: Option<&'a str>,
    pub(crate) pending: Option<&'a config_source::propose::Proposal>,
}

fn pending_view(p: &config_source::propose::Proposal) -> SettingPending {
    let value = p.value.clone().unwrap_or_default();
    SettingPending {
        label: txt(&format!("{value}: pending your approval")),
        value,
        url: p.change.url.clone(),
    }
}

#[must_use]
pub(crate) fn setting_offer(ctx: &ToolCtx, state: SettingState<'_>) -> Option<AllowedAction> {
    let setting = declared(state.name)?;
    let reason = if state.pending.is_some() {
        Some("A change to this setting waits for review; it takes effect once merged and applied.")
    } else if !crate::source::is_admin(ctx) {
        Some("Only an admin can propose a change to this setting.")
    } else {
        None
    };
    Some(AllowedAction {
        key: state.key,
        label: txt("Automatic updates"),
        aria_label: txt("Choose how updates are applied"),
        intent: ActionIntent::Secondary,
        available: reason.is_none(),
        reason: reason.map(txt),
        opens: ActionOpens::Setting {
            name: setting.name.to_owned(),
            current: state.current.to_owned(),
            window: state.window.map(str::to_owned),
            choices: (setting.choices)(),
            pending: state.pending.map(pending_view),
        },
    })
}

#[orca_tool(
    id = "019f8d43-6e5c-7f0a-9b32-4c5d6e7f8094",
    domain = "setting",
    verb = "plan",
    role = "read",
    local_only = true,
    execute_gated = false,
    data_mutation = false,
    description = "Plans changing a setting a view offered (`opens.kind = setting`): checks `value` is one of its choices, runs the setting's verb as a dry run and answers the same plan `action.plan` does, which `plan.apply` runs. Settings are declared by the server; the verb's own role checks apply. `updates.auto` proposes the change to `config/_fleet/rollout.toml` as a change request on the config repo's forge; its value changes only once that is merged with an admin-signed commit and applied."
)]
async fn setting_plan_verb(args: SettingPlanArgs, ctx: &ToolCtx) -> anyhow::Result<PlanView> {
    let SettingPlanArgs { name, value } = args;
    let setting = declared(&name).ok_or_else(|| {
        OrcaError::not_found(format!("`{name}` is not a setting this server declares"))
            .with_code("setting.unknown")
    })?;
    anyhow::ensure!(
        (setting.choices)().iter().any(|c| c.value == value),
        OrcaError::invalid(format!("`{value}` is not a choice of {name}"))
            .with_code("setting.choice")
    );
    let call = (setting.args)(ctx, &value)?;
    crate::actions::dry_run_plan(setting.verb, &call, ctx).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn proposal() -> config_source::propose::Proposal {
        config_source::propose::Proposal {
            id: "p1".into(),
            document: "rollout.toml".into(),
            branch: "orca/propose/p1".into(),
            commit: "c".repeat(40),
            change: contract::change_host::ChangeRequest {
                change: contract::change_host::ChangeRef {
                    repo_url: "https://g/o/r".into(),
                    number: 7,
                },
                url: "https://g/o/r/pulls/7".into(),
                status: contract::change_host::ChangeStatus::Open,
            },
            setting: Some(UPDATES_AUTO.into()),
            value: Some("auto".into()),
        }
    }

    fn state(pending: Option<&config_source::propose::Proposal>) -> SettingState<'_> {
        SettingState {
            key: ItemKey::of(&["updates", "auto"]),
            name: UPDATES_AUTO,
            current: "manual",
            window: None,
            pending,
        }
    }

    #[test]
    fn updates_auto_is_declared_with_the_three_policy_modes() {
        let s = declared(UPDATES_AUTO).unwrap();
        assert_eq!(s.verb, PROPOSE_VERB);
        let values: Vec<String> = (s.choices)().into_iter().map(|c| c.value).collect();
        assert_eq!(values, ["manual", "auto", "protected"]);
        assert!(declared("nothing.here").is_none());
    }

    #[test]
    fn a_pending_change_shows_its_link_and_keeps_the_applied_value() {
        let ctx = tool_registry::test_ctx();
        let p = proposal();
        let offer = setting_offer(&ctx, state(Some(&p))).unwrap();
        assert!(!offer.available);
        let ActionOpens::Setting {
            current, pending, ..
        } = offer.opens
        else {
            panic!("a setting offer");
        };
        assert_eq!(current, "manual");
        let pending = pending.unwrap();
        assert_eq!(pending.value, "auto");
        assert_eq!(pending.url, "https://g/o/r/pulls/7");
        assert_eq!(pending.label, txt("auto: pending your approval"));
    }

    #[test]
    fn without_a_pending_change_an_admin_may_change_it() {
        let ctx = tool_registry::test_ctx();
        let offer = setting_offer(&ctx, state(None)).unwrap();
        assert_eq!(offer.available, crate::source::is_admin(&ctx));
        assert!(matches!(
            offer.opens,
            ActionOpens::Setting { pending: None, .. }
        ));
    }

    #[tokio::test]
    async fn an_unknown_setting_or_choice_is_refused_before_anything_runs() {
        let ctx = tool_registry::test_ctx();
        let unknown = setting_plan_verb(
            SettingPlanArgs {
                name: "nothing.here".into(),
                value: "x".into(),
            },
            &ctx,
        )
        .await;
        assert!(unknown.is_err());
        let bad = setting_plan_verb(
            SettingPlanArgs {
                name: UPDATES_AUTO.into(),
                value: "auto-rc".into(),
            },
            &ctx,
        )
        .await
        .unwrap_err();
        assert!(format!("{bad:#}").contains("not a choice"));
    }
}
