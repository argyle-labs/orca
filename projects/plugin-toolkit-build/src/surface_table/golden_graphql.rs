use std::collections::BTreeSet;
use std::path::Path;

use ::openapi::surface::{ApiSurface, ToolRole};

use super::golden::existing_tools;
use super::graphql::{Options, generate};

const OVERRIDE_FIELDS: &[&str] = &["from", "api_key", "insecure"];

fn diff(schemas: &Path, queries: &Path, name: &str) -> (Vec<String>, BTreeSet<String>) {
    let tmp =
        std::env::temp_dir().join(format!("surface-golden-gql-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let modules = crate::graphql::render_modules(schemas, queries).unwrap();
    std::fs::write(tmp.join("modules.rs"), modules).unwrap();
    crate::surface::graphql::generate(&tmp, queries, name).unwrap();
    let src = std::fs::read_to_string(tmp.join(format!("{name}_surface.rs"))).unwrap();
    let path = generate(schemas, queries, &tmp, name, &Options::default()).unwrap();
    let table = ApiSurface::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
    std::fs::remove_dir_all(&tmp).unwrap();

    let existing = existing_tools(&src, name);
    let mut problems = Vec::new();
    let public: BTreeSet<&str> = table
        .ops
        .iter()
        .filter(|op| !op.internal)
        .map(|op| op.tool.as_str())
        .collect();
    for op in &table.ops {
        let mutation = table.is_write(op);
        if mutation && (op.policy.role != ToolRole::Admin || !op.policy.core_planned) {
            problems.push(format!(
                "{}: mutation is not admin+gated: {:?}",
                op.tool, op.policy
            ));
        }
        if !existing.contains_key(&op.tool) && !op.internal {
            let read_shaped =
                orca_macros_impl::verb_shape::is_read_shaped(op.tool.rsplit('.').next().unwrap());
            let role = if !mutation && read_shaped {
                "read"
            } else {
                ToolRole::Admin.as_str()
            };
            if op.policy.role.as_str() != role
                || op.policy.core_planned != (mutation || !read_shaped)
            {
                problems.push(format!("{}: new tool policy {:?}", op.tool, op.policy));
            }
        }
    }
    let old_names: BTreeSet<&str> = existing.keys().map(String::as_str).collect();
    if let Some(missing) = old_names.difference(&public).next() {
        problems.push(format!("{missing}: missing from table"));
    }
    let extra = public
        .difference(&old_names)
        .map(ToString::to_string)
        .collect();
    for (tool, old) in &existing {
        let Some(op) = table.find(tool) else { continue };
        let mut expected = old.policy;
        expected.core_planned |= table.is_write(op);
        if expected != op.policy {
            problems.push(format!(
                "{tool}: policy {:?} != {:?}",
                old.policy, op.policy
            ));
        }
        let old_vars: Vec<(&str, bool)> = old
            .fields
            .iter()
            .filter(|(f, _)| f.as_str() != "endpoint" && !OVERRIDE_FIELDS.contains(&f.as_str()))
            .map(|(f, v)| (f.as_str(), v.required))
            .collect();
        let mut new_vars: Vec<(&str, bool)> = op
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.required))
            .collect();
        new_vars.sort_unstable();
        if old_vars != new_vars {
            problems.push(format!("{tool}: variables {old_vars:?} != {new_vars:?}"));
        }
    }
    (problems, extra)
}

#[test]
fn graphql_fixture_matches_surface_codegen() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/surface_table/graphql");
    let (problems, extra) = diff(&dir.join("schemas"), &dir.join("queries"), "nas");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert_eq!(
        extra,
        BTreeSet::from(["nas.delete_key".to_owned(), "nas.vms".to_owned()])
    );
}
