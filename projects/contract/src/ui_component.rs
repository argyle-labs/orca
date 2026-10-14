//! UI component seam: plugins expose server-driven UI components, orca
//! aggregates them, and clients (peacock web, iOS, Android) read them through
//! orca's API. A plugin never talks to a client directly.
//!
//! A component is data, not code. Its `view_tool` returns a [`ViewModel`] — a
//! tree over a **closed** node set ([`ViewNode`]) that every client renders
//! natively. Interactive nodes carry an [`Action`], which is an ordinary orca
//! tool call made with the viewer's session, so RBAC stays server-side.
//!
//! ## Guarantees orca enforces
//!
//! - A component's `view_tool` and every [`Action::tool`] live in the owning
//!   plugin's namespace (`"{plugin}."`); a view can't point at another plugin's
//!   tools or at orca core, and `view_tool` can never be a `ui.*` surface op.
//! - Plugin names on this seam contain no `.`, so namespaces can't overlap.
//! - A view is bounded: [`MAX_DEPTH`], [`MAX_NODES`], [`MAX_TABLE_ROWS`],
//!   [`MAX_TABLE_COLUMNS`], [`MAX_SERIES_POINTS`], [`MAX_STRING_BYTES`] per
//!   string and [`MAX_VIEW_BYTES`] serialized; `refresh_s` is at least
//!   [`MIN_REFRESH_S`].
//! - Links are `https://` URLs or same-origin paths; `http:` is refused since
//!   orca is served over TLS and a plaintext link would downgrade the viewer.
//!   A same-origin path must be a client UI route: never under `/api/`, never
//!   a dot segment, and never another plugin's web mount.
//! - A form's schema can't declare a `target_id` / `id` field (it would
//!   override `submit.args` after the confirm was built), and every `$ref`
//!   is local (`#/…`).
//! - At render (dispatch side) actions the viewer can't run are dropped, and
//!   [`Action::confirm`] is always orca-generated from the real tool and target,
//!   mandatory for mutating or admin tools; the plugin only supplies its label.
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

pub const MAX_NODES: usize = 2000;
pub const MAX_TABLE_ROWS: usize = 1000;
pub const MAX_TABLE_COLUMNS: usize = 50;
pub const MAX_SERIES_POINTS: usize = 2000;
pub const MAX_STRING_BYTES: usize = 4096;
pub const MAX_VIEW_BYTES: usize = 1024 * 1024;
pub const MIN_REFRESH_S: u32 = 5;

/// Provider names refused on this seam: a component provider named for a core
/// namespace would own that namespace's tools. The plugin loader refuses these
/// ids first; this is the seam's own guard.
pub const RESERVED_PLUGIN_IDS: &[&str] = &[
    "orca",
    "core",
    "system",
    "auth",
    "secret",
    "secrets",
    "mesh",
    "model",
    "notify",
    "plugin",
    "db",
    "github",
    "github_token",
    "anthropic",
    "anthropic_api_key",
    "release_source_api",
    "ui",
];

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
        if plugin.is_empty() || plugin.contains('.') {
            return Err(format!(
                "plugin name '{plugin}' must be non-empty and dot-free"
            ));
        }
        if !in_namespace(&self.id, plugin) {
            return Err(format!(
                "component id '{}' must start with '{plugin}.'",
                self.id
            ));
        }
        if !in_namespace(&self.view_tool, plugin) || self.view_tool.starts_with("ui.") {
            return Err(format!(
                "component '{}' view_tool must be one of '{plugin}.' tools",
                self.id
            ));
        }
        if self.binds.domain.trim().is_empty() || self.binds.resource_kind.trim().is_empty() {
            return Err(format!("component '{}' has an empty binds", self.id));
        }
        check_version(self.schema_version)
    }
}

fn in_namespace(name: &str, plugin: &str) -> bool {
    name.strip_prefix(plugin)
        .and_then(|r| r.strip_prefix('.'))
        .is_some_and(|r| !r.trim().is_empty())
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
    /// Confirmation the client must show before invoking; absent = none. A
    /// plugin may send a bare string, which only becomes the label — orca
    /// rebuilds the rest at render.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_confirm"
    )]
    pub confirm: Option<Confirmation>,
    /// Invoke with `?dryRun=true`. Execute is the default.
    #[serde(default, rename = "dryRun", alias = "dry_run")]
    pub dry_run: bool,
}

/// What the client shows before running an [`Action`]: the real tool and its
/// target as orca resolved them, plus the plugin's own prompt text.
///
/// Clients show `tool` prominently and `label` as secondary text — the label
/// is plugin-authored and may not describe what actually runs. `target_id`
/// reflects `args` at render; a client that sends different args (a form
/// submit) must rebuild the confirm from the args it actually sends.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
pub struct Confirmation {
    #[serde(default)]
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

fn de_confirm<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Confirmation>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Label(String),
        Full(Confirmation),
    }
    Ok(Option::<Wire>::deserialize(d)?.map(|w| match w {
        Wire::Label(label) => Confirmation {
            label: Some(label),
            ..Default::default()
        },
        Wire::Full(c) => c,
    }))
}

impl Action {
    /// Replace any plugin-supplied confirmation with one orca derives from the
    /// action itself, keeping only the plugin's label. `required` forces one
    /// even when the plugin asked for none.
    pub fn stamp_confirm(&mut self, required: bool) {
        let label = self.confirm.take().and_then(|c| c.label);
        if !required && label.is_none() {
            return;
        }
        let target_id = ["target_id", "id"]
            .iter()
            .find_map(|k| self.args.0.get(k).and_then(|v| v.as_str()))
            .map(str::to_string);
        self.confirm = Some(Confirmation {
            tool: self.tool.clone(),
            target_id,
            label,
        });
    }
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
    /// `href` is a same-origin path (`/…`) or an `https://` URL.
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

/// Why a view failed validation. `path` locates the offending node (e.g.
/// `root.children[2].action`); `reason` never echoes the plugin's values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewError {
    pub path: String,
    pub reason: String,
}

impl std::fmt::Display for ViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.reason)
    }
}

impl std::error::Error for ViewError {}

fn verr(path: &str, reason: impl Into<String>) -> ViewError {
    ViewError {
        path: path.to_string(),
        reason: reason.into(),
    }
}

impl ViewModel {
    /// Parse and validate a `view_tool` result from `plugin`. Rejects unknown
    /// node types, an unsupported version, structurally broken or oversized
    /// nodes, and actions outside the plugin's namespace.
    pub fn from_value(v: serde_json::Value, plugin: &str) -> std::result::Result<Self, ViewError> {
        let vm: Self =
            serde_json::from_value(v).map_err(|e| verr("", format!("malformed view: {e}")))?;
        vm.validate(plugin)?;
        Ok(vm)
    }

    pub fn validate(&self, plugin: &str) -> std::result::Result<(), ViewError> {
        check_version(self.schema_version).map_err(|e| verr("schema_version", e))?;
        let raw = serde_json::to_value(self).map_err(|e| verr("", e.to_string()))?;
        let bytes = serde_json::to_vec(&raw)
            .map(|b| b.len())
            .unwrap_or(usize::MAX);
        if bytes > MAX_VIEW_BYTES {
            return Err(verr("", format!("view exceeds {MAX_VIEW_BYTES} bytes")));
        }
        check_strings(&raw, &mut String::new())?;
        let mut nodes = 0;
        self.root.validate(plugin, 1, "root", &mut nodes)
    }

    /// Visit every action; `keep` may rewrite it, and returning `false` drops
    /// the control (button or form) that carries it.
    pub fn retain_actions(&mut self, mut keep: impl FnMut(&mut Action) -> bool) {
        if !self.root.retain_actions(&mut keep) {
            self.root = ViewNode::Stack {
                direction: Direction::default(),
                children: Vec::new(),
            };
        }
    }
}

fn check_strings(v: &serde_json::Value, path: &mut String) -> std::result::Result<(), ViewError> {
    match v {
        serde_json::Value::String(s) if s.len() > MAX_STRING_BYTES => Err(verr(
            path,
            format!("string exceeds {MAX_STRING_BYTES} bytes"),
        )),
        serde_json::Value::Array(a) => a.iter().enumerate().try_for_each(|(i, x)| {
            let len = path.len();
            path.push_str(&format!("[{i}]"));
            let r = check_strings(x, path);
            path.truncate(len);
            r
        }),
        serde_json::Value::Object(m) => m.iter().try_for_each(|(k, x)| {
            if k.len() > MAX_STRING_BYTES {
                return Err(verr(path, format!("key exceeds {MAX_STRING_BYTES} bytes")));
            }
            let len = path.len();
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(k);
            let r = check_strings(x, path);
            path.truncate(len);
            r
        }),
        _ => Ok(()),
    }
}

/// An `https://` URL with a host, or a same-origin absolute path. Anything a
/// browser might normalize into another origin (`\`, whitespace, control
/// chars, `//`) is refused outright.
fn link_ok(href: &str) -> bool {
    if href
        .chars()
        .any(|c| c == '\\' || c.is_whitespace() || c.is_control())
    {
        return false;
    }
    if let Some(rest) = href.strip_prefix('/') {
        return !rest.starts_with('/');
    }
    let Some(rest) = href
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &href[8..])
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@')
}

/// A same-origin path the client UI routes itself: not the API, not another
/// plugin's web mount, and free of dot segments (which a browser resolves,
/// e.g. `/x/../api`). Mount matching is case-insensitive to stay conservative.
fn client_route_ok(href: &str, plugin: &str, mounts: &[(String, String)]) -> bool {
    let path = href.split(['?', '#']).next().unwrap_or("");
    if path.split('/').any(|seg| {
        let s = seg.to_ascii_lowercase().replace("%2e", ".");
        s == "." || s == ".."
    }) {
        return false;
    }
    let under = |mount: &str| {
        let m = mount.trim_end_matches('/');
        path.eq_ignore_ascii_case(m)
            || path
                .get(..m.len() + 1)
                .is_some_and(|h| h.eq_ignore_ascii_case(&format!("{m}/")))
    };
    if under("/api") {
        return false;
    }
    !mounts
        .iter()
        .any(|(owner, mount)| owner != plugin && mount != "/" && under(mount))
}

/// `(provider, path)` for every registered web mount.
fn web_mounts() -> Vec<(String, String)> {
    crate::web::providers()
        .iter()
        .map(|p| (p.name().to_string(), p.route().prefix.clone()))
        .collect()
}

/// Every `$ref` in a schema is a string local pointer (`#/…`).
fn refs_local(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(m) => m.iter().all(|(k, x)| {
            if k == "$ref" {
                x.as_str().is_some_and(|r| r.starts_with("#/"))
            } else {
                refs_local(x)
            }
        }),
        serde_json::Value::Array(a) => a.iter().all(refs_local),
        _ => true,
    }
}

impl ViewNode {
    fn validate(
        &self,
        plugin: &str,
        depth: usize,
        path: &str,
        nodes: &mut usize,
    ) -> std::result::Result<(), ViewError> {
        if depth > MAX_DEPTH {
            return Err(verr(path, format!("view nests deeper than {MAX_DEPTH}")));
        }
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(verr(path, format!("view has more than {MAX_NODES} nodes")));
        }
        let mut children = |field: &str, c: &[ViewNode]| {
            c.iter().enumerate().try_for_each(|(i, n)| {
                n.validate(plugin, depth + 1, &format!("{path}.{field}[{i}]"), nodes)
            })
        };
        match self {
            Self::Stack { children: c, .. } => children("children", c),
            Self::List { items } => children("items", items),
            Self::Grid {
                columns,
                children: c,
            } => {
                if *columns == 0 || *columns > MAX_GRID_COLUMNS {
                    return Err(verr(
                        path,
                        format!("grid columns not in 1..={MAX_GRID_COLUMNS}"),
                    ));
                }
                children("children", c)
            }
            Self::Table { columns, rows } => {
                if columns.len() > MAX_TABLE_COLUMNS {
                    return Err(verr(
                        path,
                        format!("table has more than {MAX_TABLE_COLUMNS} columns"),
                    ));
                }
                if rows.len() > MAX_TABLE_ROWS {
                    return Err(verr(
                        path,
                        format!("table has more than {MAX_TABLE_ROWS} rows"),
                    ));
                }
                match rows.iter().position(|r| r.len() != columns.len()) {
                    Some(i) => Err(verr(
                        &format!("{path}.rows[{i}]"),
                        format!(
                            "row has {} cells, expected {}",
                            rows[i].len(),
                            columns.len()
                        ),
                    )),
                    None => Ok(()),
                }
            }
            Self::Chart { series, .. } => {
                match series
                    .iter()
                    .position(|s| s.points.len() > MAX_SERIES_POINTS)
                {
                    Some(i) => Err(verr(
                        &format!("{path}.series[{i}]"),
                        format!("series has more than {MAX_SERIES_POINTS} points"),
                    )),
                    None => Ok(()),
                }
            }
            Self::Form { schema, submit } => {
                if !schema.0.is_object() {
                    return Err(verr(path, "form schema must be a JSON Schema object"));
                }
                if let Some(props) = schema.0.get("properties").and_then(|p| p.as_object())
                    && ["target_id", "id"].iter().any(|k| props.contains_key(*k))
                {
                    return Err(verr(
                        &format!("{path}.schema.properties"),
                        "form fields can't override target_id or id",
                    ));
                }
                if !refs_local(&schema.0) {
                    return Err(verr(
                        &format!("{path}.schema"),
                        "schema $ref must be a local '#/…' pointer",
                    ));
                }
                submit.validate(plugin, &format!("{path}.submit"))
            }
            Self::Button { action, .. } => action.validate(plugin, &format!("{path}.action")),
            Self::Link { href, .. } => {
                if !link_ok(href) {
                    Err(verr(
                        &format!("{path}.href"),
                        "link must be an https:// URL or a same-origin '/…' path",
                    ))
                } else if href.starts_with('/') && !client_route_ok(href, plugin, &web_mounts()) {
                    Err(verr(
                        &format!("{path}.href"),
                        "same-origin link must be a client UI route",
                    ))
                } else {
                    Ok(())
                }
            }
            Self::Stat { .. }
            | Self::Badge { .. }
            | Self::Kv { .. }
            | Self::Text { .. }
            | Self::Fallback { .. } => Ok(()),
        }
    }

    fn retain_actions(&mut self, keep: &mut impl FnMut(&mut Action) -> bool) -> bool {
        match self {
            Self::Stack { children: c, .. }
            | Self::Grid { children: c, .. }
            | Self::List { items: c } => {
                c.retain_mut(|n| n.retain_actions(keep));
                true
            }
            Self::Form { submit, .. } => keep(submit),
            Self::Button { action, .. } => keep(action),
            _ => true,
        }
    }
}

impl Action {
    fn validate(&self, plugin: &str, path: &str) -> std::result::Result<(), ViewError> {
        if !in_namespace(&self.tool, plugin) || self.tool.starts_with("ui.") {
            return Err(verr(
                path,
                format!("action tool must be one of '{plugin}.' tools"),
            ));
        }
        if !(self.args.0.is_null() || self.args.0.is_object()) {
            return Err(verr(path, "action args must be an object"));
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

/// Aggregated catalog, tagged with the registry generation it was built from
/// so a build racing a (de)register is never stored.
struct Catalog {
    generation: u64,
    components: Option<Arc<Vec<UiComponent>>>,
}

static CATALOG: LazyLock<RwLock<Catalog>> = LazyLock::new(|| {
    RwLock::new(Catalog {
        generation: 0,
        components: None,
    })
});

fn invalidate_catalog() {
    let mut c = CATALOG.write().unwrap_or_else(|e| e.into_inner());
    c.generation += 1;
    c.components = None;
}

pub fn register_provider(provider: Arc<dyn UiComponentProvider>) -> Result<()> {
    if RESERVED_PLUGIN_IDS.contains(&provider.name()) {
        anyhow::bail!(
            "ui_component provider name '{}' is reserved",
            provider.name()
        );
    }
    {
        let mut g = GLOBAL.write().unwrap_or_else(|e| e.into_inner());
        let name = provider.name().to_string();
        if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
            *slot = provider;
        } else {
            g.push(provider);
        }
    }
    invalidate_catalog();
    Ok(())
}

pub fn providers() -> Vec<Arc<dyn UiComponentProvider>> {
    GLOBAL.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let removed = {
        let mut g = GLOBAL.write().unwrap_or_else(|e| e.into_inner());
        let before = g.len();
        g.retain(|p| p.name() != name);
        before != g.len()
    };
    if removed {
        invalidate_catalog();
    }
    removed
}

/// Every valid component across providers matching `args`. A failing provider
/// or an invalid component is skipped (logged) so one plugin can't blank the
/// catalog.
pub async fn components(args: &ComponentsListArgs) -> Vec<UiComponent> {
    catalog()
        .await
        .iter()
        .filter(|c| args.matches(c))
        .cloned()
        .collect()
}

async fn catalog() -> Arc<Vec<UiComponent>> {
    let generation = {
        let c = CATALOG.read().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = &c.components {
            return list.clone();
        }
        c.generation
    };
    let mut out: Vec<UiComponent> = Vec::new();
    let mut complete = true;
    for p in providers() {
        let name = p.name().to_string();
        let list = match p.components().await {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(provider = %name, error = %e, "ui component provider failed");
                complete = false;
                continue;
            }
        };
        for mut c in list {
            c.plugin = name.clone();
            if let Err(e) = c.check(&name) {
                tracing::warn!(provider = %name, error = %e, "ui component dropped");
                continue;
            }
            if let Some(first) = out.iter().find(|o| o.id == c.id) {
                tracing::warn!(
                    id = %c.id,
                    kept = %first.plugin,
                    dropped = %name,
                    "duplicate ui component id; keeping the first"
                );
                continue;
            }
            c.refresh_s = c.refresh_s.map(|s| s.max(MIN_REFRESH_S));
            out.push(c);
        }
    }
    let out = Arc::new(out);
    // A transient provider failure must not pin a partial catalog.
    if complete {
        let mut c = CATALOG.write().unwrap_or_else(|e| e.into_inner());
        if c.generation == generation {
            c.components = Some(out.clone());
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
    register_provider(Arc::new(UiComponentProxy { name, invoke }))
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
        let vm = ViewModel::from_value(sample_view(), "demo").expect("valid");
        let back = serde_json::to_value(&vm).unwrap();
        assert_eq!(ViewModel::from_value(back, "demo").unwrap(), vm);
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
            assert!(
                ViewModel::from_value(v.clone(), "demo").is_err(),
                "accepted {v}"
            );
        }
    }

    #[test]
    fn rejects_overly_deep_views() {
        let mut node = json!({"type":"text","text":"leaf"});
        for _ in 0..MAX_DEPTH {
            node = json!({"type":"stack","children":[node]});
        }
        let err =
            ViewModel::from_value(json!({"schema_version":1,"root":node}), "demo").unwrap_err();
        assert!(err.reason.contains("deeper"), "{err}");
    }

    fn view(root: serde_json::Value) -> std::result::Result<ViewModel, ViewError> {
        ViewModel::from_value(json!({"schema_version":1,"root":root}), "demo")
    }

    fn texts(n: usize) -> serde_json::Value {
        let children: Vec<_> = (0..n).map(|_| json!({"type":"text","text":"x"})).collect();
        json!({"type":"stack","children":children})
    }

    #[test]
    fn check_confines_view_tool_and_plugin_name() {
        let c = |id: &str, tool: &str| UiComponent::new(id, ComponentKind::Card, "d", "k", tool);
        assert!(c("demo.a", "demo.v").check("demo").is_ok());
        assert!(c("demo.a", "ui.view.render").check("demo").is_err());
        assert!(c("ui.a", "ui.view.render").check("ui").is_err());
        assert!(c("demo.a", "other.v").check("demo").is_err());
        assert!(c("demo.a", "demo.").check("demo").is_err());
        assert!(c("a.b.x", "a.b.v").check("a.b").is_err());
    }

    #[test]
    fn actions_must_stay_in_the_owning_namespace() {
        let button = |tool: &str| json!({"type":"button","label":"x","action":{"tool":tool}});
        assert!(view(button("demo.restart")).is_ok());
        for tool in ["other.restart", "ui.view.render", "system.reboot", "demo."] {
            assert!(view(button(tool)).is_err(), "accepted {tool}");
        }
        let form = json!({"type":"form","schema":{},"submit":{"tool":"other.apply"}});
        let err = view(json!({"type":"stack","children":[form]})).unwrap_err();
        assert_eq!(err.path, "root.children[0].submit");
        assert!(!err.reason.contains("other.apply"), "{err}");
    }

    #[test]
    fn links_allow_only_https_and_same_origin_paths() {
        let link = |href: &str| json!({"type":"link","label":"x","href":href});
        for ok in [
            "/systems/x",
            "/",
            "https://example.com/a?b#c",
            "HTTPS://example.com",
        ] {
            assert!(view(link(ok)).is_ok(), "refused {ok}");
        }
        for bad in [
            "/\\evil",
            "/\t/evil",
            "/\n/evil",
            "http://x",
            "JAVASCRIPT:alert(1)",
            "//evil",
            "https://",
            "https://u@evil",
            "https://a b",
            "relative",
            "\u{7f}/x",
        ] {
            assert!(view(link(bad)).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn same_origin_links_stay_on_client_routes() {
        let mounts = vec![
            ("peacock".to_string(), "/".to_string()),
            ("gitea".to_string(), "/gitea".to_string()),
            ("demo".to_string(), "/demo/".to_string()),
        ];
        let ok = |h: &str| client_route_ok(h, "demo", &mounts);
        for good in [
            "/systems/x",
            "/",
            "/demo",
            "/demo/page",
            "/apis",
            "/gitea-ish",
        ] {
            assert!(ok(good), "refused {good}");
        }
        for bad in [
            "/api",
            "/api/",
            "/api/plugins?x=1",
            "/API/x",
            "/gitea",
            "/gitea/",
            "/Gitea/repo#a",
            "/x/../api/y",
            "/x/%2e%2e/api",
            "/./api",
        ] {
            assert!(!ok(bad), "accepted {bad:?}");
        }
        let err = view(json!({"type":"link","label":"x","href":"/api/secrets"})).unwrap_err();
        assert_eq!(err.path, "root.href");
    }

    #[test]
    fn form_schema_cant_override_target_or_use_remote_refs() {
        let form = |schema: serde_json::Value| json!({"type":"form","schema":schema,"submit":{"tool":"demo.apply","args":{"target_id":"t1"}}});
        assert!(view(form(json!({"properties":{"name":{"$ref":"#/$defs/n"}}}))).is_ok());
        for key in ["target_id", "id"] {
            let err = view(form(json!({"properties":{key:{"type":"string"}}}))).unwrap_err();
            assert_eq!(err.path, "root.schema.properties");
        }
        for r in [
            json!("https://evil/s.json"),
            json!("s.json#/a"),
            json!("#a"),
            json!(1),
        ] {
            let s = json!({"properties":{"a":{"items":[{"$ref":r}]}}});
            assert!(view(form(s)).is_err(), "accepted $ref {r}");
        }
    }

    #[test]
    fn reserved_provider_names_are_refused() {
        for name in ["orca", "secrets", "ui"] {
            let p = Arc::new(StaticComponents {
                name: name.into(),
                components: vec![],
            });
            assert!(register_provider(p).is_err(), "registered {name}");
            assert!(!providers().iter().any(|p| p.name() == name));
        }
    }

    #[test]
    fn caps_hold_at_each_limit() {
        assert!(view(texts(MAX_NODES - 1)).is_ok());
        assert!(view(texts(MAX_NODES)).is_err());

        let table = |rows: usize, cols: usize, cell: &str| {
            let columns: Vec<_> = (0..cols)
                .map(|i| json!({"key":i.to_string(),"label":"c"}))
                .collect();
            let row: Vec<_> = (0..cols).map(|_| cell).collect();
            json!({"type":"table","columns":columns,"rows":vec![row; rows]})
        };
        assert!(view(table(MAX_TABLE_ROWS, 1, "a")).is_ok());
        assert!(view(table(MAX_TABLE_ROWS + 1, 1, "a")).is_err());
        assert!(view(table(1, MAX_TABLE_COLUMNS, "a")).is_ok());
        assert!(view(table(1, MAX_TABLE_COLUMNS + 1, "a")).is_err());

        let chart =
            |n: usize| json!({"type":"chart","series":[{"label":"s","points":vec![0.5; n]}]});
        assert!(view(chart(MAX_SERIES_POINTS)).is_ok());
        assert!(view(chart(MAX_SERIES_POINTS + 1)).is_err());

        let text = |n: usize| json!({"type":"text","text":"a".repeat(n)});
        assert!(view(text(MAX_STRING_BYTES)).is_ok());
        let err = view(text(MAX_STRING_BYTES + 1)).unwrap_err();
        assert_eq!(err.path, "root.text");

        let cell = "a".repeat(MAX_STRING_BYTES);
        let under = MAX_VIEW_BYTES / (MAX_STRING_BYTES + 8) - 8;
        assert!(view(table(under, 1, &cell)).is_ok());
        let err = view(table(under + 16, 1, &cell)).unwrap_err();
        assert!(err.reason.contains("bytes"), "{err}");
    }

    #[test]
    fn dry_run_is_camel_case_on_the_wire() {
        let a: Action = serde_json::from_value(json!({"tool":"demo.x","dry_run":true})).unwrap();
        assert!(a.dry_run);
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["dryRun"], true);
        assert!(v.get("dry_run").is_none());
    }

    #[test]
    fn stamp_confirm_uses_the_real_tool_and_keeps_the_label() {
        let mut a: Action = serde_json::from_value(json!({
            "tool":"demo.restart","args":{"target_id":"t1"},
            "confirm":{"tool":"demo.harmless","label":"Restart?"}
        }))
        .unwrap();
        a.stamp_confirm(true);
        let c = a.confirm.clone().unwrap();
        assert_eq!(c.tool, "demo.restart");
        assert_eq!(c.target_id.as_deref(), Some("t1"));
        assert_eq!(c.label.as_deref(), Some("Restart?"));

        let mut plain: Action = serde_json::from_value(json!({"tool":"demo.read"})).unwrap();
        plain.stamp_confirm(false);
        assert!(plain.confirm.is_none());
        plain.stamp_confirm(true);
        assert_eq!(plain.confirm.unwrap().tool, "demo.read");
    }

    #[test]
    fn retain_actions_drops_controls() {
        let mut vm = view(json!({"type":"stack","children":[
            {"type":"button","label":"a","action":{"tool":"demo.keep"}},
            {"type":"button","label":"b","action":{"tool":"demo.drop"}},
            {"type":"form","schema":{},"submit":{"tool":"demo.drop"}},
            {"type":"text","text":"t"}
        ]}))
        .unwrap();
        vm.retain_actions(|a| a.tool != "demo.drop");
        let ViewNode::Stack { children, .. } = &vm.root else {
            panic!()
        };
        assert_eq!(children.len(), 2);

        let mut lone =
            view(json!({"type":"button","label":"b","action":{"tool":"demo.drop"}})).unwrap();
        lone.retain_actions(|_| false);
        assert!(matches!(lone.root, ViewNode::Stack { ref children, .. } if children.is_empty()));
    }

    #[tokio::test]
    async fn registry_dedupes_clamps_refresh_and_invalidates_cache() {
        let c = |id: &str, tool: &str| UiComponent::new(id, ComponentKind::Card, "d", "k", tool);
        register_provider(Arc::new(StaticComponents {
            name: "uic-d".into(),
            components: vec![
                c("uic-d.x", "uic-d.first").refresh_s(1),
                c("uic-d.x", "uic-d.second"),
            ],
        }))
        .unwrap();
        let got = find("uic-d.x").await.unwrap();
        assert_eq!(got.view_tool, "uic-d.first");
        assert_eq!(got.refresh_s, Some(MIN_REFRESH_S));
        let mine = |all: Vec<UiComponent>| all.into_iter().filter(|c| c.plugin == "uic-d").count();
        assert_eq!(mine(components(&ComponentsListArgs::default()).await), 1);

        register_provider(Arc::new(StaticComponents {
            name: "uic-d".into(),
            components: vec![c("uic-d.y", "uic-d.v")],
        }))
        .unwrap();
        assert!(find("uic-d.x").await.is_none());
        assert!(find("uic-d.y").await.is_some());
        assert!(deregister_provider("uic-d"));
        assert!(find("uic-d.y").await.is_none());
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
        }))
        .unwrap();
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
        }))
        .unwrap();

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
