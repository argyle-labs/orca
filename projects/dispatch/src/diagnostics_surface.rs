//! Runtime diagnostics surface — projects the [`contract::diagnostics`] provider
//! registry onto MCP, HTTP (OpenAPI), and CLI as two **fixed** ops:
//!
//! - `diagnostics.diagnose` → fan `diagnose` across all providers, return typed
//!   [`contract::diagnostics::Finding`]s.
//! - `diagnostics.repair`   → run one repair by `{provider, repair_id}`.
//!
//! Unlike [`crate::unit_surface`], the ops here are static — their input/output
//! schemas never change. Only the *findings* vary with the loaded providers
//! (raccoon today; bazzite/cachyos later), so there's no per-provider tool
//! generation: two tools, projected once.

// Assembling schemars schemas into MCP/CLI wire JSON is inherently dynamic JSON,
// same allow (and reason) as registry.rs / unit_surface.rs.
#![allow(clippy::disallowed_types)]

use anyhow::Result;
use serde_json::{Value, json};

use contract::diagnostics::{self, DiagnoseArgs, RepairArgs};

/// Canonical MCP/REST tool names. The CLI exposes these as `orca diagnostics
/// diagnose` / `orca diagnostics repair`.
pub const DIAGNOSE_TOOL: &str = "diagnostics.diagnose";
pub const REPAIR_TOOL: &str = "diagnostics.repair";

fn schema_value<T: schemars::JsonSchema>() -> Value {
    let mut v: Value = serde_json::to_value(schemars::schema_for!(T))
        .unwrap_or_else(|_| json!({ "type": "object" }));
    if let Some(m) = v.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    v
}

/// True iff `name` is one of the fixed diagnostics ops.
pub fn diagnostics_owns(name: &str) -> bool {
    name == DIAGNOSE_TOOL || name == REPAIR_TOOL
}

/// Static `(tool, required_role)` gating for the diagnostics ops, merged into
/// the process-global role table alongside [`crate::role_table`]. These ops are
/// fixed surface routes (not `OrcaToolDef`s), so their roles are declared here
/// rather than derived from the tool inventory.
///
/// `diagnostics.repair` mutates a managed system — and may dispatch a delegated
/// runtime change (grow RAM, resize a unit) — so it requires `admin`. Combined
/// with [`diagnostics_mutation_names`] it becomes a data mutation, so a
/// `can_mutate` token may also opt in (the admin-by-default + per-token model).
/// `diagnostics.diagnose` is read-only and stays `any` (omitted here).
pub fn diagnostics_role_pairs() -> Vec<(&'static str, &'static str)> {
    vec![(REPAIR_TOOL, "admin")]
}

/// The diagnostics ops that are data mutations (write against a managed system),
/// merged into the process-global mutation set alongside
/// [`crate::data_mutation_names`]. Only `diagnostics.repair` mutates.
pub fn diagnostics_mutation_names() -> Vec<&'static str> {
    vec![REPAIR_TOOL]
}

/// The two diagnostics ops as MCP `tools/list` entries, merged by
/// [`crate::registry::mcp_definitions`].
pub fn diagnostics_mcp_defs() -> Vec<Value> {
    vec![
        json!({
            "name": DIAGNOSE_TOOL,
            "description": "Run every diagnostics provider and return typed findings (health + how to repair).",
            "inputSchema": schema_value::<DiagnoseArgs>(),
            // Result is a record `{ findings: [...] }`, not a bare array — MCP
            // result schemas must be objects. Mirrors [`run_diagnose`].
            "outputSchema": json!({
                "type": "object",
                "properties": { "findings": { "type": "array", "items": schema_value::<contract::diagnostics::Finding>() } },
                "required": ["findings"],
            }),
        }),
        json!({
            "name": REPAIR_TOOL,
            "description": "Run one repair by {provider, repair_id} (taken from a finding's repair spec).",
            "inputSchema": schema_value::<RepairArgs>(),
        }),
    ]
}

/// Route a `diagnostics.*` call back through [`contract::diagnostics`]. Returns
/// `None` when `name` isn't a diagnostics op (so the caller falls through).
/// `caller` is the request's verified identity; a delegated repair runs as it.
pub async fn diagnostics_dispatch(
    name: &str,
    args: &Value,
    caller: Option<&contract::CallerIdentity>,
) -> Option<Result<Value>> {
    match name {
        DIAGNOSE_TOOL => Some(run_diagnose(args).await),
        REPAIR_TOOL => Some(run_repair(args, caller).await),
        _ => None,
    }
}

async fn run_diagnose(args: &Value) -> Result<Value> {
    let a: DiagnoseArgs = if args.is_null() {
        DiagnoseArgs::default()
    } else {
        crate::erased::parse_named_args(DIAGNOSE_TOOL, args.clone())?
    };
    let findings = diagnostics::diagnose(a).await;
    // Wrap in a record: MCP tool results must be a JSON object, not a bare
    // array — returning `[...]` fails the result-schema validation and makes
    // the tool unusable over MCP. `{ "findings": [...] }` is the object shape.
    let findings =
        serde_json::to_value(&findings).map_err(|e| anyhow::anyhow!("encode findings: {e}"))?;
    Ok(json!({ "findings": findings }))
}

async fn run_repair(args: &Value, caller: Option<&contract::CallerIdentity>) -> Result<Value> {
    let a: RepairArgs = crate::erased::parse_named_args(REPAIR_TOOL, args.clone())?;
    let outcome = diagnostics::repair(a, caller).await?;
    serde_json::to_value(&outcome).map_err(|e| anyhow::anyhow!("encode outcome: {e}"))
}

/// The top-level `orca diagnostics` clap command (static — two subcommands).
pub fn diagnostics_cli_command() -> clap::Command {
    let json_arg = |name: &'static str| {
        clap::Arg::new(name)
            .long(name)
            .value_name("VALUE")
            .help("value (parsed as JSON, else string)")
    };
    clap::Command::new("diagnostics")
        .about("Diagnose subsystems and run repairs (plugin-driven findings)")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            clap::Command::new("diagnose")
                .about("Run all providers and print typed findings")
                .arg(json_arg("provider").help("restrict to one provider (e.g. raccoon)")),
        )
        .subcommand(
            clap::Command::new("repair")
                .about("Run one repair by provider + repair_id")
                .arg(
                    clap::Arg::new("provider")
                        .long("provider")
                        .required(true)
                        .value_name("NAME"),
                )
                .arg(
                    clap::Arg::new("repair_id")
                        .long("repair-id")
                        .required(true)
                        .value_name("ID"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::BoxFuture;
    use contract::diagnostics::{
        DiagnosticsProvider, Finding, RepairArgs, RepairOutcome, Severity, register_provider,
    };
    use std::sync::Arc;

    #[tokio::test]
    async fn bad_args_are_invalid_naming_the_field() {
        let err = diagnostics_dispatch(REPAIR_TOOL, &serde_json::json!({ "provider": "p" }), None)
            .await
            .unwrap()
            .unwrap_err();
        crate::erased::assert_invalid(&err, "repair_id");
    }

    struct TestProvider {
        name: String,
    }

    impl DiagnosticsProvider for TestProvider {
        fn name(&self) -> &str {
            &self.name
        }
        fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
            let name = self.name.clone();
            Box::pin(async move {
                Ok(vec![Finding {
                    id: "check-a".into(),
                    provider: name,
                    severity: Severity::Warn,
                    title: "A drifted".into(),
                    detail: "detail".into(),
                    repair: Some(contract::diagnostics::RepairSpec {
                        id: "check-a".into(),
                        description: "fix A".into(),
                        automatic: true,
                        privileged: false,
                        delegate: None,
                    }),
                }])
            })
        }
        fn repair(
            &self,
            args: RepairArgs,
            _principal: &contract::container_lifecycle::Principal,
        ) -> BoxFuture<'_, Result<RepairOutcome>> {
            let name = self.name.clone();
            Box::pin(async move {
                Ok(RepairOutcome {
                    id: args.repair_id,
                    provider: name,
                    ok: true,
                    message: "fixed".into(),
                })
            })
        }
    }

    #[test]
    fn owns_only_the_two_ops() {
        assert!(diagnostics_owns(DIAGNOSE_TOOL));
        assert!(diagnostics_owns(REPAIR_TOOL));
        assert!(!diagnostics_owns("diagnostics.nope"));
    }

    #[test]
    fn mcp_defs_carry_typed_schemas() {
        let defs = diagnostics_mcp_defs();
        assert_eq!(defs.len(), 2);
        let diag = defs.iter().find(|d| d["name"] == DIAGNOSE_TOOL).unwrap();
        assert_eq!(diag["inputSchema"]["type"], "object");
    }

    #[tokio::test]
    async fn diagnose_fans_out_and_repair_routes() {
        register_provider(Arc::new(TestProvider {
            name: "dsurf-test".into(),
        }));
        let out = diagnostics_dispatch(DIAGNOSE_TOOL, &json!({ "provider": "dsurf-test" }), None)
            .await
            .expect("is a diagnostics op")
            .expect("ok");
        assert!(
            out["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["id"] == "check-a")
        );

        let r = diagnostics_dispatch(
            REPAIR_TOOL,
            &json!({ "provider": "dsurf-test", "repair_id": "check-a" }),
            Some(&contract::CallerIdentity {
                user_id: "u_alice".into(),
                username: "alice".into(),
                role: "admin".into(),
                can_mutate: false,
            }),
        )
        .await
        .expect("is a diagnostics op")
        .expect("ok");
        assert_eq!(r["ok"], true);
        assert!(contract::diagnostics::deregister_provider("dsurf-test"));
    }

    #[tokio::test]
    async fn unknown_name_returns_none() {
        assert!(
            diagnostics_dispatch("diagnostics.nope", &json!({}), None)
                .await
                .is_none()
        );
    }
}
