#[cfg(test)]
mod openapi_emit_tests {
    use std::path::{Path, PathBuf};
    use std::process::Output;

    use serde_json::json;
    use utils::json::OpenApiDoc;

    fn orca_bin() -> std::ffi::OsString {
        contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool)
            .expect("test environment")
            .nextest_bin_exe_orca
            .map_or_else(
                || env!("CARGO_BIN_EXE_orca").into(),
                std::ffi::OsString::from,
            )
    }

    fn emit(home: &Path, manifests: &[&Path]) -> Output {
        let mut cmd = utils::command::new(orca_bin());
        cmd.env("HOME", home)
            .env("CARGO_TARGET_TMPDIR", env!("CARGO_TARGET_TMPDIR"))
            .args(["openapi", "emit"]);
        for m in manifests {
            cmd.arg("--plugin-manifest").arg(m);
        }
        cmd.output().expect("run orca openapi emit")
    }

    fn spec_of(out: &Output) -> OpenApiDoc {
        assert!(
            out.status.success(),
            "emit failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("emit prints JSON")
    }

    fn stderr_of(out: &Output) -> String {
        assert!(!out.status.success(), "emit unexpectedly succeeded");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn tool(name: &str) -> OpenApiDoc {
        json!({
            "id": format!("{name}-id"),
            "name": name,
            "description": "A plugin tool",
            "input_schema": {
                "type": "object",
                "properties": { "kind": { "$ref": "#/$defs/Kind" } },
                "$defs": { "Kind": { "type": "string" } }
            },
            "output_schema": { "type": "object" },
            "role": "read",
            "risk": "low",
            "flags": [],
            "reaches": [],
            "tool_calls": []
        })
    }

    fn write(dir: &Path, file: &str, body: &str) -> PathBuf {
        let path = dir.join(file);
        std::fs::write(&path, body).expect("write manifest");
        path
    }

    fn manifest(dir: &Path, file: &str, tools: &[OpenApiDoc]) -> PathBuf {
        write(dir, file, &OpenApiDoc::Array(tools.to_vec()).to_string())
    }

    #[test]
    fn a_manifest_publishes_its_tools_with_namespaced_schemas() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = manifest(dir.path(), "gizmo.json", &[tool("emitgizmo.widget.get")]);
        let spec = spec_of(&emit(dir.path(), &[&path]));
        let op = &spec["paths"]["/api/v1/emitgizmo.widget.get"]["post"];
        assert_eq!(
            op["requestBody"]["content"]["application/json"]["schema"]["properties"]["kind"]["$ref"],
            "#/components/schemas/emitgizmo.Kind"
        );
        assert!(spec["components"]["schemas"]["emitgizmo.Kind"].is_object());
    }

    #[test]
    fn the_flag_repeats_and_merges_every_manifest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = manifest(dir.path(), "a.json", &[tool("emita.thing.get")]);
        let b = manifest(dir.path(), "b.json", &[tool("emitb.thing.get")]);
        let spec = spec_of(&emit(dir.path(), &[&a, &b]));
        assert!(spec["paths"]["/api/v1/emita.thing.get"].is_object());
        assert!(spec["paths"]["/api/v1/emitb.thing.get"].is_object());
    }

    #[test]
    fn without_the_flag_the_spec_carries_no_plugin_tools_and_is_stable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = emit(dir.path(), &[]);
        let spec = spec_of(&first);
        assert!(spec["paths"]["/api/v1/emitgizmo.widget.get"].is_null());
        assert_eq!(first.stdout, emit(dir.path(), &[]).stdout);
    }

    #[test]
    fn the_committed_root_spec_matches_emit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let emitted = String::from_utf8(emit(dir.path(), &[]).stdout).expect("utf8 spec");
        if let Some(out) = std::env::var_os("OPENAPI_EMIT_OUT") {
            std::fs::write(out, &emitted).expect("write emitted spec");
        }
        assert!(
            emitted == include_str!("../../../../openapi.json"),
            "openapi.json is stale: run `make openapi` and commit the result"
        );
    }

    #[test]
    fn a_missing_manifest_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = stderr_of(&emit(dir.path(), &[&dir.path().join("absent.json")]));
        assert!(err.contains("read"), "{err}");
    }

    #[test]
    fn an_unparseable_manifest_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write(dir.path(), "bad.json", "{ not json");
        let err = stderr_of(&emit(dir.path(), &[&path]));
        assert!(err.contains("parse plugin manifest"), "{err}");
    }

    #[test]
    fn a_tool_missing_a_required_field_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut def = tool("emitgizmo.widget.get");
        if let Some(o) = def.as_object_mut() {
            o.remove("output_schema");
        }
        let path = manifest(dir.path(), "partial.json", &[def]);
        let err = stderr_of(&emit(dir.path(), &[&path]));
        assert!(err.contains("output_schema"), "{err}");
    }

    #[test]
    fn a_manifest_without_tools_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = manifest(dir.path(), "empty.json", &[]);
        let err = stderr_of(&emit(dir.path(), &[&path]));
        assert!(err.contains("declares no tools"), "{err}");
    }

    #[test]
    fn invalid_tool_names_fail() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["emit/gizmo", "emit.{id}", "emit gizmo", "emit..gizmo", ""] {
            let path = manifest(dir.path(), "names.json", &[tool(name)]);
            let err = stderr_of(&emit(dir.path(), &[&path]));
            assert!(err.contains("invalid tool name"), "{name:?}: {err}");
        }
    }

    #[test]
    fn a_non_object_schema_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut def = tool("emitgizmo.widget.get");
        def["input_schema"] = json!(true);
        let path = manifest(dir.path(), "bool.json", &[def]);
        let err = stderr_of(&emit(dir.path(), &[&path]));
        assert!(err.contains("input_schema must be a JSON object"), "{err}");
    }

    #[test]
    fn a_tool_name_claimed_twice_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = manifest(dir.path(), "a.json", &[tool("emitdup.thing.get")]);
        let b = manifest(dir.path(), "b.json", &[tool("emitdup.thing.get")]);
        let err = stderr_of(&emit(dir.path(), &[&a, &b]));
        assert!(err.contains("path /api/v1/emitdup.thing.get"), "{err}");
    }

    #[test]
    fn a_schema_name_claimed_by_two_bodies_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut other = tool("emitclash.b.get");
        other["input_schema"]["$defs"]["Kind"] = json!({ "type": "integer" });
        let path = manifest(dir.path(), "clash.json", &[tool("emitclash.a.get"), other]);
        let err = stderr_of(&emit(dir.path(), &[&path]));
        assert!(err.contains("schema emitclash.Kind"), "{err}");
    }
}
