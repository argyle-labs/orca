use std::collections::BTreeSet;

use contract::view::{UNORDERED, ViewField, ViewVerb};
use orca_server as _;
use tool_registry::resource::{RestRoute, rest_routes};

const EXPECTED_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/server_tool_names"
);

fn expected_names() -> std::io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(EXPECTED_DIR)? {
        let text = std::fs::read_to_string(entry?.path())?;
        names.extend(
            text.lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(names)
}

#[test]
fn the_server_links_every_tool_hosting_crate() -> std::io::Result<()> {
    let linked: BTreeSet<String> = dispatch::names().into_iter().map(str::to_owned).collect();
    let expected = expected_names()?;
    let missing: Vec<&String> = expected.difference(&linked).collect();
    let unexpected: Vec<&String> = linked.difference(&expected).collect();
    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "tool set drifted from fixtures/server_tool_names/<domain>.txt\nmissing: {missing:?}\nunexpected: {unexpected:?}"
    );
    Ok(())
}

#[test]
fn every_resource_has_at_most_one_own_route_per_method() {
    let own: Vec<&RestRoute> = rest_routes().filter(|route| route.is_own()).collect();
    let repeated: Vec<(&str, &str)> = own
        .iter()
        .enumerate()
        .filter(|(index, route)| {
            own.iter()
                .take(*index)
                .any(|other| other.resource == route.resource && other.method == route.method)
        })
        .map(|(_, route)| (route.tool, route.path))
        .collect();
    assert!(
        repeated.is_empty(),
        "own routes repeating a resource's method: {repeated:?}"
    );
}

#[test]
fn every_core_resource_declares_its_nav_place_or_stays_out_of_nav() {
    let document = tool_registry::views::views(&dispatch::v1::document());
    assert!(!document.views.is_empty());
    let undeclared: Vec<&str> = document
        .views
        .values()
        .filter(|view| view.nav && view.order == UNORDERED)
        .map(|view| view.resource.as_str())
        .collect();
    assert!(
        undeclared.is_empty(),
        "add `view(group = ..., order = ...)` or `view(nav = false)` to the type of: {undeclared:?}"
    );
}

#[test]
fn every_list_a_client_draws_has_columns() {
    let document = tool_registry::views::views(&dispatch::v1::document());
    let listed = document
        .views
        .values()
        .filter(|view| view.verbs.contains_key(&ViewVerb::List))
        .map(|view| (view.path.as_str(), &view.columns));
    let related = document
        .views
        .values()
        .flat_map(|view| &view.related)
        .filter(|related| related.many)
        .map(|related| (related.path.as_str(), &related.columns));
    let empty: Vec<&str> = listed
        .chain(related)
        .filter(|(_, columns)| columns.is_empty())
        .map(|(path, _)| path)
        .collect();
    assert!(empty.is_empty(), "lists with no columns: {empty:?}");
}

const SHORT_LISTS: [(&str, &str); 0] = [];

#[test]
fn every_nav_list_has_three_columns_or_says_why_not() {
    let document = tool_registry::views::views(&dispatch::v1::document());
    let short: Vec<&str> = document
        .views
        .values()
        .filter(|view| view.nav && !view.singleton && view.columns.len() < 3)
        .map(|view| view.resource.as_str())
        .collect();
    let explained: Vec<&str> = SHORT_LISTS.iter().map(|(resource, _)| *resource).collect();
    assert_eq!(short, explained, "each short list needs its reason");
}

fn field_descriptions(fields: &[ViewField]) -> Vec<&str> {
    fields
        .iter()
        .flat_map(|field| {
            field
                .description
                .as_deref()
                .into_iter()
                .chain(field_descriptions(&field.fields))
        })
        .collect()
}

#[test]
fn no_description_carries_rustdoc_syntax() {
    let document = tool_registry::views::views(&dispatch::v1::document());
    let descriptions: Vec<&str> = document
        .views
        .values()
        .flat_map(|view| {
            let actions = view.actions.iter();
            let forms = view
                .forms
                .values()
                .chain(actions.clone().map(|action| &action.form));
            view.description
                .as_deref()
                .into_iter()
                .chain(actions.filter_map(|action| action.description.as_deref()))
                .chain(view.related.iter().filter_map(|r| r.description.as_deref()))
                .chain(forms.flat_map(|form| field_descriptions(form)))
        })
        .collect();
    assert!(!descriptions.is_empty());
    let marked: Vec<&&str> = descriptions
        .iter()
        .filter(|text| {
            ["](", "Self::", "[`", "`"]
                .iter()
                .any(|mark| text.contains(mark))
        })
        .collect();
    assert!(
        marked.is_empty(),
        "rustdoc syntax reaches clients: {marked:?}"
    );
}
