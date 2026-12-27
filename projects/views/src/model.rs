use uuid::Uuid;

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct Ref {
    pub id: Uuid,
    pub kind: RefKind,
    pub name: String,
}

#[derive::orca_struct(
    eq,
    hash,
    verbatim,
    description = "A stable key for an item on a page, built from the ids and names its source gives. Never derived from a position."
)]
#[derive(PartialOrd, Ord)]
#[orca(transparent)]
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

#[derive::orca_struct(eq, verbatim)]
#[orca(untagged)]
pub enum Segment {
    Text(SegmentText),
    Ref(SegmentRef),
    Addr(SegmentAddr),
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct SegmentText {
    pub text: String,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct SegmentRef {
    pub r#ref: Ref,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct SegmentAddr {
    pub addr: String,
}

pub type RichText = Vec<Segment>;

#[derive::orca_struct(copy, eq)]
#[derive(PartialOrd, Ord)]
#[orca(rename_all = "snake_case")]
pub enum HealthLevel {
    Ok,
    Unknown,
    Warn,
    Critical,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum Tone {
    Neutral,
    Success,
    Warning,
    Error,
    Info,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct Status {
    pub label: String,
    pub tone: Tone,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct Fact {
    pub key: ItemKey,
    pub label: String,
    pub value: RichText,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct LinkTarget {
    pub kind: DestinationKind,
    pub id: Option<Uuid>,
    pub name: Option<String>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct Tile {
    pub key: ItemKey,
    pub label: String,
    pub value: RichText,
    pub health: HealthLevel,
    pub target: Option<LinkTarget>,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum ActionIntent {
    Primary,
    Secondary,
    Destructive,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct StepView {
    pub title: String,
    pub detail: String,
    pub command: Option<String>,
}

#[derive::orca_struct(eq)]
#[orca(tag = "kind", rename_all = "snake_case", deny_unknown)]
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
        pending: Option<SettingPending>,
    },
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct SettingPending {
    pub value: String,
    pub label: RichText,
    pub url: String,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct AllowedAction {
    pub key: ItemKey,
    pub label: RichText,
    pub aria_label: RichText,
    pub intent: ActionIntent,
    pub available: bool,
    pub reason: Option<RichText>,
    pub opens: ActionOpens,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct RemediationView {
    pub key: ItemKey,
    pub health: HealthLevel,
    pub title: RichText,
    pub cause: RichText,
    pub actions: Vec<AllowedAction>,
}

#[derive::orca_struct(eq)]
pub struct Attention {
    #[orca(flatten)]
    pub remedy: RemediationView,
    pub target: LinkTarget,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct PlanChange {
    pub badge: Status,
    pub subject: RichText,
    pub summary: RichText,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct RefusalView {
    pub subject: RichText,
    pub reason: RichText,
}

#[derive::orca_struct(eq)]
#[orca(tag = "kind", rename_all = "snake_case", deny_unknown)]
pub enum PlanConfirmation {
    Click,
    Typed { phrase: String, prompt: RichText },
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct PlanGroup {
    pub key: ItemKey,
    pub title: String,
    pub changes: Vec<PlanChange>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct LogEntry {
    pub at: i64,
    pub level: Option<LogLevel>,
    pub text: RichText,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct LogView {
    pub subject: Ref,
    pub title: RichText,
    pub lines: Vec<LogEntry>,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct Progress {
    pub percent: f64,
    pub label: RichText,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct StageView {
    pub title: RichText,
    pub detail: RichText,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum ChartUnit {
    Count,
    Percent,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct ChartSlice {
    pub key: ItemKey,
    pub label: RichText,
    pub value: f64,
    pub tone: Tone,
    pub target: Option<LinkTarget>,
}

#[derive::orca_struct(copy)]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct SeriesPoint {
    pub at: i64,
    pub value: f64,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct Series {
    pub key: ItemKey,
    pub label: RichText,
    pub points: Vec<SeriesPoint>,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(tag = "kind", rename_all = "snake_case", deny_unknown)]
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

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ScopeOption {
    pub id: Option<Uuid>,
    pub label: RichText,
    pub current: bool,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct TopologyNode {
    pub key: ItemKey,
    pub subject: Option<Ref>,
    pub name: String,
    pub kind_label: String,
    pub status: Status,
    pub summary: RichText,
    pub children: Vec<Self>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct TopologyView {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub filters: Vec<ScopeOption>,
    pub roots: Vec<TopologyNode>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct NavItem {
    pub key: ItemKey,
    pub label: String,
    pub icon: String,
    pub target: LinkTarget,
    pub children: Vec<Self>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct NavSection {
    pub key: ItemKey,
    pub label: String,
    pub items: Vec<NavItem>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct NavView {
    pub sections: Vec<NavSection>,
}

#[derive::orca_struct(eq)]
pub struct NavResult {
    #[orca(flatten)]
    pub item: NavItem,
    pub section: String,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct NavResults {
    pub results: Vec<NavResult>,
    pub empty: RichText,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum SeamKind {
    Placement,
    Routes,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ServiceSection {
    pub key: ItemKey,
    pub seam: SeamKind,
    pub title: String,
    pub health: HealthLevel,
    pub facts: Vec<Fact>,
    pub link: Option<LinkTarget>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ServiceView {
    pub service: Ref,
    pub subtitle: RichText,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub sections: Vec<ServiceSection>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ServiceRow {
    pub service: Ref,
    pub summary: RichText,
    pub health: HealthLevel,
    pub status: Status,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct ServiceList {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub breakdown: Vec<Block>,
    pub services: Vec<ServiceRow>,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct StorageSystemRow {
    pub system: Ref,
    pub health: HealthLevel,
    pub usage: Option<Progress>,
    pub mounts: usize,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct DiskView {
    pub key: ItemKey,
    pub mounted_at: String,
    pub health: HealthLevel,
    pub usage: Progress,
    pub smart: Status,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct DiskGroup {
    pub system: Ref,
    pub disks: Vec<DiskView>,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct DiskList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub groups: Vec<DiskGroup>,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct MountSource {
    pub key: ItemKey,
    pub rank: usize,
    pub server: Option<Ref>,
    pub kind_label: String,
    pub path: String,
    pub status: Status,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct MountList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub mounts: Vec<MountSummary>,
}

#[derive::orca_struct(eq)]
pub struct MountDetail {
    #[orca(flatten)]
    pub summary: MountSummary,
    pub rank_note: RichText,
    pub facts: Vec<Fact>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct FolderLocationView {
    pub system: Option<Ref>,
    pub name: String,
    pub path: String,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ReplicationPair {
    pub pair: Ref,
    pub engine: String,
    pub folder: String,
    pub locations: Vec<FolderLocationView>,
    pub status: Status,
    pub health: HealthLevel,
    pub remediation: Option<RemediationView>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ReplicationList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub pairs: Vec<ReplicationPair>,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum RealizationContext {
    InternalDns,
    PublicDns,
    TailnetDns,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct Realization {
    pub context: RealizationContext,
    pub provider: Option<String>,
    pub status: Status,
    pub detail: RichText,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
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

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ContextColumn {
    pub context: RealizationContext,
    pub label: String,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct RouteSummary {
    pub entity: Ref,
    pub parent: Option<Ref>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub primary: Option<String>,
}

#[derive::orca_struct(eq)]
pub struct EntityRoutes {
    #[orca(flatten)]
    pub summary: RouteSummary,
    pub attention: Vec<Attention>,
    pub contexts: Vec<ContextColumn>,
    pub routes: Vec<RouteRow>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct ProviderHealth {
    pub key: ItemKey,
    pub name: String,
    pub realizes: Vec<String>,
}

#[derive::orca_struct]
#[derive(PartialEq)]
#[orca(deny_unknown)]
pub struct RouteIndex {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub breakdown: Vec<Block>,
    pub providers: Vec<ProviderHealth>,
    pub entities: Vec<RouteSummary>,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum QuickIcon {
    Attention,
    System,
    App,
    Mesh,
    Plugin,
    Update,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct QuickItem {
    pub key: ItemKey,
    pub label: String,
    pub subtitle: String,
    pub icon: QuickIcon,
    pub status: HealthLevel,
    pub badge: Option<u32>,
    pub offers: Vec<AllowedAction>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct QuickSection {
    pub key: ItemKey,
    pub title: String,
    pub items: Vec<QuickItem>,
    pub offers: Vec<AllowedAction>,
}

#[derive::orca_struct(eq)]
#[orca(deny_unknown)]
pub struct QuickView {
    pub attention_count: u32,
    pub highest: HealthLevel,
    pub sections: Vec<QuickSection>,
    pub refreshed_at: Option<i64>,
}
