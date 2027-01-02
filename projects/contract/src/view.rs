use std::collections::BTreeMap;

use crate::resource::Method;
use crate::roles::satisfies;

pub const VIEW_EXTENSION: &str = "x-orca-view";
pub const VIEWS_SCHEMA_VERSION: u32 = 1;
pub const UNORDERED: u32 = u32::MAX;
const INITIALISMS: [&str; 25] = [
    "CI", "CA", "ID", "IP", "URL", "DNS", "VLAN", "TTL", "SSH", "TLS", "CPU", "GPU", "MAC", "API",
    "UUID", "FP", "WOL", "UI", "OS", "NFS", "SMB", "LXC", "VM", "URI", "URLs",
];

#[orca_macros::object(copy, eq, ord, rename_all = "kebab-case")]
pub enum NavGroupKey {
    Overview,
    Systems,
    Network,
    Storage,
    Home,
    Media,
    Access,
    Operations,
}

#[orca_macros::object(eq, default, omit_empty)]
pub struct ViewHints {
    pub label: Option<String>,
    pub plural: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub group: Option<NavGroupKey>,
    pub order: Option<u32>,
    pub nav: Option<bool>,
    pub primary: Option<String>,
    pub status: Option<String>,
    pub columns: Option<Vec<String>>,
    pub key: Option<String>,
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
    Bytes,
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
            | "succeeded" | "success" | "done" | "complete" | "completed" | "applied"
            | "resolved" | "approved" | "executed" | "loaded" | "local" => Self::Ok,
            "degraded" | "warning" | "warn" | "pending" | "starting" | "stopping" | "paused"
            | "updating" | "syncing" | "stale" | "draining" | "denied" | "revoked"
            | "awaiting_local" | "awaiting_remote" | "installednotloaded" | "invited"
            | "waking" => Self::Warning,
            "failed" | "error" | "critical" | "down" | "offline" | "unhealthy" | "dead"
            | "crashed" | "unreachable" => Self::Critical,
            "stopped" | "disabled" | "idle" | "asleep" | "busy" | "info" | "created" | "queued" => {
                Self::Info
            }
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
    #[orca(default, skip_if = "Vec::is_empty")]
    pub fields: Vec<Self>,
    #[orca(optional)]
    pub item: Option<FieldWidget>,
    #[orca(optional)]
    pub reference: Option<String>,
}

#[orca_macros::object(eq)]
pub struct ViewColumn {
    pub key: String,
    pub title: String,
    pub widget: FieldWidget,
    pub priority: u32,
    pub sortable: bool,
    #[orca(optional)]
    pub reference: Option<String>,
}

#[orca_macros::object(eq)]
pub struct ViewDetail {
    pub key: String,
    pub title: String,
    pub widget: FieldWidget,
    #[orca(optional)]
    pub reference: Option<String>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub fields: Vec<Self>,
}

#[orca_macros::object(eq)]
pub struct ViewSection {
    pub name: String,
    pub title: String,
    pub fields: Vec<ViewDetail>,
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
pub struct ViewAction {
    pub name: String,
    pub title: String,
    #[orca(optional)]
    pub description: Option<String>,
    pub path: String,
    pub access: VerbAccess,
    pub form: Vec<ViewField>,
    pub result: Vec<ViewDetail>,
    pub plannable: bool,
}

#[orca_macros::object(eq)]
pub struct ViewRelated {
    pub name: String,
    pub title: String,
    #[orca(optional)]
    pub description: Option<String>,
    pub path: String,
    pub access: VerbAccess,
    pub many: bool,
    pub columns: Vec<ViewColumn>,
    pub sections: Vec<ViewSection>,
}

#[orca_macros::object(partial_eq)]
pub struct ResourceView {
    pub version: u32,
    pub resource: String,
    pub path: String,
    pub label: String,
    pub plural: String,
    #[orca(optional)]
    pub description: Option<String>,
    #[orca(optional)]
    pub icon: Option<String>,
    pub nav: bool,
    pub group: NavGroupKey,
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
    pub actions: Vec<ViewAction>,
    pub related: Vec<ViewRelated>,
    #[orca(optional)]
    pub status: Option<StatusMapping>,
}

impl ResourceView {
    #[must_use]
    pub fn for_role(mut self, role: &str) -> Option<Self> {
        self.verbs.retain(|_, access| satisfies(role, &access.role));
        self.actions
            .retain(|action| satisfies(role, &action.access.role));
        self.related
            .retain(|related| satisfies(role, &related.access.role));
        let verbs = &self.verbs;
        self.forms.retain(|verb, _| verbs.contains_key(verb));
        let readable = verbs.contains_key(&ViewVerb::List) || verbs.contains_key(&ViewVerb::Get);
        readable.then_some(self)
    }
}

#[orca_macros::object(eq)]
pub struct NavGroup {
    pub name: NavGroupKey,
    pub title: String,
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
    let mut ordered: Vec<&ResourceView> = views.into_iter().filter(|view| view.nav).collect();
    ordered.sort_by(|a, b| (a.group, a.order, &a.label).cmp(&(b.group, b.order, &b.label)));
    let mut groups: Vec<NavGroup> = Vec::new();
    for view in ordered {
        match groups.last_mut() {
            Some(group) if group.name == view.group => {
                group.resources.push(view.resource.clone());
            }
            _ => groups.push(NavGroup {
                name: view.group,
                title: title_case(view.group.as_str()),
                resources: vec![view.resource.clone()],
            }),
        }
    }
    groups
}

fn words(key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in key.chars() {
        if ch == '_' || ch == '-' || ch == '.' || ch == ' ' {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else if ch.is_uppercase() && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            current.extend(ch.to_lowercase());
        } else {
            current.extend(ch.to_lowercase());
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn title_word(word: &str) -> String {
    if let Some(initialism) = INITIALISMS
        .iter()
        .find(|initialism| initialism.eq_ignore_ascii_case(word))
    {
        return (*initialism).to_owned();
    }
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[must_use]
pub fn title_case(key: &str) -> String {
    words(key)
        .iter()
        .map(|word| title_word(word))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_capitalize_words_and_known_initialisms() {
        assert_eq!(title_case("serviceInstance"), "Service Instance");
        assert_eq!(title_case("storage-mounts"), "Storage Mounts");
        assert_eq!(title_case("ci-runner"), "CI Runner");
        assert_eq!(title_case("rotate_ca"), "Rotate CA");
        assert_eq!(title_case("consumerUnitId"), "Consumer Unit ID");
        assert_eq!(title_case("identity"), "Identity");
        assert_eq!(title_case("peer_pubkey_fp"), "Peer Pubkey FP");
        assert_eq!(title_case("wolReason"), "WOL Reason");
        assert_eq!(title_case("repoUrls"), "Repo URLs");
    }

    #[test]
    fn a_resting_system_is_information_not_a_problem() {
        assert_eq!(Severity::of_status("asleep"), Severity::Info);
        assert_eq!(Severity::of_status("busy"), Severity::Info);
        assert_eq!(Severity::of_status("failed"), Severity::Critical);
    }

    #[test]
    fn decisions_and_lifecycle_states_have_severities() {
        for value in ["resolved", "approved", "executed", "loaded", "local"] {
            assert_eq!(Severity::of_status(value), Severity::Ok, "{value}");
        }
        for value in [
            "denied",
            "revoked",
            "awaiting_local",
            "awaiting_remote",
            "installedNotLoaded",
            "invited",
            "waking",
        ] {
            assert_eq!(Severity::of_status(value), Severity::Warning, "{value}");
        }
        for value in [
            "dismissed",
            "suppressed",
            "expired",
            "manifest",
            "notInstalled",
        ] {
            assert_eq!(Severity::of_status(value), Severity::Unknown, "{value}");
        }
    }

    #[test]
    fn the_schema_accepts_only_its_own_version() {
        assert_eq!(
            json_schema().pointer("/properties/version/const"),
            Some(&VIEWS_SCHEMA_VERSION.into())
        );
    }
}
