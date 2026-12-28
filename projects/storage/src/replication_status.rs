use crate::StorageError;
use derive::orca_async;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "Which way a replication relationship moves data. `bidirectional` = every member sends and receives; `one_way` = only `source` sends and every other member receives."
)]
#[orca(tag = "mode")]
pub enum ReplicationMode {
    Bidirectional,
    OneWay {
        #[orca(description = "Endpoint id or name of the only member that sends.")]
        source: String,
    },
}

impl ReplicationMode {
    pub fn from_row(mode: &str, source: Option<&str>) -> Result<Self, StorageError> {
        match (mode, source.filter(|s| !s.is_empty())) {
            ("" | "bidirectional", _) => Ok(Self::Bidirectional),
            ("one_way", Some(source)) => Ok(Self::OneWay {
                source: source.to_owned(),
            }),
            ("one_way", None) => Err(StorageError::Other(
                "replication mode `one_way` needs a `source` member".to_owned(),
            )),
            (other, _) => Err(StorageError::Other(format!(
                "unknown replication mode `{other}` (expected `bidirectional` or `one_way`)"
            ))),
        }
    }

    #[must_use]
    pub fn expected_mode(&self, member: &ReplicationMember) -> MemberMode {
        match self {
            Self::Bidirectional => MemberMode::SendReceive,
            Self::OneWay { source } if member.is(source) => MemberMode::SendOnly,
            Self::OneWay { .. } => MemberMode::ReceiveOnly,
        }
    }
}

#[derive::orca_struct(
    eq,
    description = "One member of a replication relationship, addressed by the endpoint id or name the provider registered and/or one of that endpoint's routes. A provider resolves `endpoint` first and falls back to matching `route` against its endpoints' routes; it never treats a route as an endpoint name."
)]
pub struct ReplicationMember {
    #[orca(optional, description = "Endpoint id or name (`willow`, `maple`).")]
    pub endpoint: Option<String>,
    #[orca(
        optional,
        description = "Bare host or IP of one of the endpoint's routes (`10.0.0.10`)."
    )]
    pub route: Option<String>,
}

impl ReplicationMember {
    #[must_use]
    pub fn label(&self) -> &str {
        self.endpoint
            .as_deref()
            .or(self.route.as_deref())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn is(&self, key: &str) -> bool {
        self.endpoint.as_deref() == Some(key) || self.route.as_deref() == Some(key)
    }
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "How one member takes part in replication, in provider-neutral terms (Syncthing `sendreceive` / `sendonly` / `receiveonly`)."
)]
pub enum MemberMode {
    SendReceive,
    SendOnly,
    ReceiveOnly,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "What one member is doing right now."
)]
pub enum MemberState {
    Idle,
    Scanning,
    Syncing,
    #[orca(description = "The folder path does not exist on this member.")]
    PathMissing,
    Error,
    Unknown,
}

#[derive::orca_struct(
    eq,
    description = "One error a member reports for the replicated folder, with the path it concerns."
)]
pub struct MemberError {
    #[orca(description = "Path relative to the folder root.")]
    pub path: String,
    pub message: String,
}

#[derive::orca_struct(
    eq,
    description = "Observed state of one member of a replication relationship."
)]
pub struct MemberStatus {
    pub member: ReplicationMember,
    pub mode: MemberMode,
    #[orca(description = "Whether this member is connected to every other member.")]
    pub connected: bool,
    #[orca(description = "Whether the folder is shared with every other member.")]
    pub shared: bool,
    pub state: MemberState,
    #[orca(
        optional,
        description = "Epoch-millis the member entered `state`, when the provider reports it."
    )]
    pub state_since_ms: Option<i64>,
    #[orca(default)]
    pub errors: Vec<MemberError>,
}

#[derive::orca_struct(
    eq,
    description = "Observed sync health of one replication relationship, measured host-local and on-demand (never a poll-cache). The failover gate consults [`audit`] over this reading; `last_sync_ms` / `detail` are for display."
)]
pub struct ReplicationStatus {
    #[orca(description = "Backend that produced this reading (`syncthing`).")]
    pub provider: String,
    #[orca(
        description = "Whether every member of the relationship is currently in sync, as the provider judges it."
    )]
    pub healthy: bool,
    #[orca(
        optional,
        description = "Epoch-millis of the last confirmed sync across members, when the provider tracks it ([[time-values-in-milliseconds]])."
    )]
    pub last_sync_ms: Option<i64>,
    #[orca(
        optional,
        description = "Human-readable state for display / diagnostics, when the provider offers one. Never secrets."
    )]
    pub detail: Option<String>,
    #[orca(
        default,
        description = "Per-member detail, one entry per resolved member."
    )]
    pub members: Vec<MemberStatus>,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "One repair a provider applies to a replicated folder."
)]
pub enum RepairAction {
    #[orca(description = "Rescan the folder on every member.")]
    Rescan,
    #[orca(description = "Retry the failed pulls and clear the errors list.")]
    ClearErrors,
    #[orca(description = "Create the folder path on any member where it is missing.")]
    RecreatePath,
}

#[derive::orca_struct(eq, description = "What a `reconcile` or `repair` call changed.")]
pub struct ReplicationChange {
    pub provider: String,
    #[orca(description = "Members the provider changed.")]
    pub changed: Vec<String>,
    #[orca(optional)]
    pub detail: Option<String>,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "Which audit check failed."
)]
pub enum AuditCheck {
    NoProvider,
    ProviderUnhealthy,
    MemberMissing,
    Mode,
    NotShared,
    Disconnected,
    NotIdle,
    Errors,
    PathMissing,
}

#[derive::orca_struct(eq, description = "One failed audit check.")]
pub struct AuditFinding {
    pub check: AuditCheck,
    #[orca(optional, description = "The member it concerns, if any.")]
    pub member: Option<String>,
    pub detail: String,
}

#[derive::orca_struct(
    eq,
    description = "Result of auditing a replication relationship against its declared mode. `passed` is true only when there are no findings."
)]
pub struct ReplicationAudit {
    pub mode: ReplicationMode,
    pub passed: bool,
    pub findings: Vec<AuditFinding>,
    #[orca(optional)]
    pub status: Option<ReplicationStatus>,
}

#[must_use]
pub fn audit(
    mode: &ReplicationMode,
    members: &[ReplicationMember],
    status: Option<ReplicationStatus>,
) -> ReplicationAudit {
    let findings = status.as_ref().map_or_else(
        || {
            vec![AuditFinding {
                check: AuditCheck::NoProvider,
                member: None,
                detail: "no replication provider answered for this relationship".to_owned(),
            }]
        },
        |s| findings_of(mode, members, s),
    );
    ReplicationAudit {
        mode: mode.clone(),
        passed: findings.is_empty(),
        findings,
        status,
    }
}

fn findings_of(
    mode: &ReplicationMode,
    members: &[ReplicationMember],
    status: &ReplicationStatus,
) -> Vec<AuditFinding> {
    let mut out = Vec::new();
    if !status.healthy {
        out.push(AuditFinding {
            check: AuditCheck::ProviderUnhealthy,
            member: None,
            detail: status
                .detail
                .clone()
                .unwrap_or_else(|| "provider reports the relationship unhealthy".to_owned()),
        });
    }
    if members.is_empty() {
        out.push(AuditFinding {
            check: AuditCheck::MemberMissing,
            member: None,
            detail: "the relationship declares no members".to_owned(),
        });
    }
    if let ReplicationMode::OneWay { source } = mode
        && !members.iter().any(|m| m.is(source))
    {
        out.push(finding(
            AuditCheck::MemberMissing,
            source,
            "the one_way source is not a declared member",
        ));
    }
    for wanted in members {
        let label = wanted.label().to_owned();
        let Some(seen) = status
            .members
            .iter()
            .find(|m| same_member(&m.member, wanted))
        else {
            out.push(finding(
                AuditCheck::MemberMissing,
                &label,
                "provider reported no state for this member",
            ));
            continue;
        };
        member_findings(mode.expected_mode(wanted), seen, &label, &mut out);
    }
    out
}

fn same_member(a: &ReplicationMember, b: &ReplicationMember) -> bool {
    (a.endpoint.is_some() && a.endpoint == b.endpoint) || (a.route.is_some() && a.route == b.route)
}

fn member_findings(
    expected: MemberMode,
    seen: &MemberStatus,
    label: &str,
    out: &mut Vec<AuditFinding>,
) {
    if seen.mode != expected {
        out.push(finding(
            AuditCheck::Mode,
            label,
            &format!("mode is {:?}, declared mode needs {expected:?}", seen.mode),
        ));
    }
    if !seen.shared {
        out.push(finding(
            AuditCheck::NotShared,
            label,
            "folder is not shared with every member",
        ));
    }
    if !seen.connected {
        out.push(finding(
            AuditCheck::Disconnected,
            label,
            "not connected to every member",
        ));
    }
    if seen.state == MemberState::PathMissing {
        out.push(finding(
            AuditCheck::PathMissing,
            label,
            "folder path is missing",
        ));
    } else if seen.state != MemberState::Idle {
        out.push(finding(
            AuditCheck::NotIdle,
            label,
            &format!("state is {:?}", seen.state),
        ));
    }
    if !seen.errors.is_empty() {
        out.push(finding(
            AuditCheck::Errors,
            label,
            &format!("{} errors", seen.errors.len()),
        ));
    }
}

fn finding(check: AuditCheck, member: &str, detail: &str) -> AuditFinding {
    AuditFinding {
        check,
        member: Some(member.to_owned()),
        detail: detail.to_owned(),
    }
}

#[orca_async]
pub trait ReplicationStatusProvider: Send + Sync {
    fn name(&self) -> &str;

    async fn status(
        &self,
        folder: &str,
        members: &[ReplicationMember],
    ) -> Result<ReplicationStatus, StorageError>;

    async fn reconcile(
        &self,
        folder: &str,
        members: &[ReplicationMember],
        mode: &ReplicationMode,
    ) -> Result<ReplicationChange, StorageError>;

    async fn repair(
        &self,
        folder: &str,
        members: &[ReplicationMember],
        action: RepairAction,
    ) -> Result<ReplicationChange, StorageError>;
}

static PROVIDERS: LazyLock<RwLock<Vec<Arc<dyn ReplicationStatusProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_status_provider(provider: Arc<dyn ReplicationStatusProvider>) {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn status_providers() -> Vec<Arc<dyn ReplicationStatusProvider>> {
    PROVIDERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_status_provider(name: &str) -> bool {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

fn provider(name: &str) -> Option<Arc<dyn ReplicationStatusProvider>> {
    status_providers().into_iter().find(|p| p.name() == name)
}

pub async fn resolve(
    provider_name: &str,
    folder: &str,
    members: &[ReplicationMember],
) -> Option<ReplicationStatus> {
    let p = provider(provider_name)?;
    match p.status(folder, members).await {
        Ok(status) => Some(status),
        Err(e) => Some(ReplicationStatus {
            provider: provider_name.to_owned(),
            healthy: false,
            last_sync_ms: None,
            detail: Some(e.to_string()),
            members: Vec::new(),
        }),
    }
}

pub async fn reconcile(
    provider_name: &str,
    folder: &str,
    members: &[ReplicationMember],
    mode: &ReplicationMode,
) -> Result<ReplicationChange, StorageError> {
    let p = provider(provider_name).ok_or_else(|| no_provider(provider_name))?;
    p.reconcile(folder, members, mode).await
}

pub async fn repair(
    provider_name: &str,
    folder: &str,
    members: &[ReplicationMember],
    action: RepairAction,
) -> Result<ReplicationChange, StorageError> {
    let p = provider(provider_name).ok_or_else(|| no_provider(provider_name))?;
    p.repair(folder, members, action).await
}

fn no_provider(name: &str) -> StorageError {
    StorageError::NotFound(format!("replication provider `{name}` is not registered"))
}

pub const STATUS_OP: &str = "status";
pub const RECONCILE_OP: &str = "reconcile";
pub const REPAIR_OP: &str = "repair";

#[derive::orca_struct(no_schema, verbatim)]
struct ReplicationStatusArgs {
    folder: String,
    members: Vec<ReplicationMember>,
}

#[derive::orca_struct(no_schema, verbatim)]
struct ReplicationReconcileArgs {
    folder: String,
    members: Vec<ReplicationMember>,
    mode: ReplicationMode,
}

#[derive::orca_struct(no_schema, verbatim)]
struct ReplicationRepairArgs {
    folder: String,
    members: Vec<ReplicationMember>,
    action: RepairAction,
}

#[expect(
    clippy::disallowed_types,
    reason = "the plugin FFI invoke boundary carries raw JSON-RPC args and results"
)]
pub async fn dispatch_op(
    provider: &dyn ReplicationStatusProvider,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    fn err<E: std::fmt::Display>(e: E) -> serde_json::Value {
        serde_json::Value::String(e.to_string())
    }
    fn decode<T: serde::de::DeserializeOwned>(
        op: &str,
        args: serde_json::Value,
    ) -> Result<T, serde_json::Value> {
        serde_json::from_value(args).map_err(|e| err(format!("invalid `{op}` args: {e}")))
    }
    fn encode<T: serde::Serialize>(value: &T) -> Result<serde_json::Value, serde_json::Value> {
        serde_json::to_value(value).map_err(|e| err(format!("failed to encode result: {e}")))
    }
    match op {
        STATUS_OP => {
            let a: ReplicationStatusArgs = decode(op, args)?;
            encode(&provider.status(&a.folder, &a.members).await.map_err(err)?)
        }
        RECONCILE_OP => {
            let a: ReplicationReconcileArgs = decode(op, args)?;
            encode(
                &provider
                    .reconcile(&a.folder, &a.members, &a.mode)
                    .await
                    .map_err(err)?,
            )
        }
        REPAIR_OP => {
            let a: ReplicationRepairArgs = decode(op, args)?;
            encode(
                &provider
                    .repair(&a.folder, &a.members, a.action)
                    .await
                    .map_err(err)?,
            )
        }
        other => Err(serde_json::Value::String(format!(
            "replication provider has no operation '{other}'"
        ))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: crate::InvokeThunk) -> Result<(), StorageError> {
    register_status_provider(Arc::new(ReplicationStatusProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ReplicationStatusProxy {
    name: String,
    invoke: crate::InvokeThunk,
}

#[cfg(feature = "in-process")]
impl ReplicationStatusProxy {
    async fn call<A: serde::Serialize + Sync, R: serde::de::DeserializeOwned>(
        &self,
        op: &'static str,
        args: &A,
    ) -> Result<R, StorageError> {
        let args_json = serde_json::to_string(args)
            .map_err(|e| StorageError::Other(format!("encode `{op}` args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call = utils::invocation_scope::capture("replication", &self.name);
        let out = tokio::task::spawn_blocking(move || invoke(op, args_json, call))
            .await
            .map_err(|e| StorageError::Transport(format!("`{op}` proxy task failed: {e}")))??;
        serde_json::from_str(&out)
            .map_err(|e| StorageError::Other(format!("decode `{op}` result: {e}")))
    }
}

#[cfg(feature = "in-process")]
#[orca_async]
impl ReplicationStatusProvider for ReplicationStatusProxy {
    fn name(&self) -> &str {
        &self.name
    }

    async fn status(
        &self,
        folder: &str,
        members: &[ReplicationMember],
    ) -> Result<ReplicationStatus, StorageError> {
        let args = ReplicationStatusArgs {
            folder: folder.to_owned(),
            members: members.to_vec(),
        };
        self.call(STATUS_OP, &args).await
    }

    async fn reconcile(
        &self,
        folder: &str,
        members: &[ReplicationMember],
        mode: &ReplicationMode,
    ) -> Result<ReplicationChange, StorageError> {
        let args = ReplicationReconcileArgs {
            folder: folder.to_owned(),
            members: members.to_vec(),
            mode: mode.clone(),
        };
        self.call(RECONCILE_OP, &args).await
    }

    async fn repair(
        &self,
        folder: &str,
        members: &[ReplicationMember],
        action: RepairAction,
    ) -> Result<ReplicationChange, StorageError> {
        let args = ReplicationRepairArgs {
            folder: folder.to_owned(),
            members: members.to_vec(),
            action,
        };
        self.call(REPAIR_OP, &args).await
    }
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    fn member(name: &str) -> ReplicationMember {
        ReplicationMember {
            endpoint: Some(name.to_owned()),
            route: None,
        }
    }

    fn idle(name: &str, mode: MemberMode) -> MemberStatus {
        MemberStatus {
            member: member(name),
            mode,
            connected: true,
            shared: true,
            state: MemberState::Idle,
            state_since_ms: None,
            errors: Vec::new(),
        }
    }

    fn status(members: Vec<MemberStatus>) -> ReplicationStatus {
        ReplicationStatus {
            provider: "syncthing".to_owned(),
            healthy: true,
            last_sync_ms: None,
            detail: None,
            members,
        }
    }

    #[test]
    fn bidirectional_passes_when_every_member_is_idle_sendreceive() {
        let members = [member("willow"), member("maple")];
        let s = status(vec![
            idle("willow", MemberMode::SendReceive),
            idle("maple", MemberMode::SendReceive),
        ]);
        let a = audit(&ReplicationMode::Bidirectional, &members, Some(s));
        assert!(a.passed, "{:?}", a.findings);
    }

    #[test]
    fn bidirectional_flags_receiveonly_scanning_and_errors() {
        let members = [member("willow"), member("maple")];
        let mut willow = idle("willow", MemberMode::SendReceive);
        willow.state = MemberState::Scanning;
        willow.errors.push(MemberError {
            path: "a/b".to_owned(),
            message: "pull failed".to_owned(),
        });
        let s = status(vec![willow, idle("maple", MemberMode::ReceiveOnly)]);
        let a = audit(&ReplicationMode::Bidirectional, &members, Some(s));
        let checks: Vec<AuditCheck> = a.findings.iter().map(|f| f.check).collect();
        assert_eq!(
            checks,
            vec![AuditCheck::NotIdle, AuditCheck::Errors, AuditCheck::Mode]
        );
        assert!(!a.passed);
    }

    #[test]
    fn one_way_expects_sendonly_source_and_receiveonly_rest() {
        let members = [member("willow"), member("maple")];
        let mode = ReplicationMode::OneWay {
            source: "willow".to_owned(),
        };
        let s = status(vec![
            idle("willow", MemberMode::SendOnly),
            idle("maple", MemberMode::ReceiveOnly),
        ]);
        assert!(audit(&mode, &members, Some(s)).passed);
    }

    #[test]
    fn missing_provider_and_member_fail() {
        let members = [member("willow")];
        let none = audit(&ReplicationMode::Bidirectional, &members, None);
        assert_eq!(none.findings[0].check, AuditCheck::NoProvider);
        let empty = audit(
            &ReplicationMode::Bidirectional,
            &members,
            Some(status(Vec::new())),
        );
        assert_eq!(empty.findings[0].check, AuditCheck::MemberMissing);
    }

    #[test]
    fn no_members_or_a_source_outside_the_members_fail() {
        let none = audit(
            &ReplicationMode::Bidirectional,
            &[],
            Some(status(Vec::new())),
        );
        assert_eq!(none.findings[0].check, AuditCheck::MemberMissing);
        assert!(!none.passed);
        let mode = ReplicationMode::OneWay {
            source: "thor".to_owned(),
        };
        let members = [member("willow"), member("maple")];
        let s = status(vec![
            idle("willow", MemberMode::ReceiveOnly),
            idle("maple", MemberMode::ReceiveOnly),
        ]);
        let a = audit(&mode, &members, Some(s));
        assert_eq!(a.findings[0].check, AuditCheck::MemberMissing);
        assert_eq!(a.findings[0].member.as_deref(), Some("thor"));
        assert!(!a.passed);
    }

    #[test]
    fn mode_parses_from_row_columns() {
        assert_eq!(
            ReplicationMode::from_row("", None).unwrap(),
            ReplicationMode::Bidirectional
        );
        assert_eq!(
            ReplicationMode::from_row("one_way", Some("willow")).unwrap(),
            ReplicationMode::OneWay {
                source: "willow".to_owned()
            }
        );
        assert!(ReplicationMode::from_row("one_way", None).is_err());
        assert!(ReplicationMode::from_row("sideways", None).is_err());
    }
}

#[cfg(all(test, feature = "in-process"))]
mod proxy_tests {
    use super::*;

    struct FakeSync {
        name: String,
    }

    #[orca_async]
    impl ReplicationStatusProvider for FakeSync {
        fn name(&self) -> &str {
            &self.name
        }
        async fn status(
            &self,
            folder: &str,
            members: &[ReplicationMember],
        ) -> Result<ReplicationStatus, StorageError> {
            Ok(ReplicationStatus {
                provider: self.name.clone(),
                healthy: !members.is_empty(),
                last_sync_ms: Some(42),
                detail: Some(format!("{folder}: {} members", members.len())),
                members: Vec::new(),
            })
        }
        async fn reconcile(
            &self,
            _folder: &str,
            _members: &[ReplicationMember],
            _mode: &ReplicationMode,
        ) -> Result<ReplicationChange, StorageError> {
            Err(StorageError::Other("unused".to_owned()))
        }
        async fn repair(
            &self,
            _folder: &str,
            _members: &[ReplicationMember],
            _action: RepairAction,
        ) -> Result<ReplicationChange, StorageError> {
            Err(StorageError::Other("unused".to_owned()))
        }
    }

    fn members() -> Vec<ReplicationMember> {
        ["willow", "maple"]
            .into_iter()
            .map(|n| ReplicationMember {
                endpoint: Some(n.to_owned()),
                route: None,
            })
            .collect()
    }

    #[tokio::test]
    async fn register_from_def_proxy_round_trips() {
        let thunk: crate::InvokeThunk =
            Arc::new(move |op: &str, args_json: String, _call| match op {
                STATUS_OP => {
                    let args: ReplicationStatusArgs = serde_json::from_str(&args_json)
                        .map_err(|e| StorageError::Other(e.to_string()))?;
                    let status = ReplicationStatus {
                        provider: "syncthing".to_owned(),
                        healthy: !args.members.is_empty(),
                        last_sync_ms: Some(42),
                        detail: Some(format!("{}: {} members", args.folder, args.members.len())),
                        members: Vec::new(),
                    };
                    serde_json::to_string(&status).map_err(|e| StorageError::Other(e.to_string()))
                }
                REPAIR_OP => {
                    let args: ReplicationRepairArgs = serde_json::from_str(&args_json)
                        .map_err(|e| StorageError::Other(e.to_string()))?;
                    let change = ReplicationChange {
                        provider: "syncthing".to_owned(),
                        changed: args.members.iter().map(|m| m.label().to_owned()).collect(),
                        detail: Some(format!("{:?}", args.action)),
                    };
                    serde_json::to_string(&change).map_err(|e| StorageError::Other(e.to_string()))
                }
                other => Err(StorageError::Other(format!("unexpected op {other}"))),
            });

        register_from_def("syncthing-proxy-test".to_owned(), thunk).expect("register");

        let status = resolve("syncthing-proxy-test", "media", &members())
            .await
            .expect("provider registered → Some");
        assert!(status.healthy, "both members present → healthy");
        assert_eq!(status.last_sync_ms, Some(42));
        assert_eq!(status.detail.as_deref(), Some("media: 2 members"));

        let change = repair(
            "syncthing-proxy-test",
            "media",
            &members(),
            RepairAction::Rescan,
        )
        .await
        .expect("repair");
        assert_eq!(change.changed, vec!["willow", "maple"]);
        assert_eq!(change.detail.as_deref(), Some("Rescan"));

        assert!(deregister_status_provider("syncthing-proxy-test"));
        assert!(
            resolve("syncthing-proxy-test", "media", &members())
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn dispatch_op_rejects_unknown_op() {
        let p = FakeSync {
            name: "syncthing".to_owned(),
        };
        let e = dispatch_op(&p, "nope", serde_json::json!({}))
            .await
            .expect_err("unknown op errors");
        assert!(e.to_string().contains("no operation 'nope'"));
    }
}
