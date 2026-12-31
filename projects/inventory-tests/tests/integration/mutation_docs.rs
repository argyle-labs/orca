use dispatch::ToolRegistration;
use dispatch::verb_meta::VerbMeta;

#[test]
fn every_data_mutation_verb_is_marked_mutating() {
    let mutations = dispatch::data_mutation_names();
    assert!(
        !mutations.is_empty(),
        "no tool is data_mutation — the inventory is not linked and this test \
         would pass vacuously"
    );
    let mut unmarked: Vec<&str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .filter(|entry| mutations.contains(&entry.name))
        .filter(|entry| !VerbMeta::of_tool((entry.make_erased)().as_ref()).mutates())
        .map(|entry| entry.name)
        .collect();
    unmarked.sort_unstable();
    assert!(unmarked.is_empty(), "{unmarked:#?}");
}

#[test]
fn no_description_carries_a_bracketed_marker() {
    let mut marked: Vec<&str> = inventory::iter::<ToolRegistration>
        .into_iter()
        .filter(|entry| (entry.make_erased)().description().starts_with('['))
        .map(|entry| entry.name)
        .collect();
    marked.sort_unstable();
    assert!(
        marked.is_empty(),
        "verb metadata lives in VerbMeta, not in description markers: {marked:#?}"
    );
}

#[test]
fn every_verb_carrying_a_secret_is_sensitive() {
    let sensitive = |name: &str| {
        inventory::iter::<ToolRegistration>
            .into_iter()
            .find(|entry| entry.name == name)
            .map_or_else(
                || panic!("{name} is not registered"),
                |entry| VerbMeta::of_tool((entry.make_erased)().as_ref()).sensitive,
            )
    };
    for name in [
        "auth.login",
        "auth.session.create",
        "models.create",
        "models.patch",
        "plugin.data.update",
        "schema.create",
        "secrets.create",
        "secrets.patch",
        "secrets.reveals.create",
        "storage.share.update",
        "users.create",
        "users.tokens.create",
    ] {
        assert!(sensitive(name), "{name} handles secret material");
    }
}

#[test]
fn verb_metadata_matches_what_core_enforces() {
    dispatch::tool_roles::install(dispatch::role_table());
    dispatch::tool_roles::install_second_factor(dispatch::second_factor_names());
    let local_only = dispatch::local_only_names();
    let mut drift = Vec::new();
    for entry in inventory::iter::<ToolRegistration>
        .into_iter()
        .filter(|entry| dispatch::tool_exists(entry.name))
    {
        let tool = (entry.make_erased)();
        let meta = VerbMeta::of_tool(tool.as_ref());
        let name = entry.name;
        if meta.role.as_str() != dispatch::tool_roles::required_role(name) {
            drift.push(format!("{name}: role {}", meta.role.as_str()));
        }
        if meta.second_factor != dispatch::tool_roles::requires_fresh_second_factor(name) {
            drift.push(format!("{name}: second factor"));
        }
        if meta.local_only() != local_only.contains(&name) {
            drift.push(format!("{name}: local only"));
        }
        if meta.sensitive != tool.sensitive() {
            drift.push(format!("{name}: sensitive"));
        }
    }
    assert!(drift.is_empty(), "{drift:#?}");
}
