use std::fs;
use tempfile::tempdir;
use utils::json::JsonRpcValue;

use ::model::tools::bash::BashPermissions;
use agents::embedded::{list_embedded_agents, load_agent_prompt};
use files::ops;
use model::search;

#[test]
fn test_read_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test.txt");
    fs::write(&path, "hello world").unwrap();

    let result = ops::read_file(path.to_str().unwrap());
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), "hello world");
}

#[test]
fn test_write_creates_parent_dirs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("sub/nested/file.txt");

    let result = ops::write_file(path.to_str().unwrap(), "nested content", false);
    assert!(result.is_ok());
    assert_eq!(fs::read_to_string(&path).unwrap(), "nested content");
}

#[test]
fn test_edit_file_replaces_content() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("edit.txt");
    fs::write(&path, "hello world foo bar").unwrap();

    let result = ops::edit_file(path.to_str().unwrap(), "hello world", "goodbye world");
    assert!(result.is_ok());
    assert_eq!(fs::read_to_string(&path).unwrap(), "goodbye world foo bar");
}

#[test]
fn test_edit_file_not_found_returns_error() {
    let result = ops::edit_file("/nonexistent/path.txt", "old", "new");
    assert!(result.is_err());
}

#[test]
fn test_edit_file_old_string_not_found() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "some content").unwrap();

    let result = ops::edit_file(path.to_str().unwrap(), "not present", "new");
    assert!(result.is_err());
}

#[test]
fn test_glob_files_matches_pattern() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.rs"), "").unwrap();
    fs::write(dir.path().join("b.rs"), "").unwrap();
    fs::write(dir.path().join("c.txt"), "").unwrap();

    let pattern = format!("{}/*.rs", dir.path().display());
    let result = search::glob_files(&pattern, None).unwrap();
    assert_eq!(
        result.lines().count(),
        2,
        "expected 2 .rs files, got: {result}"
    );
}

#[test]
fn test_glob_files_with_base() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("x.md"), "").unwrap();
    fs::write(dir.path().join("y.md"), "").unwrap();

    let result = search::glob_files("*.md", Some(dir.path().to_str().unwrap())).unwrap();
    assert_eq!(result.lines().count(), 2);
}

#[test]
fn test_glob_files_no_match_returns_message() {
    let dir = tempdir().unwrap();
    let pattern = format!("{}/*.xyz", dir.path().display());
    let result = search::glob_files(&pattern, None).unwrap();
    assert!(result.starts_with("no files matched"));
}

#[test]
fn test_grep_content_finds_match() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("search.txt");
    fs::write(&path, "line one\nline two needle\nline three\n").unwrap();

    let result = search::grep_content("needle", path.to_str().unwrap(), false).unwrap();
    assert!(result.contains("needle"));
    assert!(result.contains(":2:"));
}

#[test]
fn test_grep_content_case_insensitive() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "Hello WORLD\nlower world\n").unwrap();

    let result = search::grep_content("hello", path.to_str().unwrap(), true).unwrap();
    assert!(result.contains("Hello WORLD"));
}

#[test]
fn test_grep_content_no_match_returns_message() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "no match here\n").unwrap();

    let result = search::grep_content("xyzzy", path.to_str().unwrap(), false).unwrap();
    assert!(result.starts_with("no matches"));
}

#[test]
fn test_grep_content_truncates_at_200_lines() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    let content = (0..300)
        .map(|i| format!("line {i} needle\n"))
        .collect::<Vec<_>>()
        .concat();
    fs::write(&path, &content).unwrap();

    let result = search::grep_content("needle", path.to_str().unwrap(), false).unwrap();
    assert!(result.contains("truncated"));
}

#[test]
fn test_grep_content_path_not_found_returns_error() {
    let result = search::grep_content("x", "/no/such/path.txt", false);
    assert!(result.is_err());
}

#[test]
fn test_allowlist_auto_approve() {
    let mut p = BashPermissions::default();
    p.auto_approve = true;
    assert!(p.is_allowed("rm -rf /"));
    assert!(p.is_allowed("any command"));
}

#[test]
fn test_allowlist_prefix_match() {
    let mut p = BashPermissions::default();
    p.allow("cargo");
    assert!(p.is_allowed("cargo test"));
    assert!(p.is_allowed("cargo build --release"));
    assert!(!p.is_allowed("rm file"));
}

#[test]
fn test_allowlist_empty_denies_all() {
    let p = BashPermissions::default();
    assert!(!p.is_allowed("echo hello"));
    assert!(!p.is_allowed("ls"));
}

#[test]
fn test_strip_frontmatter_removes_yaml_block() {
    let input = "---\nname: test\ntype: agent\n---\n\nActual content here.";
    for (name, desc) in list_embedded_agents() {
        assert!(
            !desc.starts_with("---"),
            "agent {name} description still has frontmatter"
        );
    }
    let lines: Vec<&str> = input.lines().collect();
    let result = if lines.first().map(|l| l.trim()) == Some("---") {
        lines[1..]
            .iter()
            .position(|l| l.trim() == "---")
            .map_or_else(
                || input.trim().to_owned(),
                |end| lines[end + 2..].join("\n").trim().to_owned(),
            )
    } else {
        input.trim().to_owned()
    };
    assert_eq!(result, "Actual content here.");
}

#[test]
fn test_agent_prompt_loads_from_filesystem() {
    let dir = std::env::temp_dir().join(format!("orca_tools_test_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("falcon.md"),
        "---\ndescription: infra\n---\nFalcon prompt body.",
    )
    .unwrap();

    let prompt = load_agent_prompt("falcon", &dir);
    assert_eq!(prompt.as_deref(), Some("Falcon prompt body."));

    assert!(
        load_agent_prompt("zzz_no_such_agent", &dir).is_none(),
        "unknown agent with no file must return None (no embedded fallback)"
    );

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_model_parse() {
    let specs = vec![
        ("backend:remote:big", true),
        ("lmstudio:qwen3", false),
        ("some-local-model", false),
    ];

    for (spec, is_backend) in specs {
        let parsed = contract::config::Model::parse(spec);
        assert_eq!(
            matches!(parsed, contract::config::Model::Backend { .. }),
            is_backend,
            "failed for: {spec}"
        );
    }
}

fn resolves_to_type(prop: &JsonRpcValue) -> bool {
    match prop {
        JsonRpcValue::Object(m) => ["type", "$ref", "oneOf", "anyOf", "allOf", "enum", "const"]
            .iter()
            .any(|k| m.contains_key(*k)),
        JsonRpcValue::Null
        | JsonRpcValue::Bool(_)
        | JsonRpcValue::Number(_)
        | JsonRpcValue::String(_)
        | JsonRpcValue::Array(_) => false,
    }
}

fn collect_typeless(node: &JsonRpcValue, path: &str, out: &mut Vec<String>) {
    let Some(obj) = node.as_object() else { return };

    if let Some(JsonRpcValue::Object(props)) = obj.get("properties") {
        for (name, prop) in props {
            let prop_path = format!("{path}.{name}");
            if !resolves_to_type(prop) {
                out.push(prop_path.clone());
            }
            collect_typeless(prop, &prop_path, out);
        }
    }
    for key in ["items", "additionalProperties"] {
        if let Some(child) = obj.get(key) {
            collect_typeless(child, &format!("{path}.{key}"), out);
        }
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(JsonRpcValue::Array(variants)) = obj.get(key) {
            for (i, v) in variants.iter().enumerate() {
                collect_typeless(v, &format!("{path}.{key}[{i}]"), out);
            }
        }
    }
}

fn force_link_registry_crates() {
    assert!(size_of::<spec::SpecUpdateArgs>() < usize::MAX);
    assert!(size_of::<system_plugins::plugin_manager::PluginUpdateArgs>() < usize::MAX);
}

#[test]
fn mcp_tools_list_has_no_typeless_properties() {
    force_link_registry_crates();
    let defs = dispatch::mcp_definitions();

    assert!(
        defs.len() > 30,
        "expected the full tool inventory to be linked, got {} tools",
        defs.len()
    );

    let mut offenders = Vec::new();
    for tool in &defs {
        let name = tool["name"].as_str().unwrap_or("<unnamed>");
        collect_typeless(&tool["inputSchema"], name, &mut offenders);
    }

    assert!(
        offenders.is_empty(),
        "MCP tools/list has {} typeless input-schema properties (would fail the whole list): {:#?}",
        offenders.len(),
        offenders
    );
}

#[test]
fn previously_broken_value_properties_are_now_typed() {
    force_link_registry_crates();
    let defs = dispatch::mcp_definitions();

    let mut found_variables = false;
    let mut found_data_value = false;

    for tool in &defs {
        let Some(props) = tool["inputSchema"]["properties"].as_object() else {
            continue;
        };
        for target in ["variables", "dataValue"] {
            if let Some(prop) = props.get(target) {
                assert!(
                    resolves_to_type(prop),
                    "tool {} property `{target}` is still typeless: {prop}",
                    tool["name"]
                );
                assert_eq!(
                    prop["type"], "object",
                    "`{target}` should be an open object"
                );
                match target {
                    "variables" => found_variables = true,
                    "dataValue" => found_data_value = true,
                    _ => {}
                }
            }
        }
    }

    assert!(
        found_variables,
        "no tool exposed a `variables` property — inventory not linked?"
    );
    assert!(
        found_data_value,
        "no tool exposed a `dataValue` property — inventory not linked?"
    );
}
