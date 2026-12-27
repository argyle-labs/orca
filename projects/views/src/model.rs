use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    System,
    Service,
    Person,
    Share,
    Mount,
    Replication,
    Workload,
    App,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ref {
    pub id: Uuid,
    pub kind: RefKind,
    pub name: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
#[schemars(
    description = "A stable key for an item on a page, built from the ids and names its source gives. Never derived from a position."
)]
pub struct ItemKey(String);

impl ItemKey {
    #[must_use]
    pub fn of(parts: &[&str]) -> Self {
        Self(parts.join(":"))
    }

    #[must_use]
    pub fn entity(id: Uuid) -> Self {
        Self(id.to_string())
    }

    #[must_use]
    pub fn under(&self, part: &str) -> Self {
        Self(format!("{}:{part}", self.0))
    }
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

pub type RichText = Vec<Segment>;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HealthLevel {
    Ok,
    Unknown,
    Warn,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Neutral,
    Success,
    Warning,
    Error,
    Info,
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
    pub key: ItemKey,
    pub label: String,
    pub value: RichText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DestinationKind {
    Home,
    Apps,
    Media,
    Downloads,
    Topology,
    Systems,
    Services,
    Service,
    Workloads,
    Workload,
    Storage,
    Disks,
    Mounts,
    Mount,
    Replication,
    Routes,
    Entity,
    Backups,
    Users,
    Secrets,
    Plugins,
    Plugin,
    Notifications,
    Actions,
    Releases,
    Rollouts,
    Changes,
    Logs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkTarget {
    pub kind: DestinationKind,
    pub id: Option<Uuid>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tile {
    pub key: ItemKey,
    pub label: String,
    pub value: RichText,
    pub health: HealthLevel,
    pub target: Option<LinkTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionIntent {
    Primary,
    Secondary,
    Destructive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepView {
    pub title: String,
    pub detail: String,
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionOpens {
    Plan {
        offer: Uuid,
    },
    Steps {
        reason: String,
        steps: Vec<StepView>,
    },
    Link {
        target: LinkTarget,
    },
    Reveal {
        account: Uuid,
    },
    OpenUrl {
        url: String,
    },
    Copy {
        value: String,
    },
    Setting {
        name: String,
        current: String,
        window: Option<String>,
        choices: Vec<SettingChoice>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingChoice {
    pub value: String,
    pub label: String,
}

impl SettingChoice {
    #[must_use]
    pub fn new(value: &str, label: &str) -> Self {
        Self {
            value: value.to_owned(),
            label: label.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AllowedAction {
    pub key: ItemKey,
    pub label: RichText,
    pub aria_label: RichText,
    pub intent: ActionIntent,
    pub available: bool,
    pub reason: Option<RichText>,
    pub opens: ActionOpens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemediationView {
    pub key: ItemKey,
    pub health: HealthLevel,
    pub title: RichText,
    pub cause: RichText,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attention {
    #[serde(flatten)]
    pub remedy: RemediationView,
    pub target: LinkTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanChange {
    pub badge: Status,
    pub subject: RichText,
    pub summary: RichText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefusalView {
    pub subject: RichText,
    pub reason: RichText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanConfirmation {
    Click,
    Typed { phrase: String, prompt: RichText },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanGroup {
    pub key: ItemKey,
    pub title: String,
    pub changes: Vec<PlanChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanView {
    pub id: Uuid,
    pub title: RichText,
    pub summary: RichText,
    pub risk: Status,
    pub confirm_intent: ActionIntent,
    pub groups: Vec<PlanGroup>,
    pub refusals: Vec<RefusalView>,
    pub confirmation: PlanConfirmation,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogEntry {
    pub at: i64,
    pub level: Option<LogLevel>,
    pub text: RichText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogView {
    pub subject: Ref,
    pub title: RichText,
    pub lines: Vec<LogEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Progress {
    pub percent: f64,
    pub label: RichText,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Row {
    pub key: ItemKey,
    pub name: RichText,
    pub summary: RichText,
    pub status: Option<Status>,
    pub badges: Vec<Status>,
    pub progress: Option<Progress>,
    pub link: Option<LinkTarget>,
    pub remediation: Option<RemediationView>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageView {
    pub title: RichText,
    pub detail: RichText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChartUnit {
    Count,
    Percent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChartSlice {
    pub key: ItemKey,
    pub label: RichText,
    pub value: f64,
    pub tone: Tone,
    pub target: Option<LinkTarget>,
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
    pub key: ItemKey,
    pub label: RichText,
    pub points: Vec<SeriesPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Rows {
        key: ItemKey,
        title: String,
        rows: Vec<Row>,
        total: usize,
        empty: RichText,
    },
    Facts {
        key: ItemKey,
        title: String,
        facts: Vec<Fact>,
    },
    Stages {
        key: ItemKey,
        title: String,
        stages: Vec<StageView>,
        actions: Vec<AllowedAction>,
    },
    Breakdown {
        key: ItemKey,
        title: String,
        unit: ChartUnit,
        total: f64,
        slices: Vec<ChartSlice>,
    },
    Series {
        key: ItemKey,
        title: String,
        unit: ChartUnit,
        series: Vec<Series>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeamPage {
    pub title: RichText,
    pub subtitle: Option<RichText>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub tiles: Vec<Tile>,
    pub attention: Vec<Attention>,
    pub blocks: Vec<Block>,
    pub actions: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScopeOption {
    pub id: Option<Uuid>,
    pub label: RichText,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TopologyNode {
    pub key: ItemKey,
    pub subject: Option<Ref>,
    pub name: String,
    pub kind_label: String,
    pub status: Status,
    pub summary: RichText,
    pub children: Vec<Self>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TopologyView {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub filters: Vec<ScopeOption>,
    pub roots: Vec<TopologyNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavItem {
    pub key: ItemKey,
    pub label: String,
    pub icon: String,
    pub target: LinkTarget,
    pub children: Vec<Self>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavSection {
    pub key: ItemKey,
    pub label: String,
    pub items: Vec<NavItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavView {
    pub sections: Vec<NavSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NavResult {
    #[serde(flatten)]
    pub item: NavItem,
    pub section: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavResults {
    pub results: Vec<NavResult>,
    pub empty: RichText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SeamKind {
    Placement,
    Routes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceSection {
    pub key: ItemKey,
    pub seam: SeamKind,
    pub title: String,
    pub health: HealthLevel,
    pub facts: Vec<Fact>,
    pub link: Option<LinkTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceView {
    pub service: Ref,
    pub subtitle: RichText,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub sections: Vec<ServiceSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceRow {
    pub service: Ref,
    pub summary: RichText,
    pub health: HealthLevel,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceList {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub breakdown: Vec<Block>,
    pub services: Vec<ServiceRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageSystemRow {
    pub system: Ref,
    pub health: HealthLevel,
    pub usage: Option<Progress>,
    pub mounts: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageOverview {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub tiles: Vec<Tile>,
    pub attention: Vec<Attention>,
    pub systems: Vec<StorageSystemRow>,
    pub history: Vec<Series>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskView {
    pub key: ItemKey,
    pub mounted_at: String,
    pub health: HealthLevel,
    pub usage: Progress,
    pub smart: Status,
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
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub groups: Vec<DiskGroup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MountProtocol {
    Nfs,
    Smb,
}

impl MountProtocol {
    const ALL: [Self; 2] = [Self::Nfs, Self::Smb];

    const fn fstypes(self) -> &'static [&'static str] {
        match self {
            Self::Nfs => &["nfs", "nfs4"],
            Self::Smb => &["cifs", "smb", "smb3"],
        }
    }

    #[must_use]
    pub fn of_fstype(fstype: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.fstypes().contains(&fstype))
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Nfs => "NFS",
            Self::Smb => "SMB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountSource {
    pub key: ItemKey,
    pub rank: usize,
    pub server: Option<Ref>,
    pub kind_label: String,
    pub path: String,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountSummary {
    pub mount: Ref,
    pub share: Ref,
    pub host: Option<Ref>,
    pub target: String,
    pub protocol: Option<MountProtocol>,
    pub status: Status,
    pub health: HealthLevel,
    pub sources: Vec<MountSource>,
    pub remediation: Option<RemediationView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub mounts: Vec<MountSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MountDetail {
    #[serde(flatten)]
    pub summary: MountSummary,
    pub rank_note: RichText,
    pub facts: Vec<Fact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderLocationView {
    pub system: Option<Ref>,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationPair {
    pub pair: Ref,
    pub engine: String,
    pub folder: String,
    pub locations: Vec<FolderLocationView>,
    pub status: Status,
    pub health: HealthLevel,
    pub remediation: Option<RemediationView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplicationList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub pairs: Vec<ReplicationPair>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RealizationContext {
    InternalDns,
    PublicDns,
    TailnetDns,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Realization {
    pub context: RealizationContext,
    pub provider: Option<String>,
    pub status: Status,
    pub detail: RichText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteRow {
    pub key: ItemKey,
    pub kind: utils::route::RouteKind,
    pub kind_label: String,
    pub scheme: Option<String>,
    pub value: String,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub enabled: bool,
    pub realizations: Vec<Realization>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextColumn {
    pub context: RealizationContext,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteSummary {
    pub entity: Ref,
    pub parent: Option<Ref>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub primary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntityRoutes {
    #[serde(flatten)]
    pub summary: RouteSummary,
    pub attention: Vec<Attention>,
    pub contexts: Vec<ContextColumn>,
    pub routes: Vec<RouteRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderHealth {
    pub key: ItemKey,
    pub name: String,
    pub realizes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteIndex {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub breakdown: Vec<Block>,
    pub providers: Vec<ProviderHealth>,
    pub entities: Vec<RouteSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QuickIcon {
    Attention,
    System,
    App,
    Mesh,
    Plugin,
    Update,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickItem {
    pub key: ItemKey,
    pub label: String,
    pub subtitle: String,
    pub icon: QuickIcon,
    pub status: HealthLevel,
    pub badge: Option<u32>,
    pub offers: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickSection {
    pub key: ItemKey,
    pub title: String,
    pub items: Vec<QuickItem>,
    pub offers: Vec<AllowedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickView {
    pub attention_count: u32,
    pub highest: HealthLevel,
    pub sections: Vec<QuickSection>,
    pub refreshed_at: Option<i64>,
}
