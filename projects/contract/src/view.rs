use std::collections::BTreeMap;

use crate::resource::Method;
use crate::roles::satisfies;

pub const VIEW_EXTENSION: &str = "x-orca-view";
pub const VIEWS_SCHEMA_VERSION: u32 = 1;
pub const VIEWS_COMPONENT: &str = "OrcaViews";

#[orca_macros::object(copy, eq, ord, rename_all = "kebab-case")]
pub enum ViewVerb {
    List,
    Get,
    Create,
    Patch,
    BulkPatch,
    Delete,
    Watch,
}

impl ViewVerb {
    #[must_use]
    pub const fn of(method: Method) -> Self {
        match method {
            Method::List => Self::List,
            Method::Get => Self::Get,
            Method::Create => Self::Create,
            Method::Patch => Self::Patch,
            Method::BulkPatch => Self::BulkPatch,
            Method::Delete => Self::Delete,
        }
    }
}

#[orca_macros::object(copy, eq, rename_all = "kebab-case")]
pub enum FieldWidget {
    Text,
    Number,
    Toggle,
    Select,
    Timestamp,
    Secret,
    List,
    Object,
}

#[orca_macros::object(copy, eq, rename_all = "kebab-case")]
pub enum Severity {
    Ok,
    Info,
    Warning,
    Critical,
    Unknown,
}

impl Severity {
    #[must_use]
    pub fn of_status(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "ok" | "healthy" | "running" | "active" | "ready" | "online" | "up" | "enabled"
            | "succeeded" | "success" | "done" | "complete" | "completed" | "applied" => Self::Ok,
            "degraded" | "warning" | "warn" | "pending" | "starting" | "stopping" | "paused"
            | "updating" | "syncing" | "stale" | "draining" => Self::Warning,
            "failed" | "error" | "critical" | "down" | "offline" | "unhealthy" | "dead"
            | "crashed" | "unreachable" => Self::Critical,
            "stopped" | "disabled" | "idle" | "info" | "created" | "queued" => Self::Info,
            _ => Self::Unknown,
        }
    }
}

#[orca_macros::object(eq)]
pub struct FieldConstraints {
    #[orca(optional)]
    pub minimum: Option<f64>,
    #[orca(optional)]
    pub maximum: Option<f64>,
    #[orca(optional)]
    pub min_length: Option<u64>,
    #[orca(optional)]
    pub max_length: Option<u64>,
    #[orca(optional)]
    pub pattern: Option<String>,
    #[orca(optional)]
    pub format: Option<String>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[orca_macros::object(eq)]
pub struct ViewField {
    pub key: String,
    pub title: String,
    pub widget: FieldWidget,
    pub required: bool,
    #[orca(optional)]
    pub description: Option<String>,
    pub constraints: FieldConstraints,
}

#[orca_macros::object(eq)]
pub struct ViewColumn {
    pub key: String,
    pub title: String,
    pub widget: FieldWidget,
}

#[orca_macros::object(eq)]
pub struct ViewSection {
    pub title: String,
    pub fields: Vec<String>,
}

#[orca_macros::object(eq)]
pub struct StatusMapping {
    pub field: String,
    pub severities: BTreeMap<String, Severity>,
}

#[orca_macros::object(eq)]
pub struct VerbAccess {
    pub role: String,
    #[orca(default, skip_if = "std::ops::Not::not")]
    pub step_up: bool,
    #[orca(default, skip_if = "std::ops::Not::not")]
    pub second_factor: bool,
}

#[orca_macros::object(eq)]
pub struct ResourceView {
    pub resource: String,
    pub label: String,
    pub plural: String,
    #[orca(optional)]
    pub description: Option<String>,
    pub icon: String,
    pub group: String,
    pub order: u32,
    pub singleton: bool,
    pub primary: String,
    pub columns: Vec<ViewColumn>,
    pub sections: Vec<ViewSection>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub form: Vec<ViewField>,
    pub verbs: BTreeMap<ViewVerb, VerbAccess>,
    #[orca(optional)]
    pub status: Option<StatusMapping>,
}

impl ResourceView {
    #[must_use]
    pub fn for_role(mut self, role: &str) -> Option<Self> {
        self.verbs.retain(|_, access| satisfies(role, &access.role));
        let readable = self.verbs.contains_key(&ViewVerb::List) || self.verbs.contains_key(&ViewVerb::Get);
        if !self.verbs.contains_key(&ViewVerb::Create) && !self.verbs.contains_key(&ViewVerb::Patch) {
            self.form.clear();
        }
        readable.then_some(self)
    }
}

#[orca_macros::object(eq)]
pub struct NavGroup {
    pub name: String,
    pub resources: Vec<String>,
}

#[orca_macros::object(eq)]
pub struct ViewsDocument {
    pub version: u32,
    pub nav: Vec<NavGroup>,
    pub views: BTreeMap<String, ResourceView>,
}

impl ViewsDocument {
    #[must_use]
    pub fn of(views: impl IntoIterator<Item = ResourceView>) -> Self {
        let views: BTreeMap<String, ResourceView> =
            views.into_iter().map(|view| (view.resource.clone(), view)).collect();
        let mut ordered: Vec<&ResourceView> = views.values().collect();
        ordered.sort_by(|a, b| (&a.group, a.order, &a.label).cmp(&(&b.group, b.order, &b.label)));
        let mut nav: Vec<NavGroup> = Vec::new();
        for view in ordered {
            match nav.last_mut() {
                Some(group) if group.name == view.group => group.resources.push(view.resource.clone()),
                _ => nav.push(NavGroup {
                    name: view.group.clone(),
                    resources: vec![view.resource.clone()],
                }),
            }
        }
        Self {
            version: VIEWS_SCHEMA_VERSION,
            nav,
            views,
        }
    }

    #[must_use]
    pub fn for_role(self, role: &str) -> Self {
        Self::of(self.views.into_values().filter_map(|view| view.for_role(role)))
    }
}
