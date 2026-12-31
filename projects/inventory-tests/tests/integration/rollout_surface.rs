#[test]
fn rollout_controls_are_admin_and_views_are_not() {
    for name in ["rollout.control", "rollout.policy.apply"] {
        assert_eq!(dispatch::required_role(name), Some("admin"), "{name}");
    }
    for name in ["rollout.list", "rollout.detail", "rollout.policy.detail"] {
        assert_ne!(dispatch::required_role(name), Some("admin"), "{name}");
    }
}
