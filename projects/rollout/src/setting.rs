use anyhow::{Context, Result};
use config_source::propose::ProposeArgs;

use crate::policy::{POLICY_FILE, RolloutPolicy, UpdateMode};

pub const UPDATES_AUTO: &str = "updates.auto";
const DEFAULTS_HEADER: &str = "[defaults]";

pub const MODES: [UpdateMode; 3] = [UpdateMode::Manual, UpdateMode::Auto, UpdateMode::Protected];

inventory::submit! {
    config_source::propose::ProposableSetting {
        name: UPDATES_AUTO,
        document: POLICY_FILE,
        choices: &["manual", "auto", "protected"],
    }
}

#[must_use]
pub const fn mode_word(mode: UpdateMode) -> &'static str {
    match mode {
        UpdateMode::Manual => "manual",
        UpdateMode::Auto => "auto",
        UpdateMode::Protected => "protected",
    }
}

#[must_use]
pub fn parse_mode(word: &str) -> Option<UpdateMode> {
    MODES.into_iter().find(|m| mode_word(*m) == word)
}

fn is_table_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn is_update_key(line: &str) -> bool {
    line.trim_start()
        .strip_prefix("update")
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

pub fn with_default_update(source: &str, mode: UpdateMode) -> Result<String> {
    let setting = format!("update = \"{}\"", mode_word(mode));
    let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
    let header = lines.iter().position(|l| l.trim() == DEFAULTS_HEADER);
    if let Some(at) = header {
        let end = lines
            .iter()
            .skip(at + 1)
            .position(|l| is_table_header(l))
            .map_or(lines.len(), |n| at + 1 + n);
        let existing = (at + 1..end).find(|i| lines.get(*i).is_some_and(|l| is_update_key(l)));
        if let Some(line) = existing.and_then(|i| lines.get_mut(i)) {
            *line = setting;
        } else {
            lines.insert(at + 1, setting);
        }
    } else {
        lines.push(String::new());
        lines.push(DEFAULTS_HEADER.to_owned());
        lines.push(setting);
    }
    let mut edited = lines.join("\n");
    edited.push('\n');
    let parsed = RolloutPolicy::parse(&edited).map_err(|e| {
        anyhow::anyhow!(
            "the edited {POLICY_FILE} is invalid: {}",
            e.into_vec().join("; ")
        )
    })?;
    anyhow::ensure!(
        parsed.document().defaults.update == mode,
        "{POLICY_FILE} sets its defaults in a shape orca cannot edit; change `[defaults] update` by hand"
    );
    Ok(edited)
}

pub fn propose_update_mode(ctx: &contract::ToolCtx, mode: UpdateMode) -> Result<ProposeArgs> {
    let repo = db::pool::Db::process().read(config_source::sync::configured)?;
    let git =
        config_source::git::Git::new(&repo, config_source::sync::child_env(&ctx.config.env), None);
    let applied = db::pool::Db::process()
        .read(|conn| {
            config_source::fleet_docs::applied_document(
                conn,
                &git,
                repo.require_signed,
                POLICY_FILE,
            )
        })
        .context("the update setting edits the applied rollout policy")?;
    Ok(ProposeArgs {
        document: POLICY_FILE.to_owned(),
        text: with_default_update(&applied.text, mode)?,
        base: applied.commit,
        title: format!("Set fleet updates to {}", mode_word(mode)),
        setting: Some(UPDATES_AUTO.to_owned()),
        value: Some(mode_word(mode).to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = "019a0000-0000-7000-8000-0000000000c1";

    fn policy(defaults: &str) -> String {
        format!("controller = \"{CONTROLLER}\"\n{defaults}")
    }

    #[test]
    fn the_defaults_update_is_replaced_in_place() {
        let source = policy("\n[defaults]\nupdate = \"manual\"\nchannel = \"stable\"\n");
        let edited = with_default_update(&source, UpdateMode::Auto).unwrap();
        assert!(
            edited.contains("[defaults]\nupdate = \"auto\"\nchannel = \"stable\""),
            "{edited}"
        );
    }

    #[test]
    fn a_missing_defaults_table_or_key_is_added() {
        let edited = with_default_update(&policy(""), UpdateMode::Protected).unwrap();
        assert!(
            edited.ends_with("[defaults]\nupdate = \"protected\"\n"),
            "{edited}"
        );
        let keyless = policy("\n[defaults]\nchannel = \"stable\"\n");
        let edited = with_default_update(&keyless, UpdateMode::Auto).unwrap();
        assert!(
            edited.contains("[defaults]\nupdate = \"auto\"\n"),
            "{edited}"
        );
    }

    #[test]
    fn mode_words_round_trip() {
        for m in MODES {
            assert_eq!(parse_mode(mode_word(m)), Some(m));
        }
        assert_eq!(parse_mode("auto-rc"), None);
        let declared = inventory::iter::<config_source::propose::ProposableSetting>
            .into_iter()
            .find(|s| s.name == UPDATES_AUTO)
            .unwrap();
        let words: Vec<&str> = MODES.into_iter().map(mode_word).collect();
        assert_eq!(declared.choices, words.as_slice());
    }
}
