//! UI component surface — projects the [`contract::ui_component`] registry onto
//! MCP and REST as two fixed read ops:
//!
//! - `ui.components.list` → every registered component the caller may render,
//!   filtered by `domain` / `resource_kind` / `plugin`.
//! - `ui.view.render`     → invoke one component's `view_tool` with the caller's
//!   session and return the validated [`ViewModel`].
//!
//! Both are `any` at the surface; per-component authorization is the
//! `view_tool`'s own role, checked here against the caller, so a component is
//! never a way around its tool's gate.

// Assembling schemars schemas into MCP wire JSON is inherently dynamic JSON,
// same allow (and reason) as ups_surface.rs.
#![allow(clippy::disallowed_types)]

use anyhow::Result;
use serde_json::{Value, json};

use contract::ToolCtx;
use contract::ui_component::{
    self, ComponentsListArgs, RenderedView, UiComponent, ViewModel, ViewRenderArgs,
};

pub const LIST_TOOL: &str = "ui.components.list";
pub const RENDER_TOOL: &str = "ui.view.render";

fn schema_value<T: schemars::JsonSchema>() -> Value {
    let mut v: Value = serde_json::to_value(schemars::schema_for!(T))
        .unwrap_or_else(|_| json!({ "type": "object" }));
    if let Some(m) = v.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    v
}

pub fn ui_component_owns(name: &str) -> bool {
    name == LIST_TOOL || name == RENDER_TOOL
}

pub fn ui_component_mcp_defs() -> Vec<Value> {
    vec![
        json!({
            "name": LIST_TOOL,
            "description": "List the UI components plugins expose (server-driven views), filtered by domain / resource_kind / plugin. Only components whose view tool the caller may run are returned.",
            "inputSchema": schema_value::<ComponentsListArgs>(),
        }),
        json!({
            "name": RENDER_TOOL,
            "description": "Render one UI component: runs its view tool with the caller's session and returns the validated view tree.",
            "inputSchema": schema_value::<ViewRenderArgs>(),
        }),
    ]
}

/// Boxed with an explicit `Send` bound: render re-enters
/// [`crate::registry::dispatch`], and that cycle defeats `Send` inference.
pub fn ui_component_dispatch<'a>(
    name: &'a str,
    args: &'a Value,
    ctx: &'a ToolCtx,
) -> contract::BoxFuture<'a, Option<Result<Value>>> {
    Box::pin(async move {
        match name {
            LIST_TOOL => Some(run_list(args, ctx).await),
            RENDER_TOOL => Some(
                run_render(args, ctx, |tool, a, ctx| {
                    Box::pin(crate::registry::dispatch(tool, a, ctx))
                })
                .await,
            ),
            _ => None,
        }
    })
}

/// The surface's caller: the per-request identity (REST/MCP session) or, on the
/// CLI, the host operator.
fn caller_may_run(ctx: &ToolCtx, tool: &str) -> bool {
    let caller = ctx.caller();
    let (role, can_mutate) = caller
        .as_ref()
        .map(|c| (c.role.as_str(), c.can_mutate))
        .unwrap_or(("", false));
    crate::tool_roles::authorize(
        role,
        can_mutate,
        crate::tool_roles::required_role(tool),
        crate::tool_roles::is_data_mutation(tool),
    )
}

async fn run_list(args: &Value, ctx: &ToolCtx) -> Result<Value> {
    let a: ComponentsListArgs = if args.is_null() {
        ComponentsListArgs::default()
    } else {
        crate::erased::parse_named_args(LIST_TOOL, args.clone())?
    };
    let visible: Vec<UiComponent> = ui_component::components(&a)
        .await
        .into_iter()
        .filter(|c| caller_may_run(ctx, &c.view_tool))
        .collect();
    serde_json::to_value(&visible).map_err(|e| anyhow::anyhow!("encode ui components: {e}"))
}

/// Runs a view tool by name; injectable so tests need no loaded plugin.
type ViewRunner = for<'a> fn(&'a str, Value, &'a ToolCtx) -> contract::BoxFuture<'a, Result<Value>>;

async fn run_render(args: &Value, ctx: &ToolCtx, run: ViewRunner) -> Result<Value> {
    let a: ViewRenderArgs = crate::erased::parse_named_args(RENDER_TOOL, args.clone())?;
    let Some(component) = ui_component::find(&a.component_id).await else {
        return Err(contract::OrcaError::not_found(format!(
            "unknown ui component: {}",
            a.component_id
        ))
        .with_code("ui.component.unknown")
        .into());
    };
    // Rendering is a read; a view_tool that writes would let merely viewing a
    // dashboard mutate a managed system.
    if crate::tool_roles::is_data_mutation(&component.view_tool) {
        return Err(contract::OrcaError::forbidden(format!(
            "view tool '{}' of component '{}' is a mutation",
            component.view_tool, component.id
        ))
        .with_code("ui.view.mutating_tool")
        .into());
    }
    if !caller_may_run(ctx, &component.view_tool) {
        return Err(contract::OrcaError::forbidden(format!(
            "view tool '{}' requires role '{}'",
            component.view_tool,
            crate::tool_roles::required_role(&component.view_tool)
        ))
        .with_code("ui.view.forbidden")
        .into());
    }
    let raw = run(&component.view_tool, a.args.0, ctx).await?;
    let view = ViewModel::from_value(raw).map_err(|e| {
        contract::OrcaError::internal(format!(
            "component '{}' returned an invalid view: {e}",
            component.id
        ))
        .with_code("ui.view.invalid")
    })?;
    serde_json::to_value(RenderedView { component, view })
        .map_err(|e| anyhow::anyhow!("encode rendered view: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::CallerIdentity;
    use contract::ui_component::{ComponentKind, StaticComponents, register_provider};
    use std::sync::Arc;

    fn install_fake_plugin() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let policy = |role, mutation| {
                crate::tool_roles::PluginToolPolicy::from_manifest(Some(role), None, Some(mutation))
            };
            crate::tool_roles::install_plugin_tools([
                ("uisurf.admin_view".to_string(), policy("admin", false)),
                ("uisurf.open_view".to_string(), policy("any", false)),
                ("uisurf.bad_view".to_string(), policy("any", false)),
                ("uisurf.write_view".to_string(), policy("any", true)),
            ]);
            let card =
                |id: &str, tool: &str| UiComponent::new(id, ComponentKind::Card, "d", "k", tool);
            register_provider(Arc::new(StaticComponents {
                name: "uisurf".into(),
                components: vec![
                    card("uisurf.admin", "uisurf.admin_view"),
                    card("uisurf.open", "uisurf.open_view"),
                    card("uisurf.bad", "uisurf.bad_view"),
                    card("uisurf.write", "uisurf.write_view"),
                ],
            }));
        });
    }

    /// Stands in for the plugin: `bad_view` returns an unknown node type.
    fn fake_runner<'a>(
        tool: &'a str,
        _args: Value,
        _ctx: &'a ToolCtx,
    ) -> contract::BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            Ok(if tool == "uisurf.bad_view" {
                json!({ "schema_version": 1, "root": { "type": "marquee" } })
            } else {
                json!({ "schema_version": 1, "root": { "type": "text", "text": tool } })
            })
        })
    }

    async fn render(id: &str, role: &str) -> Result<Value> {
        install_fake_plugin();
        run_render(&json!({ "component_id": id }), &ctx_as(role), fake_runner).await
    }

    fn ctx_as(role: &str) -> ToolCtx {
        use contract::config::{Config, Model};
        use std::path::PathBuf;
        let mut ctx = ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/ui-surface-test.db"),
            ports: Default::default(),
        }));
        ctx.set_caller(Some(CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: role.into(),
            can_mutate: false,
        }));
        ctx
    }

    fn ids(v: &Value) -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["id"].as_str().map(str::to_string))
            .filter(|id| id.starts_with("uisurf."))
            .collect()
    }

    #[test]
    fn owns_only_the_two_ops() {
        assert!(ui_component_owns(LIST_TOOL));
        assert!(ui_component_owns(RENDER_TOOL));
        assert!(!ui_component_owns("ui.nope"));
    }

    #[tokio::test]
    async fn list_hides_components_the_caller_cannot_render() {
        install_fake_plugin();
        let args = json!({ "plugin": "uisurf" });
        let admin = ui_component_dispatch(LIST_TOOL, &args, &ctx_as("admin"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&admin),
            ["uisurf.admin", "uisurf.open", "uisurf.bad", "uisurf.write"]
        );
        let member = ui_component_dispatch(LIST_TOOL, &args, &ctx_as("member"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ids(&member), ["uisurf.open", "uisurf.bad", "uisurf.write"]);
    }

    #[tokio::test]
    async fn render_runs_with_the_callers_role() {
        let err = render("uisurf.admin", "member").await.unwrap_err();
        assert!(format!("{err:#}").contains("requires role"), "{err:#}");
        let ok = render("uisurf.admin", "admin").await.unwrap();
        assert_eq!(ok["view"]["root"]["text"], "uisurf.admin_view");
        assert_eq!(ok["component"]["plugin"], "uisurf");
    }

    #[tokio::test]
    async fn render_refuses_mutating_view_tools_and_unknown_components() {
        let err = render("uisurf.write", "admin").await.unwrap_err();
        assert!(format!("{err:#}").contains("mutation"), "{err:#}");
        let err = render("uisurf.missing", "admin").await.unwrap_err();
        assert!(
            format!("{err:#}").contains("unknown ui component"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn render_rejects_a_malformed_view() {
        let err = render("uisurf.bad", "member").await.unwrap_err();
        assert!(format!("{err:#}").contains("invalid view"), "{err:#}");
    }
}
