use contract::ToolCtx;
use rollout::policy::UpdateMode;
use rollout::setting::{MODES, UPDATES_AUTO, mode_word};

use crate::build::txt;
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, ItemKey, SettingChoice, SettingPending,
};

#[derive(Debug, Clone, Copy)]
pub struct DeclaredSetting {
    pub name: &'static str,
    pub choices: fn() -> Vec<SettingChoice>,
}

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

pub const SETTINGS: &[DeclaredSetting] = &[DeclaredSetting {
    name: UPDATES_AUTO,
    choices: update_choices,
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
}
