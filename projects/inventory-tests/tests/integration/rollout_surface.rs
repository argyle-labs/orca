const PLAN: &str = "01a2a399-ca06-7ad6-a284-a23c318451a6";

fn parses(args: &[&str]) -> bool {
    dispatch::cli::build_root(clap::Command::new("orca"))
        .try_get_matches_from(args)
        .is_ok()
}

#[test]
fn every_rollout_verb_parses_on_the_cli() {
    assert!(parses(&["orca", "rollout", "policy", "detail"]));
    assert!(parses(&["orca", "rollout", "policy", "apply"]));
    assert!(
        !parses(&["orca", "rollout", "policy", "apply", "--repo", "/srv/fleet"]),
        "the policy is read from the config repo's commit, never a working tree"
    );
    assert!(parses(&["orca", "rollout", "list", "--scope", "history"]));
    assert!(parses(&["orca", "rollout", "detail", PLAN]));
    assert!(parses(&[
        "orca",
        "rollout",
        "control",
        PLAN,
        "--action",
        "force",
        "--confirm"
    ]));
    assert!(
        !parses(&["orca", "rollout", "detail", "thor"]),
        "ids are UUIDs"
    );
    assert!(!parses(&[
        "orca", "rollout", "control", PLAN, "--action", "reboot"
    ]));
}

#[test]
fn rollout_controls_are_admin_and_views_are_not() {
    for name in ["rollout.control", "rollout.policy.apply"] {
        assert_eq!(dispatch::required_role(name), Some("admin"), "{name}");
    }
    for name in ["rollout.list", "rollout.detail", "rollout.policy.detail"] {
        assert_ne!(dispatch::required_role(name), Some("admin"), "{name}");
    }
}
