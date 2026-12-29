use derive::orca_async;
use serde::Serialize;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use thiserror::Error;

pub mod capacity_trend;
pub mod export_policy;

pub mod mount_audit;
pub mod mount_protocol;
pub mod mount_table;

pub mod options;

pub mod remount_policy;

pub mod replication_status;

pub use export_policy::ExportPolicy;
pub use mount_protocol::{
    CifsDriver, CredentialDelivery, HostPlatform, KERNEL_UNMOUNT_HELPERS, MountCapabilities,
    MountDriver, MountDrivers, MountFeature, MountInvocation, MountPlan, MountProgram,
    MountRequest, MountTarget, NfsDriver, ProgramCall, RcloneS3Driver, RootGrants,
    S3_OWNER_MISSING, ServiceOwner, StorageLocation, TargetContext, UnmountPlan,
    install_reference_drivers, kernel_lazy_unmount, kernel_not_mounted, kernel_unmount,
    validate_invocation,
};
pub use mount_table::{
    MountEntry, MountHealth, MountTableProvider, NO_MOUNT_TABLE_PROVIDER, RecoveryAction,
    deregister_mount_table_provider, mount_table, mount_table_of, mounted_fstype, probe_health,
    probe_health_rw, probe_source, probe_source_nfs, probe_writable, register_mount_table_provider,
    source_endpoint,
};
pub use options::{
    MountOpt, OptionBuilder, apply_option_floor, option_present, parse_option_string,
};
pub use remount_policy::{
    Drain, DrainMode, Failover, RemountAggression, RemountPolicy, SourceProbe,
};
pub use replication_status::{
    AuditCheck, AuditFinding, MemberError, MemberMode, MemberState, MemberStatus, RepairAction,
    ReplicationAudit, ReplicationChange, ReplicationMember, ReplicationMode, ReplicationStatus,
    ReplicationStatusProvider, audit as audit_replication, deregister_status_provider,
    reconcile as reconcile_replication, register_status_provider, repair as repair_replication,
    resolve as resolve_replication_status, status_providers,
};

#[derive::orca_struct(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "How a backend's mounts are realized on the host. Network shares (nfs, smb) are kernel mounts driven through autofs; a future object-store backend runs a userspace helper process (e.g. a FUSE/gateway daemon) instead. The default is [`MountStyle::KernelMount`] so every existing backend keeps today's behavior."
)]
pub enum MountStyle {
    #[default]
    #[orca(
        description = "Realized as a kernel mount (fstab/autofs). The path every network-share backend takes today."
    )]
    KernelMount,
    #[orca(
        description = "Realized by a long-lived userspace process the backend supervises rather than a kernel mount entry."
    )]
    UserspaceProcess,
}

pub use utils::secret::SecretRef;

pub const SECRET_FILE_DIR: &str = "/etc/orca/secret-files";

pub const LEGACY_SECRET_FILE_DIR: &str = "/etc/orca/smb-creds";

#[must_use]
pub fn secret_file_path(target: &str) -> String {
    let slug: String = target
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                char::from(b)
            } else {
                '_'
            }
        })
        .collect();
    let slug = slug.trim_matches('_');
    let slug = if slug.is_empty() { "root" } else { slug };
    format!("{SECRET_FILE_DIR}/{slug}.secret")
}

#[must_use]
pub fn is_valid_secret_file_path(path: &str) -> bool {
    let Some(name) = path.strip_prefix(&format!("{SECRET_FILE_DIR}/")) else {
        return false;
    };
    if name.contains('/') || name.contains("..") {
        return false;
    }
    let Some(slug) = name.strip_suffix(".secret") else {
        return false;
    };
    !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A root-owned secret file a backend needs materialized on the host before its mount runs (an SMB `credentials=<path>` file, a keytab, …). The generic secret-file seam: the owning backend resolves its own [`SecretRef`] and renders `contents`; core writes the bytes to `path` (mode `0600`, path validated via [`is_valid_secret_file_path`]) before mounting and reaps it on teardown, never knowing the file's grammar. `path` must be a legal secret-file path under [`SECRET_FILE_DIR`] — typically [`secret_file_path`] of the mount target."
)]
pub struct SecretFile {
    pub path: String,
    pub contents: String,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "The validated option set core carries between a backend's `validate_spec` and `render_options`. Core is fstype-agnostic: it holds only the opaque, already comma-joined option string a backend produced — every backend owns the grammar of its own options entirely inside its plugin (parsing at declare time, rendering — including any safety floor — locally). Core neither parses nor interprets these bytes; it round-trips them verbatim."
)]
#[orca(tag = "fs")]
pub enum OptionSet {
    #[orca(
        description = "The raw comma string a backend rendered (or the declared string verbatim for an un-migrated backend). The only form core knows."
    )]
    Raw {
        #[orca(default)]
        options: Option<String>,
    },
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A declarative mount as the core store holds it, in typed form — the input to [`StorageBackend::validate_spec`]. Core builds this from a `managed_mounts` row (whose `options`/`kind`/`credential` are still strings) and hands it to the owning backend to validate. Plain serde so it crosses the plugin boundary."
)]
pub struct MountSpec {
    #[orca(description = "Registered backend that owns this mount (`nfs`, `smb`, …).")]
    pub backend: String,
    #[orca(description = "Absolute mountpoint / target path.")]
    pub target: String,
    #[orca(description = "Filesystem / transport type (`nfs4`, `cifs`, …).")]
    pub fstype: String,
    #[orca(
        description = "Primary source as the backend expects it (`host:/export`, `//server/share`)."
    )]
    pub source: String,
    #[orca(
        default,
        description = "Ordered failover sources (secondaries), tried after `source`."
    )]
    pub failover_sources: Vec<String>,
    #[orca(
        default,
        description = "Raw option string as declared in the store (`vers=4.2,hard,_netdev`)."
    )]
    pub options: Option<String>,
    #[orca(
        default,
        description = "Credential reference the secrets domain resolves. Never a plaintext secret."
    )]
    pub credential: Option<SecretRef>,
    #[orca(
        default,
        description = "Typed remount policy (the backend carries it through; core owns the engine)."
    )]
    pub remount_policy: Option<RemountPolicy>,
    pub enabled: bool,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A [`MountSpec`] a backend has validated and normalized: the raw option string parsed into a typed [`OptionSet`] the backend guarantees it can render. Carries the same identity fields as the spec so downstream consumers (the autofs renderer) need only the normalized form."
)]
pub struct NormalizedSpec {
    pub backend: String,
    pub target: String,
    pub fstype: String,
    pub source: String,
    #[orca(default)]
    pub failover_sources: Vec<String>,
    #[orca(description = "The validated, typed option set.")]
    pub options: OptionSet,
    #[orca(default)]
    pub credential: Option<SecretRef>,
    #[orca(
        default,
        description = "A root-owned secret-file the backend needs materialized before mounting (inline-SMB creds). The backend resolves its own [`SecretRef`] and renders `contents` here; core writes it 0600 and reaps it, never parsing it. `None` for NFS and file/guest-SMB."
    )]
    pub secret_file: Option<SecretFile>,
    #[orca(default)]
    pub remount_policy: Option<RemountPolicy>,
    pub enabled: bool,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "The flavour of storage a backend provides. Deliberately coarse — consumers branch on capability, not kind. Kind exists for display + topology grouping."
)]
pub enum StorageKind {
    #[orca(
        description = "Network file share mounted over the network (NFS export, SMB/CIFS share)."
    )]
    NetworkShare,
    #[orca(
        description = "Host-local / hypervisor-managed disk storage (Proxmox storage pools, LVM, ZFS, directory). Has no network-share semantics of its own but can be enumerated and have its usage reported via an API."
    )]
    DiskStorage,
    #[orca(description = "Object storage (S3-compatible). Reserved for future adapters.")]
    Object,
}

#[derive::orca_struct(
    copy,
    eq,
    hash,
    rename_all = "snake_case",
    description = "A capability a backend supports. Consumers check these before invoking an operation so an unsupported call fails fast rather than at the transport."
)]
pub enum StorageCapability {
    #[orca(description = "Enumerate the shares/volumes this backend exposes.")]
    List,
    #[orca(
        description = "Enumerate the exports this host *serves* (NFS `/etc/exports`, SMB shares), as distinct from what it mounts."
    )]
    Exports,
    #[orca(
        description = "Author the exports this host serves — the write side of [`Exports`]. Separate from [`Create`]/[`Remove`] (which are share/volume *lifecycle*): a backend can publish an export for a volume it did not create, and an appliance backend can create volumes it cannot re-export."
    )]
    ExportWrite,
    #[orca(description = "Mount a share onto a target path on a host.")]
    Mount,
    #[orca(description = "Unmount a previously-mounted share (incl. lazy/forced recovery).")]
    Unmount,
    #[orca(description = "Report capacity/usage for a volume.")]
    Usage,
    #[orca(description = "Create a new share/volume.")]
    Create,
    #[orca(description = "Remove a share/volume.")]
    Remove,
    #[orca(
        description = "Probe for and self-heal stale / vanished mounts (lazy-release + remount)."
    )]
    RecoverStale,
}

pub type Capability = StorageCapability;

#[derive::orca_struct(
    default,
    verbatim,
    description = "Outcome of a [`StorageBackend::recover_stale`] sweep: a stale-mount health-probe → force-release → remount → re-probe cycle, plus recovery of declared-but-absent mounts. The reconciler logs this and continues its own recovery (e.g. a hypervisor lifecycle restart) regardless of the result.\n\nDomain-owned so consumers (proxmox's wedge recovery) depend only on the `storage` domain, never on a concrete network-share backend."
)]
pub struct RecoverOutcome {
    #[orca(
        description = "Mountpoints that were stale on the first probe and healthy after recovery."
    )]
    pub recovered: Vec<String>,
    #[orca(description = "Mountpoints still unhealthy after the recovery sequence.")]
    pub still_stale: Vec<String>,
    #[orca(description = "Mountpoints declared but absent that were successfully remounted.")]
    pub remounted: Vec<String>,
    #[orca(description = "Declared-but-absent mountpoints that could not be remounted.")]
    pub still_missing: Vec<String>,
    #[orca(description = "Non-fatal errors encountered during recovery.")]
    pub errors: Vec<String>,
    #[orca(
        description = "`true` when nothing was stale and nothing was missing (fast path / no-op)."
    )]
    pub no_stale_found: bool,
}

#[derive::orca_struct(
    verbatim,
    description = "A storage provider as registered with orca: a named backend, its kind, and the capabilities it advertises. This is the row `storage.list` surfaces and the topology aggregator turns into nodes/edges."
)]
pub struct StorageProvider {
    #[orca(description = "Unique provider name (matches [`StorageBackend::name`]).")]
    pub name: String,
    pub kind: StorageKind,
    #[orca(
        description = "Human-readable endpoint, e.g. `nfs://10.0.0.5:/export/pool`, `smb://nas/media`, `proxmox:node/local-lvm`. Never contains secrets."
    )]
    pub endpoint: String,
    pub capabilities: Vec<StorageCapability>,
}

pub type Provider = StorageProvider;

pub type Health = MountHealth;

#[derive::orca_struct(verbatim, description = "A single share/volume exposed by a backend.")]
pub struct Share {
    #[orca(description = "Stable id within the backend (export path, share name, storage id).")]
    pub id: String,
    #[orca(
        description = "Source as it would appear in a mount command / fstab (`host:/export`, `//server/share`, …)."
    )]
    pub source: String,
    #[orca(
        default,
        description = "Where it is (or should be) mounted, when known."
    )]
    pub target: Option<String>,
    #[orca(description = "Filesystem / transport type (`nfs`, `nfs4`, `cifs`, `zfs`, `dir`, …).")]
    pub fstype: String,
    #[orca(
        default,
        description = "Whether the share is currently mounted at `target` (probed, not assumed)."
    )]
    pub mounted: bool,
    #[orca(default)]
    pub kind: ShareKind,
    #[orca(
        default,
        description = "Path the share holds on the serving side (export path, folder root, bucket prefix), when known."
    )]
    pub path: Option<String>,
    #[orca(
        default,
        description = "Endpoint ids or names that hold or are granted this share (Syncthing devices, allowed NFS clients, SMB hosts, bucket replicas)."
    )]
    pub members: Vec<String>,
    #[orca(default)]
    pub access: ShareAccess,
    #[orca(default)]
    pub health: ShareHealth,
}

#[derive::orca_struct(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "What a [`Share`] is in its provider's terms: a Syncthing `folder`, an NFS `export`, an SMB `share` or an S3/garage `bucket`."
)]
pub enum ShareKind {
    Folder,
    #[default]
    Export,
    Share,
    Bucket,
}

#[derive::orca_struct(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Access mode a [`Share`] grants its members."
)]
pub enum ShareAccess {
    ReadWrite,
    ReadOnly,
    #[default]
    Unknown,
}

#[derive::orca_struct(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Provider-reported health of a [`Share`]."
)]
pub enum ShareHealth {
    Healthy,
    Degraded,
    #[default]
    Unknown,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A single export this host *serves* to the network — one NFS `/etc/exports` line or one SMB share definition. The read-side inverse of a [`Share`]: a [`Share`] is something a host can mount, an [`ExportEntry`] is something a host publishes for others to mount. Modeled from the fields an export definition carries; the owning backend fills what it can read and leaves the rest empty/`None`."
)]
pub struct ExportEntry {
    #[orca(description = "Exported path on this host (`/export/pool`, the SMB share's `path=`).")]
    pub path: String,
    #[orca(
        default,
        description = "Clients/subnets allowed to mount this export (`10.0.0.0/24`, `*`, hostnames). Empty when the backend can't enumerate them."
    )]
    pub allowed_clients: Vec<String>,
    #[orca(
        default,
        description = "Export options as the server declares them (`rw,sync,no_subtree_check`, SMB share flags). Empty when none/unknown."
    )]
    pub options: Vec<String>,
    #[orca(
        default,
        description = "NFS filesystem id (`fsid=`), when the backend knows it."
    )]
    pub fsid: Option<String>,
}

#[derive::orca_struct(
    verbatim,
    description = "Result of a mount/unmount operation. `recovered` is set when the backend had to run its stale-handle recovery sequence (lazy unmount + remount) to reach the requested state — surfaced so the reconciler can record self-healing."
)]
pub struct MountOutcome {
    pub target: String,
    pub mounted: bool,
    #[orca(default)]
    pub recovered: bool,
    #[orca(default)]
    pub detail: Option<String>,
}

#[derive::snake_aliases]
#[derive::orca_struct(description = "Capacity/usage snapshot for a volume.")]
pub struct Usage {
    pub id: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("capability not supported by backend `{0}`: {1:?}")]
    Unsupported(String, StorageCapability),
    #[error("share not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Other(String),
}

#[orca_async]
pub trait StorageBackend: Send + Sync {
    fn name(&self) -> &str;
    fn kind(&self) -> StorageKind;
    fn capabilities(&self) -> Vec<StorageCapability>;

    fn provider(&self) -> StorageProvider {
        StorageProvider {
            name: self.name().to_owned(),
            kind: self.kind(),
            endpoint: self.endpoint(),
            capabilities: self.capabilities(),
        }
    }

    fn endpoint(&self) -> String;

    fn supports(&self, cap: StorageCapability) -> bool {
        self.capabilities().contains(&cap)
    }

    fn mount_style(&self) -> MountStyle {
        MountStyle::KernelMount
    }

    fn net_fstypes(&self) -> Vec<String> {
        Vec::new()
    }

    fn default_source_port(&self) -> Option<u16> {
        None
    }

    async fn validate_spec(&self, spec: &MountSpec) -> Result<NormalizedSpec, StorageError> {
        Ok(NormalizedSpec {
            backend: spec.backend.clone(),
            target: spec.target.clone(),
            fstype: spec.fstype.clone(),
            source: spec.source.clone(),
            failover_sources: spec.failover_sources.clone(),
            options: OptionSet::Raw {
                options: spec.options.clone(),
            },
            credential: spec.credential.clone(),
            secret_file: None,
            remount_policy: spec.remount_policy,
            enabled: spec.enabled,
        })
    }

    fn render_options(&self, spec: &NormalizedSpec) -> String {
        render_option_set(&spec.options)
    }

    async fn list_shares(&self) -> Result<Vec<Share>, StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::List,
        ))
    }

    async fn list_exports(&self) -> Result<Vec<ExportEntry>, StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::Exports,
        ))
    }

    async fn upsert_export(&self, _entry: &ExportEntry) -> Result<ExportEntry, StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::ExportWrite,
        ))
    }

    async fn upsert_export_checked(
        &self,
        entry: &ExportEntry,
        policy: ExportPolicy,
    ) -> Result<ExportEntry, StorageError> {
        policy.validate(entry)?;
        self.upsert_export(entry).await
    }

    async fn remove_export(&self, _path: &str) -> Result<(), StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::ExportWrite,
        ))
    }

    async fn mount(&self, _id: &str, _target: &str) -> Result<MountOutcome, StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::Mount,
        ))
    }

    async fn unmount(&self, _target: &str) -> Result<MountOutcome, StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::Unmount,
        ))
    }

    async fn usage(&self, _id: &str) -> Result<Usage, StorageError> {
        Err(StorageError::Unsupported(
            self.name().into(),
            StorageCapability::Usage,
        ))
    }

    async fn recover_stale(
        &self,
        _watch: &[String],
        _health_timeout: std::time::Duration,
    ) -> Result<RecoverOutcome, StorageError> {
        Ok(RecoverOutcome {
            no_stale_found: true,
            ..Default::default()
        })
    }
}

#[must_use]
pub fn render_option_set(set: &OptionSet) -> String {
    match set {
        OptionSet::Raw { options } => options.clone().unwrap_or_default(),
    }
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn StorageBackend>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_backend(backend: Arc<dyn StorageBackend>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = backend.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|b| b.name() == name) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

pub fn backends() -> Vec<Arc<dyn StorageBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_backend(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|b| b.name() != name);
    before != g.len()
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "A network-share mount to be realized INSIDE a guest (an LXC or VM), rather than on a host. Core's mount convergence builds one per guest-targeted placement (resolving the referenced share's source/options/credential) and hands it to a [`GuestMountApplier`]. The applier owns the *how* — e.g. the proxmox plugin renders an `lxc.mount.entry` into the CT config so an unprivileged guest gets the mount, lifecycle-tied to the guest."
)]
pub struct GuestMountSpec {
    #[orca(
        description = "The guest to mount inside — an LXC vmid or VM name, as the applier's runtime addresses it."
    )]
    pub guest: String,
    #[orca(description = "Absolute mountpoint INSIDE the guest.")]
    pub target: String,
    #[orca(description = "The share's backend name (`smb`/`nfs`) — selects the mount grammar.")]
    pub backend: String,
    #[orca(description = "The share's kernel filesystem type (`cifs`/`nfs4`).")]
    pub fstype: String,
    #[orca(
        description = "Enabled sources from the share's routes, primary first (`//server/share`, `host:/export`)."
    )]
    pub sources: Vec<String>,
    #[orca(description = "The share's rendered `-o` option string (opaque to core).")]
    pub options: String,
    #[orca(
        description = "The share's stored credential reference, if any (the same opaque form a `StorageBackend` receives). The applier resolves it and places the secret where the guest's mount can read it."
    )]
    pub credential: Option<String>,
}

#[orca_async]
pub trait GuestMountApplier: Send + Sync {
    fn name(&self) -> &str;

    async fn apply(&self, spec: &GuestMountSpec) -> Result<(), StorageError>;

    async fn remove(
        &self,
        guest: &str,
        target: &str,
        source: Option<&str>,
    ) -> Result<(), StorageError>;
}

static GUEST_APPLIERS: LazyLock<RwLock<Vec<Arc<dyn GuestMountApplier>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_guest_applier(applier: Arc<dyn GuestMountApplier>) {
    let mut g = GUEST_APPLIERS
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let name = applier.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|a| a.name() == name) {
        *slot = applier;
    } else {
        g.push(applier);
    }
}

pub fn guest_appliers() -> Vec<Arc<dyn GuestMountApplier>> {
    GUEST_APPLIERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_guest_applier(name: &str) -> bool {
    let mut g = GUEST_APPLIERS
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|a| a.name() != name);
    before != g.len()
}

#[cfg(feature = "in-process")]
#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct GuestApplyArgs {
    spec: GuestMountSpec,
}

#[cfg(feature = "in-process")]
#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
struct GuestRemoveArgs {
    guest: String,
    target: String,
    source: Option<String>,
}

#[cfg(feature = "in-process")]
async fn invoke_on_blocking_pool<A: Serialize>(
    invoke: &InvokeThunk,
    name: &str,
    op: &'static str,
    args: A,
) -> Result<String, StorageError> {
    let args_json = serde_json::to_string(&args)
        .map_err(|e| StorageError::Other(format!("encode `{op}` args: {e}")))?;
    let invoke = Arc::clone(invoke);
    let call = utils::invocation_scope::capture("storage", name);
    tokio::task::spawn_blocking(move || invoke(op, args_json, call))
        .await
        .map_err(|e| StorageError::Transport(format!("`{op}` proxy task failed: {e}")))?
}

#[cfg(feature = "in-process")]
struct GuestApplierProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl GuestApplierProxy {
    async fn call<A>(&self, op: &'static str, args: A) -> Result<(), StorageError>
    where
        A: Serialize,
    {
        invoke_on_blocking_pool(&self.invoke, &self.name, op, args)
            .await
            .map(drop)
    }
}

#[cfg(feature = "in-process")]
#[orca_async]
impl GuestMountApplier for GuestApplierProxy {
    fn name(&self) -> &str {
        &self.name
    }

    async fn apply(&self, spec: &GuestMountSpec) -> Result<(), StorageError> {
        self.call("guest_mount_apply", GuestApplyArgs { spec: spec.clone() })
            .await
    }

    async fn remove(
        &self,
        guest: &str,
        target: &str,
        source: Option<&str>,
    ) -> Result<(), StorageError> {
        self.call(
            "guest_mount_remove",
            GuestRemoveArgs {
                guest: guest.to_owned(),
                target: target.to_owned(),
                source: source.map(str::to_owned),
            },
        )
        .await
    }
}

#[cfg(feature = "in-process")]
pub fn register_guest_applier_from_def(name: String, invoke: InvokeThunk) {
    register_guest_applier(Arc::new(GuestApplierProxy { name, invoke }));
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            String,
            Option<utils::invocation_scope::BackendCall>,
        ) -> Result<String, StorageError>
        + Send
        + Sync
        + 'static,
>;

#[cfg(feature = "in-process")]
pub fn register_from_def(
    name: String,
    kind: &str,
    endpoint: String,
    capabilities: &[String],
    invoke: InvokeThunk,
) -> Result<(), StorageError> {
    register_from_def_styled(
        StyledBackendDef {
            name,
            kind,
            endpoint,
            capabilities,
            mount_style: "",
            net_fstypes: &[],
            default_source_port: None,
        },
        invoke,
    )
}

#[cfg(feature = "in-process")]
#[derive(Debug, Clone)]
pub struct StyledBackendDef<'a> {
    pub name: String,
    pub kind: &'a str,
    pub endpoint: String,
    pub capabilities: &'a [String],
    pub mount_style: &'a str,
    pub net_fstypes: &'a [String],
    pub default_source_port: Option<u16>,
}

#[cfg(feature = "in-process")]
pub fn register_from_def_styled(
    def: StyledBackendDef<'_>,
    invoke: InvokeThunk,
) -> Result<(), StorageError> {
    let StyledBackendDef {
        name,
        kind,
        endpoint,
        capabilities,
        mount_style,
        net_fstypes,
        default_source_port,
    } = def;
    let kind = parse_kind(kind)?;
    let mount_style = parse_mount_style(mount_style)?;
    let capabilities = capabilities
        .iter()
        .map(|c| parse_capability(c))
        .collect::<Result<Vec<_>, _>>()?;
    register_backend(Arc::new(StorageProxy {
        name,
        kind,
        endpoint,
        capabilities,
        mount_style,
        net_fstypes: net_fstypes.to_vec(),
        default_source_port,
        invoke,
    }));
    Ok(())
}

#[cfg(feature = "in-process")]
fn parse_mount_style(s: &str) -> Result<MountStyle, StorageError> {
    match s {
        "" | "kernel_mount" => Ok(MountStyle::KernelMount),
        "userspace_process" => Ok(MountStyle::UserspaceProcess),
        other => Err(StorageError::Other(format!(
            "unknown storage mount_style `{other}`"
        ))),
    }
}

#[cfg(feature = "in-process")]
fn parse_kind(s: &str) -> Result<StorageKind, StorageError> {
    match s {
        "network_share" => Ok(StorageKind::NetworkShare),
        "disk_storage" => Ok(StorageKind::DiskStorage),
        "object" => Ok(StorageKind::Object),
        other => Err(StorageError::Other(format!(
            "unknown storage kind `{other}`"
        ))),
    }
}

#[cfg(feature = "in-process")]
fn parse_capability(s: &str) -> Result<StorageCapability, StorageError> {
    match s {
        "list" => Ok(StorageCapability::List),
        "exports" => Ok(StorageCapability::Exports),
        "export_write" => Ok(StorageCapability::ExportWrite),
        "mount" => Ok(StorageCapability::Mount),
        "unmount" => Ok(StorageCapability::Unmount),
        "usage" => Ok(StorageCapability::Usage),
        "create" => Ok(StorageCapability::Create),
        "remove" => Ok(StorageCapability::Remove),
        "recover_stale" => Ok(StorageCapability::RecoverStale),
        other => Err(StorageError::Other(format!(
            "unknown storage capability `{other}` — this plugin declares a capability \
             orca {orca} does not implement, which normally means it was built \
             against a newer orca than this host runs. Install a plugin release built \
             for this orca, or update orca first (#605).",
            orca = utils::build_info::version()
        ))),
    }
}

#[cfg(feature = "in-process")]
struct StorageProxy {
    name: String,
    kind: StorageKind,
    endpoint: String,
    capabilities: Vec<StorageCapability>,
    mount_style: MountStyle,
    net_fstypes: Vec<String>,
    default_source_port: Option<u16>,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl StorageProxy {
    async fn call<A, R>(&self, op: &'static str, args: A) -> Result<R, StorageError>
    where
        A: Serialize,
        R: serde::de::DeserializeOwned,
    {
        let out = invoke_on_blocking_pool(&self.invoke, &self.name, op, args).await?;
        serde_json::from_str(&out)
            .map_err(|e| StorageError::Other(format!("decode `{op}` result: {e}")))
    }
}

#[cfg(feature = "in-process")]
#[orca_async]
impl StorageBackend for StorageProxy {
    fn name(&self) -> &str {
        &self.name
    }
    fn kind(&self) -> StorageKind {
        self.kind
    }
    fn capabilities(&self) -> Vec<StorageCapability> {
        self.capabilities.clone()
    }
    fn endpoint(&self) -> String {
        self.endpoint.clone()
    }

    fn mount_style(&self) -> MountStyle {
        self.mount_style
    }

    fn net_fstypes(&self) -> Vec<String> {
        self.net_fstypes.clone()
    }

    fn default_source_port(&self) -> Option<u16> {
        self.default_source_port
    }

    async fn validate_spec(&self, spec: &MountSpec) -> Result<NormalizedSpec, StorageError> {
        self.call("validate_spec", ValidateSpecArgs { spec: spec.clone() })
            .await
    }

    fn render_options(&self, spec: &NormalizedSpec) -> String {
        render_option_set(&spec.options)
    }

    async fn list_shares(&self) -> Result<Vec<Share>, StorageError> {
        self.call("list_shares", EmptyProviderArgs {}).await
    }

    async fn list_exports(&self) -> Result<Vec<ExportEntry>, StorageError> {
        self.call("list_exports", EmptyProviderArgs {}).await
    }

    async fn upsert_export(&self, entry: &ExportEntry) -> Result<ExportEntry, StorageError> {
        self.upsert_export_checked(entry, ExportPolicy::default())
            .await
    }

    async fn upsert_export_checked(
        &self,
        entry: &ExportEntry,
        policy: ExportPolicy,
    ) -> Result<ExportEntry, StorageError> {
        policy.validate(entry)?;
        self.call(
            "upsert_export",
            UpsertExportArgs {
                entry: entry.clone(),
                allow_unsafe: policy.allow_unsafe,
            },
        )
        .await
    }

    async fn remove_export(&self, path: &str) -> Result<(), StorageError> {
        self.call(
            "remove_export",
            RemoveExportArgs {
                path: path.to_owned(),
            },
        )
        .await
    }

    async fn mount(&self, id: &str, target: &str) -> Result<MountOutcome, StorageError> {
        self.call(
            "mount",
            MountArgs {
                id: id.to_owned(),
                target: target.to_owned(),
            },
        )
        .await
    }

    async fn unmount(&self, target: &str) -> Result<MountOutcome, StorageError> {
        self.call(
            "unmount",
            UnmountArgs {
                target: target.to_owned(),
            },
        )
        .await
    }

    async fn usage(&self, id: &str) -> Result<Usage, StorageError> {
        self.call("usage", IdArg { id: id.to_owned() }).await
    }

    async fn recover_stale(
        &self,
        watch: &[String],
        health_timeout: std::time::Duration,
    ) -> Result<RecoverOutcome, StorageError> {
        self.call(
            "recover_stale",
            RecoverArgs {
                watch: watch.to_vec(),
                health_timeout_secs: health_timeout.as_secs_f64(),
            },
        )
        .await
    }
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct MountArgs {
    id: String,
    target: String,
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct UnmountArgs {
    target: String,
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct UpsertExportArgs {
    entry: ExportEntry,
    #[serde(default)]
    allow_unsafe: bool,
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct RemoveExportArgs {
    path: String,
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct IdArg {
    id: String,
}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct RecoverArgs {
    watch: Vec<String>,
    health_timeout_secs: f64,
}

#[cfg(feature = "in-process")]
#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct EmptyProviderArgs {}

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct ValidateSpecArgs {
    spec: MountSpec,
}

#[expect(
    clippy::disallowed_types,
    reason = "the plugin FFI invoke boundary carries raw JSON-RPC args and results"
)]
pub async fn dispatch_op(
    backend: &dyn StorageBackend,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    fn enc<T: Serialize>(value: &T) -> Result<serde_json::Value, serde_json::Value> {
        serde_json::to_value(value)
            .map_err(|e| serde_json::Value::String(format!("failed to encode result: {e}")))
    }
    fn dec<T: serde::de::DeserializeOwned>(
        op: &str,
        args: serde_json::Value,
    ) -> Result<T, serde_json::Value> {
        serde_json::from_value(args)
            .map_err(|e| serde_json::Value::String(format!("invalid `{op}` args: {e}")))
    }
    fn err<E: std::fmt::Display>(e: E) -> serde_json::Value {
        serde_json::Value::String(e.to_string())
    }

    match op {
        "list_shares" => enc(&backend.list_shares().await.map_err(err)?),
        "list_exports" => enc(&backend.list_exports().await.map_err(err)?),
        "upsert_export" => {
            let a: UpsertExportArgs = dec(op, args)?;
            let policy = ExportPolicy {
                allow_unsafe: a.allow_unsafe,
            };
            enc(&backend
                .upsert_export_checked(&a.entry, policy)
                .await
                .map_err(err)?)
        }
        "remove_export" => {
            let a: RemoveExportArgs = dec(op, args)?;
            export_policy::validate_path(&a.path).map_err(err)?;
            enc(&backend.remove_export(&a.path).await.map_err(err)?)
        }
        "mount" => {
            let a: MountArgs = dec(op, args)?;
            enc(&backend.mount(&a.id, &a.target).await.map_err(err)?)
        }
        "unmount" => {
            let a: UnmountArgs = dec(op, args)?;
            enc(&backend.unmount(&a.target).await.map_err(err)?)
        }
        "usage" => {
            let a: IdArg = dec(op, args)?;
            enc(&backend.usage(&a.id).await.map_err(err)?)
        }
        "recover_stale" => {
            let a: RecoverArgs = dec(op, args)?;
            let timeout = std::time::Duration::from_secs_f64(a.health_timeout_secs);
            enc(&backend
                .recover_stale(&a.watch, timeout)
                .await
                .map_err(err)?)
        }
        "validate_spec" => {
            let a: ValidateSpecArgs = dec(op, args)?;
            enc(&backend.validate_spec(&a.spec).await.map_err(err)?)
        }
        other => Err(serde_json::Value::String(format!(
            "backend has no operation '{other}'"
        ))),
    }
}

pub fn backend(name: &str) -> Option<Arc<dyn StorageBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|b| b.name() == name)
        .cloned()
}

#[must_use]
pub fn providers() -> Vec<StorageProvider> {
    backends().iter().map(|b| b.provider()).collect()
}

#[must_use]
pub fn source_port_for_fstype(fstype: &str) -> Option<u16> {
    backends()
        .iter()
        .find(|b| b.net_fstypes().iter().any(|t| t == fstype))
        .and_then(|b| b.default_source_port())
}

#[cfg(all(test, feature = "in-process"))]
mod tests {
    use super::*;

    #[test]
    fn non_canonical_credentials_are_rejected() {
        let mut spec = serde_json::to_value(nfs_spec(None)).unwrap();
        spec["credential"] = serde_json::json!("a.b");
        assert!(serde_json::from_value::<MountSpec>(spec.clone()).is_ok());
        spec["credential"] = serde_json::json!("github_token");
        assert!(serde_json::from_value::<MountSpec>(spec).is_err());
        let mut normalized = serde_json::to_value(NormalizedSpec {
            backend: "nfs".into(),
            target: "/mnt/pool".into(),
            fstype: "nfs4".into(),
            source: "nas:/e".into(),
            failover_sources: vec![],
            options: OptionSet::Raw { options: None },
            credential: None,
            secret_file: None,
            remount_policy: None,
            enabled: true,
        })
        .unwrap();
        normalized["credential"] = serde_json::json!("a.b");
        assert!(serde_json::from_value::<NormalizedSpec>(normalized.clone()).is_ok());
        normalized["credential"] = serde_json::json!("secret:x");
        assert!(serde_json::from_value::<NormalizedSpec>(normalized).is_err());
    }

    struct FakeNas {
        name: String,
    }

    #[orca_async]
    impl StorageBackend for FakeNas {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> StorageKind {
            StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![
                StorageCapability::List,
                StorageCapability::Mount,
                StorageCapability::Unmount,
            ]
        }
        fn endpoint(&self) -> String {
            "nfs://nas/pool".into()
        }
        async fn list_shares(&self) -> Result<Vec<Share>, StorageError> {
            Ok(vec![Share {
                id: "pool".into(),
                source: "nas:/export/pool".into(),
                target: Some("/mnt/pool".into()),
                fstype: "nfs4".into(),
                mounted: true,
                kind: ShareKind::Export,
                path: None,
                members: Vec::new(),
                access: ShareAccess::Unknown,
                health: ShareHealth::Unknown,
            }])
        }
        async fn unmount(&self, target: &str) -> Result<MountOutcome, StorageError> {
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: false,
                recovered: false,
                detail: None,
            })
        }
    }

    #[tokio::test]
    async fn register_dedupes_by_name_and_lists_providers() {
        register_backend(Arc::new(FakeNas {
            name: "nas-a".into(),
        }));
        register_backend(Arc::new(FakeNas {
            name: "nas-a".into(),
        }));
        assert_eq!(backends().iter().filter(|b| b.name() == "nas-a").count(), 1);
        let p = backend("nas-a").expect("registered");
        assert_eq!(p.kind(), StorageKind::NetworkShare);
        assert!(p.supports(StorageCapability::Mount));
        assert!(!p.supports(StorageCapability::Create));
    }

    #[tokio::test]
    async fn dispatch_op_routes_each_op_to_the_backend() {
        let nas = FakeNas {
            name: "nas-d".into(),
        };
        let out = dispatch_op(&nas, "list_shares", serde_json::json!({}))
            .await
            .expect("list_shares dispatch");
        let shares: Vec<Share> = serde_json::from_value(out).expect("decode shares");
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].id, "pool");

        let out = dispatch_op(&nas, "unmount", serde_json::json!({"target":"/mnt/pool"}))
            .await
            .expect("unmount dispatch");
        let outcome: MountOutcome = serde_json::from_value(out).expect("decode outcome");
        assert_eq!(outcome.target, "/mnt/pool");
    }

    #[tokio::test]
    async fn dispatch_op_surfaces_unsupported_and_unknown() {
        let nas = FakeNas {
            name: "nas-e".into(),
        };
        let e = dispatch_op(&nas, "usage", serde_json::json!({"id":"pool"}))
            .await
            .expect_err("usage unsupported");
        let e = e.to_string();
        assert!(e.contains("not supported"), "got: {e}");

        let e = dispatch_op(&nas, "frobnicate", serde_json::json!({}))
            .await
            .expect_err("unknown op");
        let e = e.to_string();
        assert!(e.contains("no operation 'frobnicate'"), "got: {e}");

        let e = dispatch_op(&nas, "unmount", serde_json::json!("not json"))
            .await
            .expect_err("bad args");
        let e = e.to_string();
        assert!(e.contains("invalid `unmount` args"), "got: {e}");
    }

    #[tokio::test]
    async fn unsupported_capability_errors_without_override() {
        let nas = FakeNas {
            name: "nas-b".into(),
        };
        let err = nas.usage("pool").await.expect_err("usage unsupported");
        assert!(matches!(
            err,
            StorageError::Unsupported(_, StorageCapability::Usage)
        ));
        let shares = nas.list_shares().await.expect("list supported");
        assert_eq!(shares.len(), 1);
    }

    #[tokio::test]
    async fn export_write_unsupported_without_override() {
        let nas = FakeNas {
            name: "nas-c".into(),
        };
        let entry = ExportEntry {
            path: "/export/pool".into(),
            allowed_clients: vec!["10.0.0.0/24".into()],
            options: vec!["rw".into()],
            fsid: Some("209".into()),
        };
        assert!(matches!(
            nas.upsert_export(&entry)
                .await
                .expect_err("upsert unsupported"),
            StorageError::Unsupported(_, StorageCapability::ExportWrite)
        ));
        assert!(matches!(
            nas.remove_export("/export/pool")
                .await
                .expect_err("remove unsupported"),
            StorageError::Unsupported(_, StorageCapability::ExportWrite)
        ));
    }

    #[tokio::test]
    async fn register_from_def_proxies_ops_and_deregisters() {
        let thunk: InvokeThunk = Arc::new(|op: &str, args_json: String, _call| match op {
            "list_shares" => {
                let shares = vec![Share {
                    id: "pool".into(),
                    source: "nas:/export/pool".into(),
                    target: Some("/mnt/pool".into()),
                    fstype: "nfs4".into(),
                    mounted: true,
                    kind: ShareKind::Export,
                    path: None,
                    members: Vec::new(),
                    access: ShareAccess::Unknown,
                    health: ShareHealth::Unknown,
                }];
                Ok(serde_json::to_string(&shares).unwrap())
            }
            "unmount" => {
                let a: UnmountArgs = serde_json::from_str(&args_json).unwrap();
                let out = MountOutcome {
                    target: a.target,
                    mounted: false,
                    recovered: true,
                    detail: None,
                };
                Ok(serde_json::to_string(&out).unwrap())
            }
            other => Err(StorageError::Other(format!("unexpected op {other}"))),
        });

        register_from_def(
            "proxy-nas".into(),
            "network_share",
            "nfs://proxy/pool".into(),
            &["list".into(), "unmount".into()],
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-nas").expect("registered");
        assert_eq!(b.kind(), StorageKind::NetworkShare);
        assert!(b.supports(StorageCapability::List) && b.supports(StorageCapability::Unmount));

        let shares = b.list_shares().await.expect("proxied list_shares");
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].id, "pool");

        let out = b.unmount("/mnt/pool").await.expect("proxied unmount");
        assert_eq!(out.target, "/mnt/pool");
        assert!(out.recovered && !out.mounted);

        assert!(deregister_backend("proxy-nas"));
        assert!(backend("proxy-nas").is_none());
        assert!(!deregister_backend("proxy-nas"));
    }

    #[test]
    fn register_from_def_rejects_unknown_kind_and_capability() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("null".into()));
        assert!(
            register_from_def("x".into(), "nope", "e".into(), &[], Arc::clone(&thunk)).is_err()
        );
        assert!(
            register_from_def("x".into(), "object", "e".into(), &["fly".into()], thunk).is_err()
        );
    }

    fn nfs_spec(options: Option<&str>) -> MountSpec {
        MountSpec {
            backend: "nfs".into(),
            target: "/mnt/pool".into(),
            fstype: "nfs4".into(),
            source: "nas:/export/pool".into(),
            failover_sources: vec![],
            options: options.map(str::to_owned),
            credential: None,
            remount_policy: None,
            enabled: true,
        }
    }

    #[test]
    fn default_mount_style_is_kernel_mount() {
        let nas = FakeNas { name: "s".into() };
        assert_eq!(nas.mount_style(), MountStyle::KernelMount);
    }

    #[tokio::test]
    async fn default_validate_spec_is_identity_raw_and_renders_verbatim() {
        let nas = FakeNas { name: "s".into() };
        let spec = nfs_spec(Some("vers=4.2,hard,_netdev"));
        let normalized = nas.validate_spec(&spec).await.expect("identity validate");
        assert_eq!(
            normalized.options,
            OptionSet::Raw {
                options: Some("vers=4.2,hard,_netdev".into())
            }
        );
        assert_eq!(nas.render_options(&normalized), "vers=4.2,hard,_netdev");
    }

    #[tokio::test]
    async fn default_validate_spec_handles_no_options() {
        let nas = FakeNas { name: "s".into() };
        let normalized = nas.validate_spec(&nfs_spec(None)).await.expect("validate");
        assert_eq!(nas.render_options(&normalized), "");
    }

    #[test]
    fn render_option_set_raw_reproduces_declared_string_verbatim() {
        let set = OptionSet::Raw {
            options: Some("vers=4.2,hard,nconnect=4".into()),
        };
        assert_eq!(render_option_set(&set), "vers=4.2,hard,nconnect=4");
        assert_eq!(render_option_set(&OptionSet::Raw { options: None }), "");
    }

    #[test]
    fn secret_file_path_slugs_target_under_secret_dir() {
        assert_eq!(
            secret_file_path("/mnt/media"),
            "/etc/orca/secret-files/mnt_media.secret"
        );
        assert_eq!(
            secret_file_path("/mnt/pool/data"),
            "/etc/orca/secret-files/mnt_pool_data.secret"
        );
        assert_eq!(
            secret_file_path("/mnt/a.b-c"),
            "/etc/orca/secret-files/mnt_a_b_c.secret"
        );
    }

    #[test]
    fn secret_file_path_is_deterministic() {
        assert_eq!(secret_file_path("/mnt/x"), secret_file_path("/mnt/x"));
    }

    #[test]
    fn secret_file_path_can_never_escape_the_secret_dir() {
        let p = secret_file_path("/../../etc/shadow");
        assert!(p.starts_with(&format!("{SECRET_FILE_DIR}/")));
        assert!(!p.contains(".."));
        assert!(is_valid_secret_file_path(&p));
    }

    #[test]
    fn is_valid_secret_file_path_accepts_generated_paths() {
        for t in ["/mnt/media", "/mnt/pool/data", "/srv/share1"] {
            assert!(is_valid_secret_file_path(&secret_file_path(t)), "{t}");
        }
    }

    #[test]
    fn is_valid_secret_file_path_rejects_traversal_and_out_of_scope() {
        assert!(!is_valid_secret_file_path("/etc/passwd"));
        assert!(!is_valid_secret_file_path("/etc/auto.master"));
        assert!(!is_valid_secret_file_path(
            "/etc/orca/secret-files/../../shadow"
        ));
        assert!(!is_valid_secret_file_path(
            "/etc/orca/secret-files/sub/dir.secret"
        ));
        assert!(!is_valid_secret_file_path("/etc/orca/secret-files/.secret"));
        assert!(!is_valid_secret_file_path("/etc/orca/secret-files/x.txt"));
        assert!(!is_valid_secret_file_path(
            "/etc/orca/secret-filesX/x.secret"
        ));
    }

    #[test]
    fn secret_ref_serializes_transparently_as_its_inner_string() {
        assert_eq!(
            serde_json::to_string(&SecretRef::parse("bitwarden://x").unwrap()).unwrap(),
            "\"bitwarden://x\""
        );
    }

    #[test]
    fn mount_spec_and_normalized_spec_round_trip_json() {
        let spec = nfs_spec(Some("ro"));
        let s = serde_json::to_string(&spec).unwrap();
        assert_eq!(serde_json::from_str::<MountSpec>(&s).unwrap(), spec);

        let normalized = NormalizedSpec {
            backend: "nfs".into(),
            target: "/mnt/pool".into(),
            fstype: "nfs4".into(),
            source: "nas:/e".into(),
            failover_sources: vec!["nas2:/e".into()],
            options: OptionSet::Raw {
                options: Some("ro".into()),
            },
            credential: Some(SecretRef::parse("s.t").unwrap()),
            secret_file: None,
            remount_policy: None,
            enabled: true,
        };
        let s = serde_json::to_string(&normalized).unwrap();
        assert_eq!(
            serde_json::from_str::<NormalizedSpec>(&s).unwrap(),
            normalized
        );
    }

    #[tokio::test]
    async fn dispatch_op_routes_validate_spec_and_defaults_to_raw() {
        let nas = FakeNas { name: "s".into() };
        let args = serde_json::to_value(ValidateSpecArgs {
            spec: nfs_spec(Some("vers=4.2,hard")),
        })
        .unwrap();
        let out = dispatch_op(&nas, "validate_spec", args)
            .await
            .expect("validate_spec dispatch");
        let normalized: NormalizedSpec = serde_json::from_value(out).expect("decode normalized");
        assert_eq!(
            normalized.options,
            OptionSet::Raw {
                options: Some("vers=4.2,hard".into())
            }
        );
    }

    #[test]
    fn parse_mount_style_maps_wire_strings_and_rejects_garbage() {
        assert_eq!(parse_mount_style("").unwrap(), MountStyle::KernelMount);
        assert_eq!(
            parse_mount_style("kernel_mount").unwrap(),
            MountStyle::KernelMount
        );
        assert_eq!(
            parse_mount_style("userspace_process").unwrap(),
            MountStyle::UserspaceProcess
        );
        assert!(parse_mount_style("nope").is_err());
    }

    #[test]
    fn register_from_def_styled_rejects_unknown_mount_style() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("null".into()));
        assert!(
            register_from_def_styled(
                StyledBackendDef {
                    name: "m".into(),
                    kind: "network_share",
                    endpoint: "e".into(),
                    capabilities: &[],
                    mount_style: "weird",
                    net_fstypes: &[],
                    default_source_port: None,
                },
                thunk
            )
            .is_err()
        );
    }

    #[test]
    fn source_port_for_fstype_resolves_from_the_owning_backend() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("null".into()));
        register_from_def_styled(
            StyledBackendDef {
                name: "port-nfs".into(),
                kind: "network_share",
                endpoint: "nfs://x".into(),
                capabilities: &[],
                mount_style: "kernel_mount",
                net_fstypes: &["nfs4".into(), "nfs".into()],
                default_source_port: Some(2049),
            },
            thunk,
        )
        .expect("registers");

        assert_eq!(source_port_for_fstype("nfs4"), Some(2049));
        assert_eq!(source_port_for_fstype("nfs"), Some(2049));
        assert_eq!(source_port_for_fstype("ext4"), None);

        assert_eq!(
            source_endpoint("primary:/srv/pool", "nfs4"),
            Some(("primary".to_owned(), 2049))
        );

        deregister_backend("port-nfs");
    }

    #[test]
    fn an_unknown_capability_says_it_is_a_version_problem() {
        let err = parse_capability("export_write_from_the_future").unwrap_err();
        let msg = err.to_string();

        assert!(
            msg.contains("export_write_from_the_future"),
            "names the capability: {msg}"
        );
        assert!(
            msg.contains(utils::build_info::version()),
            "names the orca this host runs, so the mismatch is visible: {msg}"
        );
        assert!(
            msg.contains("newer orca"),
            "says what the cause normally is: {msg}"
        );
        assert!(
            msg.contains("update orca"),
            "and what to do about it: {msg}"
        );

        assert!(parse_capability("export_write").is_ok());
    }
}
