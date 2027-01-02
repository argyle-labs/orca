use std::collections::BTreeMap;

use crate::resource::Method;
use crate::roles::satisfies;

pub const VIEW_EXTENSION: &str = "x-orca-view";
pub const NAV_EXTENSION: &str = "x-orca-nav";
pub const VIEWS_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_ORDER: u32 = 100;
pub const MAX_COLUMNS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionHint {
    pub name: &'static str,
    pub fields: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewHints {
    pub type_name: &'static str,
    pub label: Option<&'static str>,
    pub plural: Option<&'static str>,
    pub description: Option<&'static str>,
    pub icon: Option<&'static str>,
    pub group: Option<&'static str>,
    pub order: Option<u32>,
    pub primary: Option<&'static str>,
    pub status: Option<&'static str>,
    pub columns: &'static [&'static str],
    pub sections: &'static [SectionHint],
    pub hidden: &'static [&'static str],
}

impl ViewHints {
    pub const NONE: Self = Self {
        type_name: "",
        label: None,
        plural: None,
        description: None,
        icon: None,
        group: None,
        order: None,
        primary: None,
        status: None,
        columns: &[],
        sections: &[],
        hidden: &[],
    };
}

impl Default for ViewHints {
    fn default() -> Self {
        Self::NONE
    }
}

#[orca_macros::object(copy, eq, ord, rename_all = "kebab-case")]
pub enum ViewVerb {
    List,
    Get,
    Create,
    Patch,
    BulkPatch,
    Delete,
    Upsert,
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
            Method::Upsert => Self::Upsert,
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

#[orca_macros::object(partial_eq)]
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
    pub min_items: Option<u64>,
    #[orca(optional)]
    pub max_items: Option<u64>,
    #[orca(optional)]
    pub pattern: Option<String>,
    #[orca(optional)]
    pub format: Option<String>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[orca_macros::object(partial_eq)]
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
    pub priority: u32,
}

#[orca_macros::object(eq)]
pub struct ViewSection {
    pub name: String,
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

#[orca_macros::object(partial_eq)]
pub struct ResourceView {
    pub version: u32,
    pub resource: String,
    pub label: String,
    pub plural: String,
    #[orca(optional)]
    pub description: Option<String>,
    #[orca(optional)]
    pub icon: Option<String>,
    pub group: String,
    pub order: u32,
    pub singleton: bool,
    pub primary: String,
    #[orca(optional)]
    pub key: Option<String>,
    pub columns: Vec<ViewColumn>,
    pub sections: Vec<ViewSection>,
    #[orca(default, skip_if = "BTreeMap::is_empty")]
    pub forms: BTreeMap<ViewVerb, Vec<ViewField>>,
    pub verbs: BTreeMap<ViewVerb, VerbAccess>,
    #[orca(optional)]
    pub status: Option<StatusMapping>,
}

impl ResourceView {
    #[must_use]
    pub fn for_role(mut self, role: &str) -> Option<Self> {
        self.verbs.retain(|_, access| satisfies(role, &access.role));
        let verbs = &self.verbs;
        self.forms.retain(|verb, _| verbs.contains_key(verb));
        let readable = verbs.contains_key(&ViewVerb::List) || verbs.contains_key(&ViewVerb::Get);
        readable.then_some(self)
    }
}

#[orca_macros::object(eq)]
pub struct NavGroup {
    pub name: String,
    pub resources: Vec<String>,
}

#[orca_macros::object(partial_eq)]
pub struct ViewsDocument {
    pub version: u32,
    pub nav: Vec<NavGroup>,
    pub views: BTreeMap<String, ResourceView>,
}

impl ViewsDocument {
    #[must_use]
    pub fn of(views: impl IntoIterator<Item = ResourceView>) -> Self {
        let views: BTreeMap<String, ResourceView> = views
            .into_iter()
            .map(|view| (view.resource.clone(), view))
            .collect();
        Self {
            version: VIEWS_SCHEMA_VERSION,
            nav: nav(views.values()),
            views,
        }
    }

    #[must_use]
    pub fn for_role(self, role: &str) -> Self {
        Self::of(
            self.views
                .into_values()
                .filter_map(|view| view.for_role(role)),
        )
    }
}

#[must_use]
pub fn json_schema() -> schemars::Schema {
    let mut schema = schemars::schema_for!(ViewsDocument);
    if let Some(version) = schema.pointer_mut("/properties/version")
        && let Some(version) = version.as_object_mut()
    {
        version.insert("const".into(), VIEWS_SCHEMA_VERSION.into());
    }
    schema
}

#[must_use]
pub fn nav<'v>(views: impl IntoIterator<Item = &'v ResourceView>) -> Vec<NavGroup> {
    let mut ordered: Vec<&ResourceView> = views.into_iter().collect();
    ordered.sort_by(|a, b| (&a.group, a.order, &a.label).cmp(&(&b.group, b.order, &b.label)));
    let mut groups: Vec<NavGroup> = Vec::new();
    for view in ordered {
        match groups.last_mut() {
            Some(group) if group.name == view.group => {
                group.resources.push(view.resource.clone());
            }
            _ => groups.push(NavGroup {
                name: view.group.clone(),
                resources: vec![view.resource.clone()],
            }),
        }
    }
    groups
}

#[must_use]
pub fn humanize(key: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut previous_lower = false;
    for c in key.chars() {
        let boundary = c == '_' || c == '-' || c == ' ' || c == '.';
        if boundary || (c.is_uppercase() && previous_lower) {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            previous_lower = false;
            if boundary {
                continue;
            }
        }
        previous_lower = c.is_lowercase() || c.is_ascii_digit();
        word.extend(c.to_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    let sentence = words.join(" ");
    let mut chars = sentence.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[must_use]
pub fn pluralize(label: &str) -> String {
    let lower = label.to_ascii_lowercase();
    let consonant_y = lower.ends_with('y')
        && !lower.ends_with("ay")
        && !lower.ends_with("ey")
        && !lower.ends_with("oy")
        && !lower.ends_with("uy");
    if consonant_y && let Some(stem) = label.strip_suffix(['y', 'Y']) {
        format!("{stem}ies")
    } else if ["s", "x", "z", "ch", "sh"]
        .iter()
        .any(|end| lower.ends_with(end))
    {
        format!("{label}es")
    } else {
        format!("{label}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_read_as_sentences() {
        assert_eq!(humanize("StorageMount"), "Storage mount");
        assert_eq!(humanize("createdAt"), "Created at");
        assert_eq!(humanize("storage-mounts"), "Storage mounts");
        assert_eq!(pluralize("Policy"), "Policies");
        assert_eq!(pluralize("Lamp"), "Lamps");
        assert_eq!(pluralize("Box"), "Boxes");
    }

    #[test]
    fn the_schema_accepts_only_its_own_version() {
        assert_eq!(
            json_schema().pointer("/properties/version/const"),
            Some(&VIEWS_SCHEMA_VERSION.into())
        );
    }
}
