use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const fn enabled_default() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RefKind {
    #[serde(rename = "system")]
    System,
    #[serde(rename = "guest")]
    Guest,
    #[serde(rename = "service")]
    Service,
    #[serde(rename = "person")]
    Person,
    #[serde(rename = "share")]
    Share,
    #[serde(rename = "disk")]
    Disk,
    #[serde(rename = "mount")]
    Mount,
    #[serde(rename = "replication")]
    Replication,
    #[serde(rename = "provider")]
    Provider,
    #[serde(rename = "router")]
    Router,
    #[serde(rename = "workload")]
    Workload,
    #[serde(rename = "cluster")]
    Cluster,
    #[serde(rename = "cloud")]
    Cloud,
    #[serde(rename = "device")]
    Device,
    #[serde(rename = "library")]
    Library,
    #[serde(rename = "plugin")]
    Plugin,
    #[serde(rename = "secret")]
    Secret,
    #[serde(rename = "channel")]
    Channel,
    #[serde(rename = "app")]
    App,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ref {
    pub id: Uuid,
    pub kind: RefKind,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Segment {
    Text(SegmentText),
    Ref(SegmentRef),
    Addr(SegmentAddr),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentText {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentRef {
    pub r#ref: Ref,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentAddr {
    pub addr: String,
}

pub type Text = Vec<Segment>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum HealthLevel {
    #[serde(rename = "ok")]
    Ok,
    #[serde(rename = "warn")]
    Warn,
    #[serde(rename = "critical")]
    Critical,
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Tone {
    #[serde(rename = "neutral")]
    Neutral,
    #[serde(rename = "success")]
    Success,
    #[serde(rename = "warning")]
    Warning,
    #[serde(rename = "error")]
    Error,
    #[serde(rename = "info")]
    Info,
    #[serde(rename = "accent")]
    Accent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Status {
    pub label: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fact {
    pub id: String,
    pub label: String,
    pub value: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DestinationKind {
    #[serde(rename = "storage")]
    Storage,
    #[serde(rename = "disks")]
    Disks,
    #[serde(rename = "mounts")]
    Mounts,
    #[serde(rename = "mount")]
    Mount,
    #[serde(rename = "replication")]
    Replication,
    #[serde(rename = "routes")]
    Routes,
    #[serde(rename = "entity")]
    Entity,
    #[serde(rename = "interfaces")]
    Interfaces,
    #[serde(rename = "router")]
    Router,
    #[serde(rename = "dns")]
    Dns,
    #[serde(rename = "migrate")]
    Migrate,
    #[serde(rename = "migration")]
    Migration,
    #[serde(rename = "service")]
    Service,
    #[serde(rename = "logs")]
    Logs,
    #[serde(rename = "topology")]
    Topology,
    #[serde(rename = "workloads")]
    Workloads,
    #[serde(rename = "workload")]
    Workload,
    #[serde(rename = "deploy")]
    Deploy,
    #[serde(rename = "backups")]
    Backups,
    #[serde(rename = "users")]
    Users,
    #[serde(rename = "libraries")]
    Libraries,
    #[serde(rename = "downloads")]
    Downloads,
    #[serde(rename = "notifications")]
    Notifications,
    #[serde(rename = "secrets")]
    Secrets,
    #[serde(rename = "plugins")]
    Plugins,
    #[serde(rename = "plugin")]
    Plugin,
    #[serde(rename = "rollouts")]
    Rollouts,
    #[serde(rename = "changes")]
    Changes,
    #[serde(rename = "service_new")]
    ServiceNew,
    #[serde(rename = "systems")]
    Systems,
    #[serde(rename = "actions")]
    Actions,
    #[serde(rename = "releases")]
    Releases,
    #[serde(rename = "home")]
    Home,
    #[serde(rename = "apps")]
    Apps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub kind: DestinationKind,
    pub id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tile {
    pub id: String,
    pub label: String,
    pub value: Text,
    pub health: HealthLevel,
    pub target: Option<Target>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum FieldKind {
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "number")]
    Number,
    #[serde(rename = "select")]
    Select,
    #[serde(rename = "choice")]
    Choice,
    #[serde(rename = "toggle")]
    Toggle,
    #[serde(rename = "list")]
    List,
    #[serde(rename = "rows")]
    Rows,
    #[serde(rename = "path")]
    Path,
    #[serde(rename = "secret_ref")]
    SecretRef,
    #[serde(rename = "secret")]
    Secret,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FieldCell {
    Text(String),
    Number(f64),
    Flag(bool),
}

pub type FieldRow = BTreeMap<String, FieldCell>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FieldValue {
    Cell(FieldCell),
    List(Vec<String>),
    Rows(Vec<FieldRow>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldOption {
    pub value: String,
    pub label: Text,
    pub summary: Option<Text>,
    pub available: bool,
    pub reason: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FormField {
    pub id: String,
    pub label: String,
    pub kind: FieldKind,
    pub value: FieldValue,
    pub required: bool,
    pub options: Vec<FieldOption>,
    pub columns: Vec<Self>,
    pub help: Option<Text>,
    pub behaviors: Vec<FieldBehavior>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum FieldBehavior {
    #[serde(rename = "masked")]
    Masked,
    #[serde(rename = "refresh")]
    Refresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ActionIntent {
    #[serde(rename = "primary")]
    Primary,
    #[serde(rename = "secondary")]
    Secondary,
    #[serde(rename = "destructive")]
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum EditorKind {
    #[serde(rename = "replication")]
    Replication,
    #[serde(rename = "routes")]
    Routes,
    #[serde(rename = "rank")]
    Rank,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DraftKind {
    #[default]
    #[serde(rename = "service")]
    Service,
    #[serde(rename = "deploy")]
    Deploy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ActionOpens {
    #[serde(rename = "plan", rename_all = "camelCase")]
    Plan,
    #[serde(rename = "form", rename_all = "camelCase")]
    Form { title: Text, fields: Vec<FormField> },
    #[serde(rename = "editor", rename_all = "camelCase")]
    Editor {
        editor: EditorKind,
        subject: Option<Uuid>,
    },
    #[serde(rename = "draft", rename_all = "camelCase")]
    Draft {
        draft: DraftKind,
        subject: Option<Uuid>,
        step: Option<String>,
    },
    #[serde(rename = "link", rename_all = "camelCase")]
    Link { target: Target },
    #[serde(rename = "reveal", rename_all = "camelCase")]
    Reveal { account: Uuid },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AllowedAction {
    pub id: String,
    pub label: Text,
    pub aria_label: Text,
    pub intent: ActionIntent,
    pub available: bool,
    pub reason: Option<Text>,
    pub opens: ActionOpens,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemediationView {
    pub id: String,
    pub health: HealthLevel,
    pub title: Text,
    pub cause: Option<Text>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attention {
    pub id: String,
    pub health: HealthLevel,
    pub title: Text,
    pub cause: Option<Text>,
    pub actions: Vec<AllowedAction>,
    pub target: Target,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanChange {
    pub id: Uuid,
    pub badge: Status,
    pub provider: String,
    pub subject: Text,
    pub summary: Text,
    pub before: Option<Text>,
    pub after: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Refusal {
    pub id: Uuid,
    pub subject: Text,
    pub reason: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PlanConfirmation {
    #[serde(rename = "click", rename_all = "camelCase")]
    Click,
    #[serde(rename = "typed", rename_all = "camelCase")]
    Typed { phrase: String, prompt: Text },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredSource {
    pub path: String,
    pub commit: String,
    pub changed_at: i64,
    pub drift: Option<Status>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanGroup {
    pub id: Uuid,
    pub title: String,
    pub changes: Vec<PlanChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub title: Text,
    pub summary: Text,
    pub risk: Status,
    pub confirm_intent: ActionIntent,
    pub role: String,
    pub groups: Vec<PlanGroup>,
    pub refusals: Vec<Refusal>,
    pub confirmation: PlanConfirmation,
    pub rollback: Option<Text>,
    pub permanent: Option<Text>,
    pub config: Option<Text>,
    pub origin: Option<Text>,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Created {
    pub r#ref: Ref,
    pub target: Target,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanApplyOutput {
    pub plan_id: Uuid,
    pub result: Text,
    pub audit_id: Uuid,
    pub config: Option<Text>,
    pub created: Option<Created>,
}

pub type ActionValues = BTreeMap<String, FieldValue>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum LogLevel {
    #[serde(rename = "info")]
    Info,
    #[serde(rename = "warn")]
    Warn,
    #[serde(rename = "error")]
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogEntry {
    pub id: Uuid,
    pub at: i64,
    pub level: LogLevel,
    pub text: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogView {
    pub subject: Ref,
    pub title: Text,
    pub lines: Vec<LogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldProblem {
    pub field: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftStep {
    pub id: String,
    pub label: String,
    pub reachable: bool,
    pub providers: Vec<Ref>,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftMove {
    pub step: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    pub id: Uuid,
    pub title: Text,
    pub step: String,
    pub steps: Vec<DraftStep>,
    pub values: ActionValues,
    pub problems: Vec<FieldProblem>,
    pub next: Option<DraftMove>,
    pub back: Option<DraftMove>,
    pub preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Progress {
    pub percent: f64,
    pub label: Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Row {
    pub id: Uuid,
    pub name: Text,
    pub summary: Text,
    pub status: Option<Status>,
    pub badges: Vec<Status>,
    pub progress: Option<Progress>,
    pub link: Option<Target>,
    pub source: Option<DeclaredSource>,
    pub remediation: Option<RemediationView>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilityLine {
    pub id: String,
    pub label: String,
    pub status: Status,
    pub detail: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stage {
    pub id: Uuid,
    pub title: Text,
    pub status: Status,
    pub detail: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ChartUnit {
    #[serde(rename = "count")]
    Count,
    #[serde(rename = "percent")]
    Percent,
    #[serde(rename = "bytes")]
    Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChartSlice {
    pub id: String,
    pub label: Text,
    pub value: f64,
    pub tone: Tone,
    pub target: Option<Target>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeriesPoint {
    pub at: i64,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Series {
    pub id: String,
    pub label: Text,
    pub points: Vec<SeriesPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Block {
    #[serde(rename = "rows", rename_all = "camelCase")]
    Rows {
        id: String,
        title: String,
        rows: Vec<Row>,
        empty: Text,
        actions: Vec<AllowedAction>,
    },
    #[serde(rename = "facts", rename_all = "camelCase")]
    Facts {
        id: String,
        title: String,
        facts: Vec<Fact>,
        actions: Vec<AllowedAction>,
    },
    #[serde(rename = "capabilities", rename_all = "camelCase")]
    Capabilities {
        id: String,
        title: String,
        capabilities: Vec<CapabilityLine>,
    },
    #[serde(rename = "stages", rename_all = "camelCase")]
    Stages {
        id: String,
        title: String,
        stages: Vec<Stage>,
        actions: Vec<AllowedAction>,
    },
    #[serde(rename = "breakdown", rename_all = "camelCase")]
    Breakdown {
        id: String,
        title: String,
        unit: ChartUnit,
        total: f64,
        slices: Vec<ChartSlice>,
    },
    #[serde(rename = "series", rename_all = "camelCase")]
    Series {
        id: String,
        title: String,
        unit: ChartUnit,
        max: Option<f64>,
        series: Vec<Series>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeamPage {
    pub title: Text,
    pub subtitle: Option<Text>,
    pub health: HealthLevel,
    pub headline: Text,
    pub tiles: Vec<Tile>,
    pub attention: Vec<Attention>,
    pub blocks: Vec<Block>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScopeOption {
    pub id: Option<Uuid>,
    pub label: Text,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TopologyNode {
    pub id: Uuid,
    pub r#ref: Ref,
    pub kind_label: String,
    pub status: Status,
    pub summary: Text,
    pub children: Vec<Self>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TopologyView {
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub filters: Vec<ScopeOption>,
    pub roots: Vec<TopologyNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavItem {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub target: Target,
    pub children: Vec<Self>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavSection {
    pub id: String,
    pub label: String,
    pub items: Vec<NavItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavView {
    pub sections: Vec<NavSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavResult {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub target: Target,
    pub children: Vec<NavItem>,
    pub section: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavResults {
    pub results: Vec<NavResult>,
    pub empty: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum SeamKind {
    #[serde(rename = "placement")]
    Placement,
    #[serde(rename = "network")]
    Network,
    #[serde(rename = "routes")]
    Routes,
    #[serde(rename = "storage")]
    Storage,
    #[serde(rename = "account")]
    Account,
    #[serde(rename = "library")]
    Library,
    #[serde(rename = "settings")]
    Settings,
    #[serde(rename = "backup")]
    Backup,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceItem {
    pub id: Uuid,
    pub name: Text,
    pub summary: Text,
    pub status: Option<Status>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceCollection {
    pub id: Uuid,
    pub title: String,
    pub items: Vec<ServiceItem>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceSection {
    pub id: Uuid,
    pub seam: SeamKind,
    pub title: String,
    pub providers: Vec<Ref>,
    pub health: HealthLevel,
    pub facts: Vec<Fact>,
    pub collections: Vec<ServiceCollection>,
    pub remediation: Option<RemediationView>,
    pub actions: Vec<AllowedAction>,
    pub link: Option<ServiceSectionLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceSectionLink {
    pub label: String,
    pub target: Target,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceEvent {
    pub id: Uuid,
    pub at: i64,
    pub title: Text,
    pub actor: Ref,
    pub audit_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceView {
    pub service: Ref,
    pub subtitle: Text,
    pub source: Option<DeclaredSource>,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub sections: Vec<ServiceSection>,
    pub history: Vec<ServiceEvent>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceRow {
    pub service: Ref,
    pub summary: Text,
    pub health: HealthLevel,
    pub headline: Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceList {
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub services: Vec<ServiceRow>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageSystemRow {
    pub system: Ref,
    pub health: HealthLevel,
    pub usage: Progress,
    pub summary: Text,
    pub headline: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageFlowLink {
    pub id: Uuid,
    pub nodes: Vec<Text>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageOverview {
    pub title: Text,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: Text,
    pub tiles: Vec<Tile>,
    pub attention: Vec<Attention>,
    pub systems: Vec<StorageSystemRow>,
    pub usage: Vec<ChartSlice>,
    pub history: Vec<Series>,
    pub flows: Vec<StorageFlowLink>,
    pub flow_note: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DiskUseKind {
    #[serde(rename = "pool")]
    Pool,
    #[serde(rename = "share")]
    Share,
    #[serde(rename = "mount")]
    Mount,
    #[serde(rename = "guest")]
    Guest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskUse {
    pub id: Uuid,
    pub kind: DiskUseKind,
    pub name: Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskView {
    pub id: Uuid,
    pub system: Ref,
    pub device: String,
    pub model: String,
    pub size: String,
    pub media_label: String,
    pub health: HealthLevel,
    pub headline: Text,
    pub facts: Vec<Fact>,
    pub smart: Vec<Fact>,
    pub uses: Vec<DiskUse>,
    pub actions: Vec<AllowedAction>,
    pub remediation: Option<RemediationView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskGroup {
    pub system: Ref,
    pub disks: Vec<DiskView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskList {
    pub title: Text,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub groups: Vec<DiskGroup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum MountProtocol {
    #[serde(rename = "nfs4")]
    Nfs4,
    #[serde(rename = "smb3")]
    Smb3,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProtocolView {
    pub kind: MountProtocol,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountSource {
    pub id: Uuid,
    pub rank: i64,
    pub server: Ref,
    pub address: String,
    pub path: String,
    pub status: Status,
    pub latency_ms: Option<f64>,
    pub replication: Option<Text>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountContext {
    pub id: Uuid,
    pub kind_label: String,
    pub consumer: Ref,
    pub effective: Text,
    pub live: bool,
    pub detail: Text,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountEvent {
    pub id: Uuid,
    pub at: i64,
    pub status: Status,
    pub title: Text,
    pub reason: Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountSummary {
    pub id: Uuid,
    pub share: Ref,
    pub host: Ref,
    pub target: String,
    pub protocol: ProtocolView,
    pub status: Status,
    pub overall: HealthLevel,
    pub headline: Text,
    pub sources: Vec<MountSource>,
    pub contexts: Vec<MountContext>,
    pub last_event: Option<MountEvent>,
    pub remediation: Option<RemediationView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountList {
    pub title: Text,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub mounts: Vec<MountSummary>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceSuggestion {
    pub id: Uuid,
    pub server: Ref,
    pub address: String,
    pub path: String,
    pub reason: Text,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountDetail {
    pub id: Uuid,
    pub share: Ref,
    pub host: Ref,
    pub target: String,
    pub protocol: ProtocolView,
    pub status: Status,
    pub overall: HealthLevel,
    pub headline: Text,
    pub sources: Vec<MountSource>,
    pub contexts: Vec<MountContext>,
    pub last_event: Option<MountEvent>,
    pub remediation: Option<RemediationView>,
    pub rank_note: Text,
    pub rank: AllowedAction,
    pub facts: Vec<Fact>,
    pub events: Vec<MountEvent>,
    pub suggestions: Vec<SourceSuggestion>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceProbe {
    pub source_id: Uuid,
    pub status: Status,
    pub latency_ms: Option<f64>,
    pub detail: Text,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ReplicationEngine {
    #[default]
    #[serde(rename = "syncthing")]
    Syncthing,
    #[serde(rename = "zfs_send")]
    ZfsSend,
    #[serde(rename = "rsync")]
    Rsync,
    #[serde(rename = "pbs_sync")]
    PbsSync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum EndpointRole {
    #[serde(rename = "active")]
    Active,
    #[serde(rename = "standby")]
    Standby,
    #[serde(rename = "replica")]
    Replica,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ReplicationDirection {
    #[default]
    #[serde(rename = "two_way")]
    TwoWay,
    #[serde(rename = "one_way")]
    OneWay,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DeletePolicy {
    #[default]
    #[serde(rename = "keep_on_target")]
    KeepOnTarget,
    #[serde(rename = "mirror")]
    Mirror,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationEndpoint {
    pub id: Uuid,
    pub system: Ref,
    pub role_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderLocationView {
    pub system: Ref,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationFolderView {
    pub id: Uuid,
    pub label: String,
    pub locations: Vec<FolderLocationView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConflictVersion {
    pub system: Ref,
    pub summary: Text,
    pub modified_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationConflict {
    pub id: Uuid,
    pub path: String,
    pub versions: Vec<ConflictVersion>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationPair {
    pub id: Uuid,
    pub name: String,
    pub title: Text,
    pub kind_label: String,
    pub endpoints: Vec<ReplicationEndpoint>,
    pub folders: Vec<ReplicationFolderView>,
    pub ignores: Vec<String>,
    pub status: Status,
    pub health: HealthLevel,
    pub headline: Text,
    pub facts: Vec<Fact>,
    pub remediation: Option<RemediationView>,
    pub conflicts: Vec<ReplicationConflict>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationList {
    pub title: Text,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub pairs: Vec<ReplicationPair>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PathRoot {
    pub id: Uuid,
    pub system: Ref,
    pub path: String,
    pub label: String,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderLocationSpec {
    pub system_id: Uuid,
    pub root_id: Uuid,
    pub subpath: String,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationFolderSpec {
    pub id: Option<Uuid>,
    pub label: String,
    pub locations: Vec<FolderLocationSpec>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationEndpointSpec {
    pub id: Option<Uuid>,
    pub system_id: Uuid,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationSpec {
    pub id: Option<Uuid>,
    pub name: String,
    pub engine: ReplicationEngine,
    pub direction: ReplicationDirection,
    pub source_system_id: Option<Uuid>,
    pub endpoints: Vec<ReplicationEndpointSpec>,
    pub folders: Vec<ReplicationFolderSpec>,
    pub ignores: Vec<String>,
    pub deletes: DeletePolicy,
    pub settings: BTreeMap<String, FieldValue>,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EngineCapability {
    pub engine: ReplicationEngine,
    pub label: String,
    pub features: Vec<EngineFeature>,
    pub settings: Vec<FormField>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum EngineFeature {
    #[serde(rename = "two_way")]
    TwoWay,
    #[serde(rename = "multi_endpoint")]
    MultiEndpoint,
    #[serde(rename = "ignores")]
    Ignores,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeletePolicyOption {
    pub value: DeletePolicy,
    pub label: Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationEditor {
    pub title: Text,
    pub spec: ReplicationSpec,
    pub engines: Vec<EngineCapability>,
    pub systems: Vec<Ref>,
    pub roots: Vec<PathRoot>,
    pub delete_policies: Vec<DeletePolicyOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RealizationContext {
    #[serde(rename = "internal_dns")]
    InternalDns,
    #[serde(rename = "public_dns")]
    PublicDns,
    #[serde(rename = "tailnet_dns")]
    TailnetDns,
    #[serde(rename = "proxy")]
    Proxy,
    #[serde(rename = "router")]
    Router,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Realization {
    pub id: Uuid,
    pub context: RealizationContext,
    pub provider: Option<Ref>,
    pub status: Status,
    pub detail: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteRow {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub register: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<i64>,
    pub id: Uuid,
    pub kind_label: String,
    pub realizations: Vec<Realization>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteInput {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub register: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<i64>,
    pub id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextColumn {
    pub context: RealizationContext,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteKindOption {
    pub kind: String,
    pub label: String,
    pub defaults: RouteInput,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntityRoutes {
    pub entity: Ref,
    pub kind_label: String,
    pub parent: Option<Ref>,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub contexts: Vec<ContextColumn>,
    pub routes: Vec<RouteRow>,
    pub route_kinds: Vec<RouteKindOption>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderHealth {
    pub id: Uuid,
    pub provider: Ref,
    pub role: String,
    pub host: Ref,
    pub health: HealthLevel,
    pub detail: Text,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteIndexRow {
    pub entity: Ref,
    pub kind_label: String,
    pub parent: Option<Ref>,
    pub health: HealthLevel,
    pub headline: Text,
    pub primary: String,
    pub routes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteIndex {
    pub health: HealthLevel,
    pub headline: Text,
    pub tiles: Vec<Tile>,
    pub attention: Vec<Attention>,
    pub providers: Vec<ProviderHealth>,
    pub entities: Vec<RouteIndexRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum InterfaceKind {
    #[serde(rename = "ethernet")]
    Ethernet,
    #[serde(rename = "bridge")]
    Bridge,
    #[serde(rename = "vlan")]
    Vlan,
    #[serde(rename = "bond")]
    Bond,
    #[serde(rename = "wireguard")]
    Wireguard,
    #[serde(rename = "tailscale")]
    Tailscale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InterfaceAddress {
    pub id: Uuid,
    pub cidr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InterfaceMember {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InterfaceView {
    pub id: Uuid,
    pub name: String,
    pub kind: InterfaceKind,
    pub kind_label: String,
    pub status: Status,
    pub health: HealthLevel,
    pub summary: Text,
    pub mac: Option<String>,
    pub addresses: Vec<InterfaceAddress>,
    pub members: Vec<InterfaceMember>,
    pub carries: Vec<String>,
    pub actions: Vec<AllowedAction>,
    pub remediation: Option<RemediationView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InterfaceList {
    pub system: Ref,
    pub systems: Vec<Ref>,
    pub manager: String,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub interfaces: Vec<InterfaceView>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RouterProduct {
    #[serde(rename = "opnsense")]
    Opnsense,
    #[serde(rename = "openwrt")]
    Openwrt,
    #[serde(rename = "mikrotik")]
    Mikrotik,
    #[serde(rename = "unifi")]
    Unifi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterCapability {
    pub id: Uuid,
    pub label: String,
    pub supported: bool,
    pub detail: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterRef {
    pub id: Uuid,
    pub kind: RefKind,
    pub name: String,
    pub product: RouterProduct,
    pub product_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterItem {
    pub id: Uuid,
    pub name: Text,
    pub summary: Text,
    pub health: Option<HealthLevel>,
    pub owner: Option<Ref>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterSection {
    pub id: Uuid,
    pub title: String,
    pub note: Option<Text>,
    pub items: Vec<RouterItem>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouterView {
    pub router: RouterRef,
    pub host: Ref,
    pub routers: Vec<RouterRef>,
    pub health: HealthLevel,
    pub headline: Text,
    pub tiles: Vec<Tile>,
    pub attention: Vec<Attention>,
    pub capabilities: Vec<RouterCapability>,
    pub sections: Vec<RouterSection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DnsContext {
    #[serde(rename = "internal")]
    Internal,
    #[serde(rename = "public")]
    Public,
    #[serde(rename = "tailnet")]
    Tailnet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DnsRecordType {
    #[serde(rename = "A")]
    A,
    #[serde(rename = "AAAA")]
    AAAA,
    #[serde(rename = "CNAME")]
    CNAME,
    #[serde(rename = "TXT")]
    TXT,
    #[serde(rename = "MX")]
    MX,
    #[serde(rename = "SRV")]
    SRV,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DnsRecord {
    pub id: Uuid,
    pub name: String,
    pub r#type: DnsRecordType,
    pub value: String,
    pub provider: Ref,
    pub context: DnsContext,
    pub context_label: String,
    pub owner: Option<Ref>,
    pub drift: Option<Text>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DnsListItem {
    pub id: Uuid,
    pub name: Text,
    pub summary: Text,
    pub enabled: bool,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DnsView {
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub providers: Vec<ProviderHealth>,
    pub records: Vec<DnsRecord>,
    pub record_note: Text,
    pub blocklists: Vec<DnsListItem>,
    pub upstreams: Vec<DnsListItem>,
    pub actions: Vec<AllowedAction>,
    pub blocklist_actions: Vec<AllowedAction>,
    pub upstream_actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolutionAnswer {
    pub id: Uuid,
    pub context: DnsContext,
    pub context_label: String,
    pub resolver: Text,
    pub values: Vec<String>,
    pub status: Status,
    pub note: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resolution {
    pub name: String,
    pub owner: Option<Ref>,
    pub answers: Vec<ResolutionAnswer>,
    pub remediation: Option<RemediationView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationOption {
    pub id: Uuid,
    pub label: String,
    pub from: Ref,
    pub from_product: String,
    pub to: Vec<MigrationOptionTo>,
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationOptionTo {
    pub provider: Ref,
    pub product: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationItem {
    pub id: Uuid,
    pub kind_label: String,
    pub name: Text,
    pub source: Text,
    pub target: Option<Text>,
    pub status: Status,
    pub note: Option<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationStage {
    pub id: Uuid,
    pub title: String,
    pub status: Status,
    pub current: bool,
    pub detail: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationSummary {
    pub id: Uuid,
    pub title: Text,
    pub headline: Text,
    pub health: HealthLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationOptions {
    pub options: Vec<MigrationOption>,
    pub active: Vec<MigrationSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MigrationView {
    pub id: Uuid,
    pub title: Text,
    pub from: Ref,
    pub to: Ref,
    pub health: HealthLevel,
    pub headline: Text,
    pub attention: Vec<Attention>,
    pub counts: Text,
    pub items: Vec<MigrationItem>,
    pub stages: Vec<MigrationStage>,
    pub rollback: Text,
    pub actions: Vec<AllowedAction>,
}
