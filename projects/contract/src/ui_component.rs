//! UI component seam: plugins expose server-driven UI components, orca
//! aggregates them, and clients (peacock web, iOS, Android) read them through
//! orca's API. A plugin never talks to a client directly.
//!
//! A component is data, not code. Its `view_tool` returns a [`ViewModel`] — a
//! tree over a **closed** node set ([`ViewNode`]) that every client renders
//! natively. Interactive nodes carry an [`Action`], which is an ordinary orca
//! tool call made with the viewer's session, so RBAC stays server-side.
//!
//! ## Versioning and the unknown-node fallback rule
//!
//! [`SCHEMA_VERSION`] is the node-set version orca validates against. orca is
//! strict: a `view_tool` result whose `schema_version` is newer than orca's, or
//! that contains a node `type` orca does not know, is rejected at
//! `ui.view.render`. Clients may lag orca, so a client is lenient: on a node
//! `type` it does not know it renders the model's [`ViewModel::fallback`] text
//! in that node's place (or nothing, when absent) and keeps rendering siblings.
//! Adding a node type bumps [`SCHEMA_VERSION`]; renaming or removing one is a
//! breaking change.
//!
//! ## Registration
//!
//! A plugin advertises a `BackendDef{domain: "ui_component"}`; the loader
//! installs a proxy whose `components` op returns the plugin's
//! [`UiComponent`]s. orca stamps [`UiComponent::plugin`] with the registering
//! provider's name and drops components whose `id` is not namespaced under it,
//! so no plugin can shadow another's component.

// The erased-invoke boundary carries args/results/errors as `serde_json::Value`
// — the sanctioned opaque seam, scoped here (same as `ups` / `web`).
#![allow(clippy::disallowed_types)]

use std::sync::{Arc, LazyLock, RwLock};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{BoxFuture, JsonAny};

/// Node-set version orca validates `ViewModel`s against.
pub const SCHEMA_VERSION: u32 = 1;

/// Deepest node nesting a view may have; bounds client recursion on a hostile
/// or buggy tree.
pub const MAX_DEPTH: usize = 32;

/// Most grid columns a client is asked to lay out.
pub const MAX_GRID_COLUMNS: u8 = 12;

// ── Component descriptor ─────────────────────────────────────────────────────

/// Where a component is shown. Placement is the client's choice, keyed off
/// [`UiComponent::binds`]; the kind only says what shape of surface it is.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    View,
    Card,
    Form,
    Panel,
}

/// The resource a component is about, e.g. `{domain:"compute",
/// resource_kind:"node"}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Binds {
    pub domain: String,
    pub resource_kind: String,
}

/// A component a plugin exposes on the seam.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct UiComponent {
    /// Globally unique; must be `"{plugin}."`-prefixed.
    pub id: String,
    /// Owning plugin. Set by orca from the registering provider; a value the
    /// plugin sends is overwritten.
    #[serde(default)]
    pub plugin: String,
    pub kind: ComponentKind,
    pub binds: Binds,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Tool returning this component's [`ViewModel`]. Invoked with the viewer's
    /// session by `ui.view.render`.
    pub view_tool: String,
    /// Suggested client poll interval in seconds; absent = render once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_s: Option<u32>,
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

impl UiComponent {
    pub fn new(
        id: impl Into<String>,
        kind: ComponentKind,
        domain: impl Into<String>,
        resource_kind: impl Into<String>,
        view_tool: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            plugin: String::new(),
            kind,
            binds: Binds {
                domain: domain.into(),
                resource_kind: resource_kind.into(),
            },
            schema_version: SCHEMA_VERSION,
            view_tool: view_tool.into(),
            refresh_s: None,
        }
    }

    #[must_use]
    pub fn refresh_s(mut self, secs: u32) -> Self {
        self.refresh_s = Some(secs);
        self
    }

    /// Why this component can't be registered under `plugin`, if anything.
    pub fn check(&self, plugin: &str) -> std::result::Result<(), String> {
        let ns = format!("{plugin}.");
        if !self.id.starts_with(&ns) || self.id.len() == ns.len() {
            return Err(format!("component id '{}' must start with '{ns}'", self.id));
        }
        if self.view_tool.trim().is_empty() {
            return Err(format!("component '{}' has no view_tool", self.id));
        }
        if self.binds.domain.trim().is_empty() || self.binds.resource_kind.trim().is_empty() {
            return Err(format!("component '{}' has an empty binds", self.id));
        }
        check_version(self.schema_version)
    }
}

fn check_version(v: u32) -> std::result::Result<(), String> {
    if v == 0 || v > SCHEMA_VERSION {
        return Err(format!(
            "schema_version {v} unsupported (orca supports 1..={SCHEMA_VERSION})"
        ));
    }
    Ok(())
}

// ── View schema ──────────────────────────────────────────────────────────────

/// What a `view_tool` returns.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ViewModel {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub root: ViewNode,
    /// Text a client shows in place of a node type it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// An orca tool call bound to a control. Runs with the viewer's session; the
/// tool's own role and dry-run rules apply unchanged.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct Action {
    pub tool: String,
    #[serde(default)]
    pub args: JsonAny,
    /// Prompt the client shows before invoking; absent = no confirmation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    /// Invoke with `?dryRun=true`. Execute is the default.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Neutral,
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    #[default]
    Body,
    Heading,
    Muted,
    Code,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    #[default]
    Line,
    Bar,
    Spark,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct TableColumn {
    pub key: String,
    pub label: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct KvPair {
    pub key: String,
    pub value: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct Series {
    pub label: String,
    pub points: Vec<f64>,
}

/// The closed node set. See the module docs for the unknown-node rule.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewNode {
    Stack {
        #[serde(default)]
        direction: Direction,
        children: Vec<ViewNode>,
    },
    Grid {
        columns: u8,
        children: Vec<ViewNode>,
    },
    Stat {
        label: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default)]
        tone: Tone,
    },
    Badge {
        text: String,
        #[serde(default)]
        tone: Tone,
    },
    /// Each row holds one cell per column, in column order.
    Table {
        columns: Vec<TableColumn>,
        rows: Vec<Vec<String>>,
    },
    List {
        items: Vec<ViewNode>,
    },
    Kv {
        pairs: Vec<KvPair>,
    },
    Chart {
        #[serde(default)]
        kind: ChartKind,
        series: Vec<Series>,
    },
    /// Fields come from `schema` (a JSON Schema object); submitting invokes
    /// `submit` with the field values merged over `submit.args`.
    Form {
        schema: JsonAny,
        submit: Action,
    },
    Button {
        label: String,
        action: Action,
    },
    /// `href` is an orca-relative path (`/…`) or an `http(s)` URL.
    Link {
        label: String,
        href: String,
    },
    Text {
        text: String,
        #[serde(default)]
        style: TextStyle,
    },
    /// Explicit placeholder a plugin emits when it has nothing richer.
    Fallback {
        text: String,
    },
}

impl ViewModel {
    /// Parse and validate a `view_tool` result. Rejects unknown node types, an
    /// unsupported version, and structurally broken nodes.
    pub fn from_value(v: serde_json::Value) -> std::result::Result<Self, String> {
        let vm: Self = serde_json::from_value(v).map_err(|e| format!("malformed view: {e}"))?;
        vm.validate()?;
        Ok(vm)
    }

    pub fn validate(&self) -> std::result::Result<(), String> {
        check_version(self.schema_version)?;
        self.root.validate(1)
    }
}

impl ViewNode {
    fn validate(&self, depth: usize) -> std::result::Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!("view nests deeper than {MAX_DEPTH}"));
        }
        let children = |nodes: &[ViewNode]| nodes.iter().try_for_each(|n| n.validate(depth + 1));
        match self {
            Self::Stack { children: c, .. } | Self::List { items: c } => children(c),
            Self::Grid {
                columns,
                children: c,
            } => {
                if *columns == 0 || *columns > MAX_GRID_COLUMNS {
                    return Err(format!(
                        "grid columns {columns} not in 1..={MAX_GRID_COLUMNS}"
                    ));
                }
                children(c)
            }
            Self::Table { columns, rows } => {
                match rows.iter().position(|r| r.len() != columns.len()) {
                    Some(i) => Err(format!(
                        "table row {i} has {} cells, expected {}",
                        rows[i].len(),
                        columns.len()
                    )),
                    None => Ok(()),
                }
            }
            Self::Form { schema, submit } => {
                if !schema.0.is_object() {
                    return Err("form schema must be a JSON Schema object".into());
                }
                submit.validate()
            }
            Self::Button { action, .. } => action.validate(),
            Self::Link { href, .. } => {
                let ok = (href.starts_with('/') && !href.starts_with("//"))
                    || href.starts_with("https://")
                    || href.starts_with("http://");
                if ok {
                    Ok(())
                } else {
                    Err(format!("link href '{href}' must be '/…' or http(s)"))
                }
            }
            Self::Stat { .. }
            | Self::Badge { .. }
            | Self::Kv { .. }
            | Self::Chart { .. }
            | Self::Text { .. }
            | Self::Fallback { .. } => Ok(()),
        }
    }
}

impl Action {
    fn validate(&self) -> std::result::Result<(), String> {
        if self.tool.trim().is_empty() {
            return Err("action has no tool".into());
        }
        if !(self.args.0.is_null() || self.args.0.is_object()) {
            return Err(format!("action '{}' args must be an object", self.tool));
        }
        Ok(())
    }
}

// ── Surface args ─────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
pub struct ComponentsListArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

impl ComponentsListArgs {
    fn matches(&self, c: &UiComponent) -> bool {
        self.domain.as_ref().is_none_or(|d| *d == c.binds.domain)
            && self
                .resource_kind
                .as_ref()
                .is_none_or(|k| *k == c.binds.resource_kind)
            && self.plugin.as_ref().is_none_or(|p| *p == c.plugin)
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct ViewRenderArgs {
    pub component_id: String,
    /// Passed to the component's `view_tool` verbatim (e.g. the bound resource id).
    #[serde(default)]
    pub args: JsonAny,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct RenderedView {
    pub component: UiComponent,
    pub view: ViewModel,
}

// ── Provider registry ────────────────────────────────────────────────────────

pub trait UiComponentProvider: Send + Sync {
    /// The owning plugin's name; component ids are namespaced under it.
    fn name(&self) -> &str;

    fn components(&self) -> BoxFuture<'_, Result<Vec<UiComponent>>>;
}

/// A provider over a fixed component list — what a plugin declares.
pub struct StaticComponents {
    pub name: String,
    pub components: Vec<UiComponent>,
}

impl UiComponentProvider for StaticComponents {
    fn name(&self) -> &str {
        &self.name
    }

    fn components(&self) -> BoxFuture<'_, Result<Vec<UiComponent>>> {
        let out = self.components.clone();
        Box::pin(async move { Ok(out) })
    }
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn UiComponentProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn UiComponentProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(|e| e.into_inner());
    let name = provider.name().to_string();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn UiComponentProvider>> {
    GLOBAL.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(|e| e.into_inner());
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

/// Every valid component across providers matching `args`. A failing provider
/// or an invalid component is skipped (logged) so one plugin can't blank the
/// catalog.
pub async fn components(args: &ComponentsListArgs) -> Vec<UiComponent> {
    let mut out = Vec::new();
    for p in providers() {
        let name = p.name().to_string();
        let list = match p.components().await {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(provider = %name, error = %e, "ui component provider failed");
                continue;
            }
        };
        for mut c in list {
            c.plugin = name.clone();
            if let Err(e) = c.check(&name) {
                tracing::warn!(provider = %name, error = %e, "ui component dropped");
                continue;
            }
            if args.matches(&c) {
                out.push(c);
            }
        }
    }
    out
}

pub async fn find(component_id: &str) -> Option<UiComponent> {
    components(&ComponentsListArgs::default())
        .await
        .into_iter()
        .find(|c| c.id == component_id)
}

// ── Host-side loaded-plugin proxy ────────────────────────────────────────────

pub const COMPONENTS_OP: &str = "components";

/// Plugin-side: answer a proxied op against an in-process provider.
pub async fn dispatch_op(
    provider: &dyn UiComponentProvider,
    op: &str,
) -> std::result::Result<serde_json::Value, serde_json::Value> {
    match op {
        COMPONENTS_OP => {
            let out = provider
                .components()
                .await
                .map_err(|e| serde_json::Value::String(format!("{e:#}")))?;
            serde_json::to_value(&out).map_err(|e| serde_json::Value::String(e.to_string()))
        }
        other => Err(serde_json::Value::String(format!(
            "unknown ui_component op: {other}"
        ))),
    }
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(&str, serde_json::Value) -> std::result::Result<serde_json::Value, serde_json::Value>
        + Send
        + Sync
        + 'static,
>;

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(UiComponentProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct UiComponentProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl UiComponentProvider for UiComponentProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn components(&self) -> BoxFuture<'_, Result<Vec<UiComponent>>> {
        let invoke = self.invoke.clone();
        let name = self.name.clone();
        Box::pin(async move {
            let out =
                tokio::task::spawn_blocking(move || invoke(COMPONENTS_OP, serde_json::Value::Null))
                    .await
                    .map_err(|e| anyhow::anyhow!("ui_component '{name}' task panicked: {e}"))?
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "ui_component '{name}' components failed: {}",
                            crate::render_invoke_error(&e)
                        )
                    })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("ui_component '{name}' returned invalid JSON: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_view() -> serde_json::Value {
        json!({
            "schema_version": 1,
            "title": "node",
            "fallback": "update your client",
            "root": { "type": "stack", "children": [
                { "type": "stat", "label": "cpu", "value": "12", "unit": "%" },
                { "type": "badge", "text": "online", "tone": "ok" },
                { "type": "table", "columns": [{"key":"n","label":"Name"}], "rows": [["a"]] },
                { "type": "kv", "pairs": [{"key":"k","value":"v"}] },
                { "type": "chart", "series": [{"label":"load","points":[0.1,0.2]}] },
                { "type": "form", "schema": {"type":"object"},
                  "submit": {"tool":"demo.apply","args":{},"dry_run":true} },
                { "type": "button", "label": "Restart",
                  "action": {"tool":"demo.restart","confirm":"Sure?"} },
                { "type": "link", "label": "open", "href": "/systems/x" },
                { "type": "grid", "columns": 2, "children": [{ "type": "text", "text": "hi" }] },
                { "type": "list", "items": [{ "type": "fallback", "text": "n/a" }] }
            ]}
        })
    }

    #[test]
    fn view_round_trips_through_serde() {
        let vm = ViewModel::from_value(sample_view()).expect("valid");
        let back = serde_json::to_value(&vm).unwrap();
        assert_eq!(ViewModel::from_value(back).unwrap(), vm);
    }

    #[test]
    fn component_round_trips_and_defaults_version() {
        let c: UiComponent = serde_json::from_value(json!({
            "id": "demo.node", "kind": "card",
            "binds": {"domain":"compute","resource_kind":"node"},
            "view_tool": "demo.node_view", "refresh_s": 30
        }))
        .unwrap();
        assert_eq!(c.schema_version, SCHEMA_VERSION);
        let back: UiComponent = serde_json::from_value(serde_json::to_value(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn json_schema_emits_for_both_shapes() {
        let s = serde_json::to_value(schemars::schema_for!(ViewModel)).unwrap();
        assert!(s.to_string().contains("\"stack\""));
        let s = serde_json::to_value(schemars::schema_for!(UiComponent)).unwrap();
        assert!(s.to_string().contains("view_tool"));
    }

    #[test]
    fn rejects_malformed_views() {
        let bad = [
            json!({"schema_version":1,"root":{"type":"carousel","items":[]}}),
            json!({"schema_version":2,"root":{"type":"text","text":"x"}}),
            json!({"schema_version":0,"root":{"type":"text","text":"x"}}),
            json!({"schema_version":1,"root":{"type":"table",
                "columns":[{"key":"a","label":"A"}],"rows":[["1","2"]]}}),
            json!({"schema_version":1,"root":{"type":"grid","columns":0,"children":[]}}),
            json!({"schema_version":1,"root":{"type":"link","label":"x","href":"javascript:alert(1)"}}),
            json!({"schema_version":1,"root":{"type":"link","label":"x","href":"//evil.example"}}),
            json!({"schema_version":1,"root":{"type":"button","label":"x","action":{"tool":""}}}),
            json!({"schema_version":1,"root":{"type":"button","label":"x",
                "action":{"tool":"a.b","args":[1]}}}),
            json!({"schema_version":1,"root":{"type":"form","schema":true,
                "submit":{"tool":"a.b"}}}),
            json!({"root":{"type":"text","text":"x"}}),
        ];
        for v in bad {
            assert!(ViewModel::from_value(v.clone()).is_err(), "accepted {v}");
        }
    }

    #[test]
    fn rejects_overly_deep_views() {
        let mut node = json!({"type":"text","text":"leaf"});
        for _ in 0..MAX_DEPTH {
            node = json!({"type":"stack","children":[node]});
        }
        let err = ViewModel::from_value(json!({"schema_version":1,"root":node})).unwrap_err();
        assert!(err.contains("deeper"), "{err}");
    }

    #[tokio::test]
    async fn registry_aggregates_filters_and_stamps_plugin() {
        register_provider(Arc::new(StaticComponents {
            name: "uic-a".into(),
            components: vec![
                UiComponent::new(
                    "uic-a.node",
                    ComponentKind::Card,
                    "compute",
                    "node",
                    "uic-a.v1",
                ),
                UiComponent::new(
                    "uic-a.disk",
                    ComponentKind::Panel,
                    "storage",
                    "pool",
                    "uic-a.v2",
                ),
                // Not namespaced under its plugin: dropped.
                UiComponent::new(
                    "uic-b.node",
                    ComponentKind::Card,
                    "compute",
                    "node",
                    "uic-a.v3",
                ),
            ],
        }));
        let mut spoof = UiComponent::new(
            "uic-b.guest",
            ComponentKind::View,
            "compute",
            "guest",
            "uic-b.v",
        );
        spoof.plugin = "uic-a".into();
        register_provider(Arc::new(StaticComponents {
            name: "uic-b".into(),
            components: vec![spoof],
        }));

        let mine = |all: Vec<UiComponent>| {
            all.into_iter()
                .filter(|c| c.plugin == "uic-a" || c.plugin == "uic-b")
                .collect::<Vec<_>>()
        };
        let all = mine(components(&ComponentsListArgs::default()).await);
        let ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["uic-a.node", "uic-a.disk", "uic-b.guest"]);
        assert_eq!(all[2].plugin, "uic-b");

        let compute = mine(
            components(&ComponentsListArgs {
                domain: Some("compute".into()),
                ..Default::default()
            })
            .await,
        );
        assert_eq!(compute.len(), 2);
        let nodes = components(&ComponentsListArgs {
            domain: Some("compute".into()),
            resource_kind: Some("node".into()),
            plugin: Some("uic-a".into()),
        })
        .await;
        assert_eq!(nodes.len(), 1);
        assert_eq!(find("uic-a.disk").await.unwrap().view_tool, "uic-a.v2");

        assert!(deregister_provider("uic-a"));
        assert!(deregister_provider("uic-b"));
        assert!(find("uic-a.disk").await.is_none());
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_reads_components_through_invoke() {
        let thunk: InvokeThunk = Arc::new(|op, _| {
            assert_eq!(op, COMPONENTS_OP);
            Ok(json!([{ "id": "uic-p.x", "kind": "view",
                "binds": {"domain":"d","resource_kind":"k"}, "view_tool": "uic-p.x_view" }]))
        });
        register_from_def("uic-p".into(), thunk).unwrap();
        let got = components(&ComponentsListArgs {
            plugin: Some("uic-p".into()),
            ..Default::default()
        })
        .await;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].plugin, "uic-p");
        assert!(deregister_provider("uic-p"));
    }
}
