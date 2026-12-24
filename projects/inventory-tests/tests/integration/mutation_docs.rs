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
