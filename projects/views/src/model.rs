use uuid::Uuid;

#[orca::object(copy, eq, rename_all = "snake_case")]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct Ref {
    pub id: Uuid,
    pub kind: RefKind,
    pub name: String,
}

#[orca::object(
    eq,
    hash,
    verbatim,
    ord,
    description = "A stable key for an item on a page, built from the ids and names its source gives. Never derived from a position."
)]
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

#[orca::object(eq, verbatim)]
#[orca(untagged)]
pub enum Segment {
    Text(SegmentText),
    Ref(SegmentRef),
    Addr(SegmentAddr),
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct SegmentText {
    pub text: String,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct SegmentRef {
    pub r#ref: Ref,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct SegmentAddr {
    pub addr: String,
}

pub type RichText = Vec<Segment>;

#[orca::object(copy, eq, ord, rename_all = "snake_case")]
pub enum HealthLevel {
    Ok,
    Unknown,
    Warn,
    Critical,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum Tone {
    Neutral,
    Success,
    Warning,
    Error,
    Info,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct Status {
    pub label: String,
    pub tone: Tone,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct Fact {
    pub key: ItemKey,
    pub label: String,
    pub value: RichText,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct LinkTarget {
    pub kind: DestinationKind,
    pub id: Option<Uuid>,
    pub name: Option<String>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct Tile {
    pub key: ItemKey,
    pub label: String,
    pub value: RichText,
    pub health: HealthLevel,
    pub target: Option<LinkTarget>,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum ActionIntent {
    Primary,
    Secondary,
    Destructive,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct StepView {
    pub title: String,
    pub detail: String,
    pub command: Option<String>,
}

#[orca::object(eq, rename_all = "snake_case")]
#[orca(tag = "kind", deny_unknown)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct SettingPending {
    pub value: String,
    pub label: RichText,
    pub url: String,
}

#[orca::object(eq)]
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

#[orca::object(eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct RemediationView {
    pub key: ItemKey,
    pub health: HealthLevel,
    pub title: RichText,
    pub cause: RichText,
    pub actions: Vec<AllowedAction>,
}

#[orca::object(eq)]
pub struct Attention {
    #[orca(flatten)]
    pub remedy: RemediationView,
    pub target: LinkTarget,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct PlanChange {
    pub badge: Status,
    pub subject: RichText,
    pub summary: RichText,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct RefusalView {
    pub subject: RichText,
    pub reason: RichText,
}

#[orca::object(eq, rename_all = "snake_case")]
#[orca(tag = "kind", deny_unknown)]
pub enum PlanConfirmation {
    Click,
    Typed { phrase: String, prompt: RichText },
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct PlanGroup {
    pub key: ItemKey,
    pub title: String,
    pub changes: Vec<PlanChange>,
}

#[orca::object(eq)]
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

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct Progress {
    pub percent: f64,
    pub label: RichText,
}

#[orca::object(partial_eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct StageView {
    pub title: RichText,
    pub detail: RichText,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum ChartUnit {
    Count,
    Percent,
}

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct ChartSlice {
    pub key: ItemKey,
    pub label: RichText,
    pub value: f64,
    pub tone: Tone,
    pub target: Option<LinkTarget>,
}

#[orca::object(copy, partial_eq)]
#[orca(deny_unknown)]
pub struct SeriesPoint {
    pub at: i64,
    pub value: f64,
}

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct Series {
    pub key: ItemKey,
    pub label: RichText,
    pub points: Vec<SeriesPoint>,
}

#[orca::object(partial_eq, rename_all = "snake_case")]
#[orca(tag = "kind", deny_unknown)]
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

#[orca::object(partial_eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct ScopeOption {
    pub id: Option<Uuid>,
    pub label: RichText,
    pub current: bool,
}

#[orca::object(eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct TopologyView {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub filters: Vec<ScopeOption>,
    pub roots: Vec<TopologyNode>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct NavItem {
    pub key: ItemKey,
    pub label: String,
    pub icon: String,
    pub target: LinkTarget,
    pub children: Vec<Self>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct NavSection {
    pub key: ItemKey,
    pub label: String,
    pub items: Vec<NavItem>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct NavView {
    pub sections: Vec<NavSection>,
}

#[orca::object(eq)]
pub struct NavResult {
    #[orca(flatten)]
    pub item: NavItem,
    pub section: String,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct NavResults {
    pub results: Vec<NavResult>,
    pub empty: RichText,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum SeamKind {
    Placement,
    Routes,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct ServiceSection {
    pub key: ItemKey,
    pub seam: SeamKind,
    pub title: String,
    pub health: HealthLevel,
    pub facts: Vec<Fact>,
    pub link: Option<LinkTarget>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct ServiceView {
    pub service: Ref,
    pub subtitle: RichText,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub sections: Vec<ServiceSection>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct ServiceRow {
    pub service: Ref,
    pub summary: RichText,
    pub health: HealthLevel,
    pub status: Status,
}

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct ServiceList {
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub breakdown: Vec<Block>,
    pub services: Vec<ServiceRow>,
}

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct StorageSystemRow {
    pub system: Ref,
    pub health: HealthLevel,
    pub usage: Option<Progress>,
    pub mounts: usize,
}

#[orca::object(partial_eq)]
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

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct DiskView {
    pub key: ItemKey,
    pub mounted_at: String,
    pub health: HealthLevel,
    pub usage: Progress,
    pub smart: Status,
}

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct DiskGroup {
    pub system: Ref,
    pub disks: Vec<DiskView>,
}

#[orca::object(partial_eq)]
#[orca(deny_unknown)]
pub struct DiskList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub groups: Vec<DiskGroup>,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct MountSource {
    pub key: ItemKey,
    pub rank: usize,
    pub server: Option<Ref>,
    pub kind_label: String,
    pub path: String,
    pub status: Status,
}

#[orca::object(eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct MountList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub mounts: Vec<MountSummary>,
}

#[orca::object(eq)]
pub struct MountDetail {
    #[orca(flatten)]
    pub summary: MountSummary,
    pub rank_note: RichText,
    pub facts: Vec<Fact>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct FolderLocationView {
    pub system: Option<Ref>,
    pub name: String,
    pub path: String,
}

#[orca::object(eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct ReplicationList {
    pub title: RichText,
    pub scopes: Vec<ScopeOption>,
    pub health: HealthLevel,
    pub headline: RichText,
    pub attention: Vec<Attention>,
    pub pairs: Vec<ReplicationPair>,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum QuickIcon {
    Attention,
    System,
    App,
    Mesh,
    Plugin,
    Update,
}

#[orca::object(eq)]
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

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct QuickSection {
    pub key: ItemKey,
    pub title: String,
    pub items: Vec<QuickItem>,
    pub offers: Vec<AllowedAction>,
}

#[orca::object(eq)]
#[orca(deny_unknown)]
pub struct QuickView {
    pub attention_count: u32,
    pub highest: HealthLevel,
    pub sections: Vec<QuickSection>,
    pub refreshed_at: Option<i64>,
}
