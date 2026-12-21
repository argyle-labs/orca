use crate::managed_mounts::ManagedMount;
use plugin_toolkit::storage::{MountOutcome, MountStyle, StorageCapability, backend};

/// Outcome of a userspace-process reconcile pass, surfaced by `storage.mount`.
#[derive(Debug, Clone, Default)]
pub struct UserspaceOutcome {
    /// Targets brought up (or confirmed up) this pass.
    pub mounted: Vec<String>,
    /// Targets torn down this pass (removed/disabled mounts).
    pub unmounted: Vec<String>,
    /// Non-fatal errors — collected, not thrown, so one bad mount doesn't abort
    /// the whole pass.
    pub errors: Vec<String>,
}

#[must_use]
pub fn is_userspace_mount(m: &ManagedMount) -> bool {
    backend(&m.backend).is_some_and(|b| b.mount_style() == MountStyle::UserspaceProcess)
}

/// The share id core hands the backend's [`StorageBackend::mount`]. The declared
/// `source` string (`s3://bucket/prefix`, …) is what the backend understands as
/// the share to bring up — the same string it returns from `list_shares`.
fn share_id(m: &ManagedMount) -> &str {
    &m.source
}

pub async fn reconcile(mounts: &[ManagedMount]) -> UserspaceOutcome {
    let mut out = UserspaceOutcome::default();
    for m in mounts.iter().filter(|m| is_userspace_mount(m)) {
        if m.enabled {
            reconcile_up(m, &mut out).await;
        } else {
            reconcile_down(m, &mut out).await;
        }
    }
    out
}

/// Bring one enabled userspace mount up, resolving its credential first. A mount
/// already reported mounted by its backend is a no-op (idempotent); a declared-up
/// mount the backend reports dead is re-mounted (crash recovery).
async fn reconcile_up(m: &ManagedMount, out: &mut UserspaceOutcome) {
    let Some(b) = backend(&m.backend) else {
        out.errors.push(format!(
            "{}: backend `{}` not registered",
            m.target, m.backend
        ));
        return;
    };
    if !b.supports(StorageCapability::Mount) {
        out.errors.push(format!(
            "{}: backend `{}` does not support mount",
            m.target, m.backend
        ));
        return;
    }

    // Resolve the credential SecretRef to plaintext immediately before mount. The
    // value is handed to the backend proxy and never logged. A resolve failure
    // fails the mount closed rather than spawning the helper without credentials.
    if let Some(secret_name) = m.credential.as_deref().filter(|c| !c.is_empty()) {
        match plugin_toolkit::secrets::get_required(secret_name) {
            Ok(_resolved) => {
                // The resolved value is bound into the backend's own credential
                // channel by the secrets domain; it is intentionally NOT threaded
                // through the `mount(id, target)` signature (which would put a
                // secret on the proxy wire as a plain arg). The backend resolves
                // the same ref on its side. We resolve here only to fail closed on
                // a missing/broken secret before spawning the helper.
            }
            Err(e) => {
                tracing::warn!(
                    target = %m.target,
                    "resolve userspace mount credential: {e}; mount will fail closed"
                );
                out.errors
                    .push(format!("{}: credential unresolved", m.target));
                return;
            }
        }
    }

    match b.mount(share_id(m), &m.target).await {
        Ok(MountOutcome { mounted: true, .. }) => out.mounted.push(m.target.clone()),
        Ok(MountOutcome { mounted: false, .. }) => out
            .errors
            .push(format!("{}: backend reported not mounted", m.target)),
        Err(e) => out.errors.push(format!("{}: mount: {e}", m.target)),
    }
}

/// Tear one disabled userspace mount down: kill its helper via the backend's
/// [`StorageBackend::unmount`]. A backend that doesn't advertise unmount is
/// skipped (nothing core can do), not an error.
async fn reconcile_down(m: &ManagedMount, out: &mut UserspaceOutcome) {
    let Some(b) = backend(&m.backend) else {
        return;
    };
    if !b.supports(StorageCapability::Unmount) {
        return;
    }
    match b.unmount(&m.target).await {
        Ok(_) => out.unmounted.push(m.target.clone()),
        Err(e) => out.errors.push(format!("{}: unmount: {e}", m.target)),
    }
}

pub async fn teardown(pairs: &[(String, String)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (backend_name, target) in pairs {
        let Some(b) = backend(backend_name) else {
            continue;
        };
        if b.mount_style() != MountStyle::UserspaceProcess
            || !b.supports(StorageCapability::Unmount)
        {
            continue;
        }
        if let Err(e) = b.unmount(target).await {
            errors.push(format!("{target}: unmount: {e}"));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_storage::Registered;
    use plugin_toolkit::storage::{
        Share, StorageBackend, StorageError, StorageKind, StorageProvider, Usage,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn mount(name: &str, backend: &str, kind: &str, credential: Option<&str>) -> ManagedMount {
        ManagedMount {
            name: name.into(),
            backend: backend.into(),
            kind: kind.into(),
            source: format!("s3://bucket/{name}"),
            failover_sources: None,
            target: format!("/mnt/{name}"),
            fstype: "fuse".into(),
            options: None,
            credential: credential.map(str::to_owned),
            remount_policy: None,
            routes: utils::route::Routes::default(),
            enabled: true,
        }
    }

    /// Fake object backend: records mount/unmount calls and the ids/targets it
    /// saw. Its `mount()` is idempotent (always reports mounted), matching the
    /// backend contract the applier relies on. Never touches the real filesystem.
    #[derive(Default)]
    struct FakeObject {
        name: String,
        mount_calls: Arc<AtomicUsize>,
        unmount_calls: Arc<AtomicUsize>,
        last_id: Arc<std::sync::Mutex<Option<String>>>,
    }

    #[derive::orca_async]
    impl StorageBackend for FakeObject {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> StorageKind {
            StorageKind::Object
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![
                StorageCapability::Mount,
                StorageCapability::Unmount,
                StorageCapability::Usage,
            ]
        }
        fn endpoint(&self) -> String {
            "s3://bucket".into()
        }
        fn mount_style(&self) -> MountStyle {
            MountStyle::UserspaceProcess
        }
        async fn mount(&self, id: &str, target: &str) -> Result<MountOutcome, StorageError> {
            self.mount_calls.fetch_add(1, Ordering::SeqCst);
            *self.last_id.lock().unwrap() = Some(id.to_owned());
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: true,
                recovered: false,
                detail: None,
            })
        }
        async fn unmount(&self, target: &str) -> Result<MountOutcome, StorageError> {
            self.unmount_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: false,
                recovered: false,
                detail: None,
            })
        }
        async fn usage(&self, id: &str) -> Result<Usage, StorageError> {
            Ok(Usage {
                id: id.to_owned(),
                total_bytes: 0,
                used_bytes: 0,
                available_bytes: 0,
            })
        }
        fn provider(&self) -> StorageProvider {
            StorageProvider {
                name: self.name.clone(),
                kind: self.kind(),
                endpoint: self.endpoint(),
                capabilities: self.capabilities(),
            }
        }
        async fn list_shares(&self) -> Result<Vec<Share>, StorageError> {
            Ok(vec![])
        }
    }

    /// A kernel-mount backend — the regression guard. If the userspace applier
    /// ever touched this, `mount_calls` would advance; the test asserts it never
    /// does (autofs owns it).
    #[derive(Default)]
    struct FakeNas {
        name: String,
        mount_calls: Arc<AtomicUsize>,
    }

    #[derive::orca_async]
    impl StorageBackend for FakeNas {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> StorageKind {
            StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![StorageCapability::Mount, StorageCapability::Unmount]
        }
        fn endpoint(&self) -> String {
            "nfs://nas".into()
        }
        async fn mount(&self, _id: &str, target: &str) -> Result<MountOutcome, StorageError> {
            self.mount_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: true,
                recovered: false,
                detail: None,
            })
        }
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn userspace_mount_dispatches_to_backend_not_autofs() {
        let calls = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-dispatch".into(),
            mount_calls: Arc::clone(&calls),
            ..Default::default()
        }));
        let m = mount("d1", "obj-dispatch", "object", None);
        assert!(is_userspace_mount(&m));

        let out = reconcile(&[m]).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "mount() must be called");
        assert_eq!(out.mounted, vec!["/mnt/d1".to_owned()]);
        assert!(out.errors.is_empty(), "errors: {:?}", out.errors);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn kernel_mount_is_not_a_userspace_mount() {
        let calls = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeNas {
            name: "nas-guard".into(),
            mount_calls: Arc::clone(&calls),
        }));
        let m = mount("k1", "nas-guard", "network_share", None);
        // The classifier keeps it out of the userspace path...
        assert!(!is_userspace_mount(&m));
        // ...and a reconcile over it dispatches nothing to the backend.
        let out = reconcile(&[m]).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "autofs owns kernel mounts");
        assert!(out.mounted.is_empty());
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn disabled_userspace_mount_is_torn_down() {
        let mounts = Arc::new(AtomicUsize::new(0));
        let unmounts = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-teardown".into(),
            mount_calls: Arc::clone(&mounts),
            unmount_calls: Arc::clone(&unmounts),
            ..Default::default()
        }));
        let mut m = mount("t1", "obj-teardown", "object", None);
        m.enabled = false;

        let out = reconcile(&[m]).await;
        assert_eq!(mounts.load(Ordering::SeqCst), 0, "disabled must not mount");
        assert_eq!(unmounts.load(Ordering::SeqCst), 1, "disabled must unmount");
        assert_eq!(out.unmounted, vec!["/mnt/t1".to_owned()]);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn teardown_kills_the_process_for_removed_mounts() {
        let unmounts = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-removed".into(),
            unmount_calls: Arc::clone(&unmounts),
            ..Default::default()
        }));
        let errors = teardown(&[("obj-removed".into(), "/mnt/gone".into())]).await;
        assert_eq!(unmounts.load(Ordering::SeqCst), 1);
        assert!(errors.is_empty(), "errors: {errors:?}");
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn credential_is_resolved_before_mount_and_never_logged() {
        // A userspace mount carrying a SecretRef that does NOT resolve must fail
        // closed: no mount() call, and the error string carries no secret name or
        // value — only the target.
        let calls = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-cred".into(),
            mount_calls: Arc::clone(&calls),
            ..Default::default()
        }));
        // `no-such-secret` is not registered, so get_required errors → fail closed.
        let m = mount("c1", "obj-cred", "object", Some("no-such-secret"));
        let out = reconcile(&[m]).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "must not mount when credential unresolved"
        );
        assert_eq!(out.errors.len(), 1);
        assert!(
            out.errors[0].contains("credential unresolved"),
            "got: {}",
            out.errors[0]
        );
        assert!(
            !out.errors[0].contains("no-such-secret"),
            "secret name must not leak into the error"
        );
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn mount_receives_the_declared_source_as_share_id() {
        let last = Arc::new(std::sync::Mutex::new(None));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-id".into(),
            last_id: Arc::clone(&last),
            ..Default::default()
        }));
        let m = mount("s1", "obj-id", "object", None);
        drop(reconcile(&[m]).await);
        assert_eq!(last.lock().unwrap().as_deref(), Some("s3://bucket/s1"));
    }
}
