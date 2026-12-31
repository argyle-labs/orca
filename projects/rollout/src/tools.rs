use crate::policy::{PolicyDocument, RolloutPolicy};
use anyhow::Context;

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum PolicyChangeKind {
    Added,
    Removed,
    Changed,
}

#[orca::object(
    eq,
    description = "One difference between the applied policy and the document being applied."
)]
pub struct PolicyChange {
    #[orca(
        description = "`controller`, `defaults`, `canary`, `window`, `ring`, `system` or `plugin`."
    )]
    pub section: String,
    #[orca(
        description = "The window, ring or plugin name, or the system id; empty for a single section."
    )]
    pub item: String,
    pub change: PolicyChangeKind,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum HandoverOutcome {
    #[orca(description = "The system held a policy naming another controller and dropped it.")]
    Retired,
    #[orca(description = "The system holds no rollout policy.")]
    NotHeld,
    #[orca(description = "The system already holds a policy naming this controller.")]
    Kept,
    #[orca(description = "The system could not be reached; it may still hold a stale policy.")]
    Unreachable,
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
