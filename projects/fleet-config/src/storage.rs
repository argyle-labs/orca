use crate::common::{
    CredentialDecl, DatasetName, MountAccess, PluginConfig, RetentionCounts, SecretRefDecl, Slug,
};

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum DatasetKind {
    Files,
    Bucket,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct WorkloadProvider {
    pub workload: String,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ExternalProvider {
    pub provider: Slug,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "Who holds a dataset: a system name, `{ workload }` (e.g. an S3 server), or `{ provider }` for an external service."
)]
#[orca(untagged)]
pub enum DatasetHost {
    System(String),
    Workload(WorkloadProvider),
    External(ExternalProvider),
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum ExportProtocol {
    Smb,
    Nfs,
    S3,
    Iscsi,
    Webdav,
}

#[derive::orca_struct(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Export {
    pub name: Slug,
    pub protocol: ExportProtocol,
    #[orca(optional)]
    pub share: Option<String>,
    #[orca(optional)]
    pub subpath: Option<String>,
    #[orca(optional)]
    pub access: Option<MountAccess>,
    #[orca(default)]
    pub clients: Vec<String>,
    #[orca(optional)]
    pub user: Option<SecretRefDecl>,
    #[orca(optional)]
    pub password: Option<SecretRefDecl>,
    #[orca(optional)]
    pub options: Option<PluginConfig>,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum ReplicationMethod {
    Rsync,
    Syncthing,
    ZfsSend,
    S3,
    PbsSync,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Replicate {
    pub schedule: String,
    pub method: ReplicationMethod,
    #[orca(optional)]
    pub verify: Option<String>,
    #[orca(optional)]
    pub retain: Option<RetentionCounts>,
    #[orca(optional)]
    pub deletes: Option<String>,
    #[orca(optional)]
    pub conflicts: Option<String>,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum CleanupMatch {
    Imported,
    Partial,
    Stuck,
    Orphan,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum CleanupAction {
    Delete,
    Remediate,
    Quarantine,
}

#[derive::orca_struct(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct KeepSeeding {
    pub client: String,
    pub until_ratio: f64,
    pub max_age: String,
}

#[derive::orca_struct(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct CleanupRule {
    #[orca(rename = "match")]
    pub matches: CleanupMatch,
    pub after: String,
    pub action: CleanupAction,
    #[orca(optional)]
    pub keep_seeding: Option<KeepSeeding>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct CleanupQuota {
    pub max: String,
    #[orca(optional)]
    pub warn_at: Option<String>,
    #[orca(optional)]
    pub on_full: Option<String>,
}

#[derive::orca_struct(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Cleanup {
    pub schedule: String,
    #[orca(default)]
    pub rule: Vec<CleanupRule>,
    #[orca(optional)]
    pub quota: Option<CleanupQuota>,
}

#[derive::orca_struct(partial_eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Dataset {
    pub name: DatasetName,
    #[orca(default)]
    pub aliases: Vec<String>,
    #[orca(optional)]
    pub path: Option<String>,
    #[orca(optional)]
    pub kind: Option<DatasetKind>,
    #[orca(optional)]
    pub primary: Option<DatasetHost>,
    #[orca(optional)]
    pub secondary: Option<DatasetHost>,
    #[orca(optional)]
    pub bucket: Option<String>,
    #[orca(optional)]
    pub region: Option<String>,
    #[orca(optional)]
    pub credential: Option<CredentialDecl>,
    #[orca(optional)]
    pub quota: Option<String>,
    #[orca(optional)]
    pub offsite: Option<bool>,
    #[orca(default)]
    pub export: Vec<Export>,
    #[orca(optional)]
    pub replicate: Option<Replicate>,
    #[orca(optional)]
    pub cleanup: Option<Cleanup>,
}

#[derive::orca_struct(
    partial_eq,
    rename_all = "snake_case",
    description = "`datasets/<path>.toml`: one dataset. A child inherits its parent's providers, exports and replication unless it declares its own."
)]
#[orca(deny_unknown)]
pub struct DatasetFile {
    pub dataset: Dataset,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum TargetMethod {
    Restic,
    Rsync,
    Pbs,
    Copy,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct BackupTarget {
    pub name: Slug,
    pub method: TargetMethod,
    pub dataset: String,
    #[orca(optional)]
    pub export: Option<String>,
    #[orca(optional)]
    pub protocol: Option<ExportProtocol>,
    #[orca(optional)]
    pub path: Option<String>,
    #[orca(optional)]
    pub password: Option<SecretRefDecl>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`backups/targets/<name>.toml`: where backups go — a dataset plus a method."
)]
#[orca(deny_unknown)]
pub struct BackupTargetFile {
    pub target: BackupTarget,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct BackupDefaults {
    #[orca(optional)]
    pub schedule: Option<String>,
    #[orca(optional)]
    pub retain: Option<RetentionCounts>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct BackupType {
    pub name: Slug,
    pub method: Slug,
    #[orca(optional)]
    pub verify: Option<String>,
    #[orca(optional)]
    pub defaults: Option<BackupDefaults>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`backups/types/<name>.toml`: how a kind of thing is backed up, with defaults."
)]
#[orca(deny_unknown)]
pub struct BackupTypeFile {
    #[orca(rename = "type")]
    pub backup_type: BackupType,
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct CopyPolicy {
    pub copies: u32,
    pub media: u32,
    pub offsite: u32,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "`backups/policy.toml`: the enforced 3-2-1 rule; live data does not count."
)]
#[orca(deny_unknown)]
pub struct BackupPolicyFile {
    pub policy: CopyPolicy,
}
