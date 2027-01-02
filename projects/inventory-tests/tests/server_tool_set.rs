use std::collections::BTreeSet;

use contract::view::{FieldWidget, UNORDERED, ViewDetail, ViewField, ViewVerb};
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

fn text_timestamps(path: &str, fields: &[ViewDetail]) -> Vec<String> {
    fields
        .iter()
        .flat_map(|field| {
            let path = format!("{path}.{}", field.key);
            let mut found = text_timestamps(&path, &field.fields);
            if names_a_time(&field.key) && field.widget == FieldWidget::Text {
                found.push(path);
            }
            found
        })
        .collect()
}

fn names_a_time(key: &str) -> bool {
    key.ends_with("At") || key.ends_with("_at")
}

#[test]
fn no_time_is_shown_as_text() {
    let document = tool_registry::views::views(&dispatch::v1::document());
    let mut text = Vec::new();
    for view in document.views.values() {
        let related = view.related.iter();
        let sections = view
            .sections
            .iter()
            .chain(related.clone().flat_map(|r| &r.sections));
        let columns = view.columns.iter().chain(related.flat_map(|r| &r.columns));
        text.extend(sections.flat_map(|s| text_timestamps(&view.resource, &s.fields)));
        text.extend(
            columns
                .filter(|c| names_a_time(&c.key) && c.widget == FieldWidget::Text)
                .map(|c| format!("{}.{}", view.resource, c.key)),
        );
    }
    assert!(text.is_empty(), "give these a timestamp type: {text:?}");
}

#[test]
fn no_operation_repeats_a_path_parameter_in_its_query() {
    let document = dispatch::v1::document();
    let repeated: Vec<String> = document
        .paths
        .iter()
        .flat_map(|(path, operations)| operations.iter().map(move |(verb, op)| (path, verb, op)))
        .flat_map(|(path, verb, op)| {
            let in_path: BTreeSet<&str> = op
                .parameters
                .iter()
                .filter(|p| p.location == "path")
                .map(|p| p.name.as_str())
                .collect();
            op.parameters
                .iter()
                .filter(move |p| p.location == "query" && in_path.contains(p.name.as_str()))
                .map(move |p| format!("{verb} {path} {}", p.name))
        })
        .collect();
    assert!(repeated.is_empty(), "{repeated:?}");
}
